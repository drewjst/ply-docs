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

    fn fixture() -> PathBuf {
        let root = std::env::temp_dir().join(format!("ply-lsp-stdio-{}", std::process::id()));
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
        fs::write(
            root.join("docs/charge.md"),
            "# Charge\n\n[[sym:charge]] adds the flat fee.\n",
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
        let root = fixture();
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
}
