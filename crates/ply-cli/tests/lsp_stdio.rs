//! Runs the `ply` binary as an editor runs it: a child process that speaks the
//! Language Server Protocol over standard input and output.

// Helpers sit in a `cfg(test)` module so that the workspace lint that bans
// `unwrap` in shipped code treats them as test code.
#[cfg(test)]
mod stdio {
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

    use serde_json::{json, Value};

    const PLY: &str = env!("CARGO_BIN_EXE_ply");

    const REFUND: &str = "def refund\n  sql = 'x'\nend\n";

    fn fixture(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ply-lsp-{name}-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(
            root.join("ply.toml"),
            "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\"]\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n",
        )
        .unwrap();
        fs::write(root.join("src/refund.rb"), REFUND).unwrap();
        fs::write(
            root.join("docs/charge.md"),
            "# Charge\n\n[[sym:charge]] adds the flat fee.\n",
        )
        .unwrap();
        fs::write(
            root.join("docs/refund.md"),
            "# Refund\n\n[[sym:refund]] returns the fee.\n",
        )
        .unwrap();
        let ack = Command::new(PLY)
            .args(["--root"])
            .arg(&root)
            .arg("ack")
            .output()
            .unwrap();
        assert!(ack.status.success(), "{ack:?}");
        root
    }

    fn uri(path: &Path) -> String {
        ply_lsp::server::path_to_uri(path)
            .unwrap()
            .as_str()
            .to_string()
    }

    fn send(stdin: &mut ChildStdin, msg: &Value) {
        let body = msg.to_string();
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        stdin.flush().unwrap();
    }

    fn read_message(stdout: &mut BufReader<ChildStdout>) -> Value {
        let mut length = None;
        loop {
            let mut line = String::new();
            assert!(
                stdout.read_line(&mut line).unwrap() > 0,
                "server closed stdout"
            );
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = Some(value.parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.expect("no Content-Length header")];
        stdout.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// Reads until the response to request `id`, skipping notifications.
    fn response(stdout: &mut BufReader<ChildStdout>, id: i64) -> Value {
        loop {
            let msg = read_message(stdout);
            if msg["id"] == id && msg.get("method").is_none() {
                return msg;
            }
        }
    }

    fn spawn(root: &Path) -> Child {
        Command::new(PLY)
            .arg("lsp")
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap()
    }

    /// The in-memory tests skip the framing and the process exit, which are what
    /// an editor depends on first: a server that hangs or exits with an error on
    /// `exit` leaves the editor reporting a crash.
    #[test]
    fn ply_lsp_round_trips_over_stdio() {
        let root = fixture("round-trip");
        let mut child = spawn(&root);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let root_uri = uri(&root);
        let code_uri = uri(&root.join("src/lib.rs"));

        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "processId": null, "rootUri": root_uri, "capabilities": {} } }),
        );
        let init = response(&mut stdout, 1);
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
        );
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "textDocument/hover", "params": {
            "textDocument": { "uri": code_uri }, "position": { "line": 0, "character": 8 } } }),
        );
        let hover = response(&mut stdout, 2);
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "shutdown" }),
        );
        let shutdown = response(&mut stdout, 3);
        send(&mut stdin, &json!({ "jsonrpc": "2.0", "method": "exit" }));
        let status = child.wait().unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(init["result"]["capabilities"]["hoverProvider"], true);
        assert_eq!(init["result"]["serverInfo"]["name"], "ply");
        let card = hover["result"]["contents"]["value"].as_str().unwrap();
        assert!(card.contains("`docs/charge`"), "{card}");
        assert_eq!(shutdown["result"], Value::Null);
        assert!(status.success(), "ply lsp exited with {status}");
    }

    /// Reads until the diagnostics for `uri` arrive, and returns their codes.
    fn diagnostics(stdout: &mut BufReader<ChildStdout>, uri: &str) -> Vec<String> {
        loop {
            let msg = read_message(stdout);
            if msg["method"] == "textDocument/publishDiagnostics" && msg["params"]["uri"] == uri {
                let list = msg["params"]["diagnostics"].as_array().unwrap();
                return list
                    .iter()
                    .map(|d| d["code"].as_str().unwrap_or_default().to_string())
                    .collect();
            }
        }
    }

    /// Someone who types `<<'SQL'` first types `<<'`, and the Ruby parser
    /// takes the code up to the next quote as the name. A name of more than
    /// 255 characters stopped the server, and the editor lost every Ply
    /// diagnostic and hover until a restart.
    #[test]
    fn ply_lsp_survives_a_half_typed_ruby_heredoc() {
        let root = fixture("half-typed");
        let mut child = spawn(&root);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let ruby = root.join("src/refund.rb");
        let ruby_uri = uri(&ruby);
        let doc_uri = uri(&root.join("docs/refund.md"));
        let code = "  # some code here\n".repeat(16);
        let half_typed = format!("def refund\n  sql = <<'\n{code}  y = 'done'\nend\n");
        let hover = |id: i64, uri: &str| {
            json!({ "jsonrpc": "2.0", "id": id, "method": "textDocument/hover", "params": {
            "textDocument": { "uri": uri }, "position": { "line": 0, "character": 5 } } })
        };
        let save = json!({ "jsonrpc": "2.0", "method": "textDocument/didSave", "params": {
            "textDocument": { "uri": ruby_uri } } });

        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "processId": null, "rootUri": uri(&root), "capabilities": {} } }),
        );
        response(&mut stdout, 1);
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
        );
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
            "textDocument": { "uri": ruby_uri, "languageId": "ruby", "version": 1, "text": REFUND } } }),
        );
        send(&mut stdin, &hover(2, &ruby_uri));
        let before = response(&mut stdout, 2);

        // The buffer is parsed on hover, and the file on disk after a save.
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
            "textDocument": { "uri": ruby_uri, "version": 2 },
            "contentChanges": [{ "text": half_typed }] } }),
        );
        send(&mut stdin, &hover(3, &ruby_uri));
        let during = response(&mut stdout, 3);
        fs::write(&ruby, &half_typed).unwrap();
        send(&mut stdin, &save);
        let saved = diagnostics(&mut stdout, &doc_uri);

        // Finishing the line brings everything back.
        fs::write(&ruby, REFUND).unwrap();
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
            "textDocument": { "uri": ruby_uri, "version": 3 },
            "contentChanges": [{ "text": REFUND }] } }),
        );
        send(&mut stdin, &save);
        let fixed = diagnostics(&mut stdout, &doc_uri);
        send(&mut stdin, &hover(4, &ruby_uri));
        let after = response(&mut stdout, 4);
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "id": 5, "method": "shutdown" }),
        );
        response(&mut stdout, 5);
        send(&mut stdin, &json!({ "jsonrpc": "2.0", "method": "exit" }));
        let status = child.wait().unwrap();
        fs::remove_dir_all(&root).unwrap();

        let card = |hover: &Value| hover["result"]["contents"]["value"].to_string();
        assert!(card(&before).contains("`docs/refund`"), "{before}");
        assert_eq!(during["result"], Value::Null);
        assert_eq!(saved, ["E_BROKEN_ANCHOR"]);
        assert_eq!(fixed, Vec::<String>::new());
        assert!(card(&after).contains("`docs/refund`"), "{after}");
        assert!(status.success(), "ply lsp exited with {status}");
    }
}
