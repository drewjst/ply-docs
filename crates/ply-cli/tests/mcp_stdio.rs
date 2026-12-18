//! Runs the `ply` binary as an agent's client runs it: a child process that
//! speaks the Model Context Protocol over standard input and output, one
//! JSON-RPC message per line.
//!
//! The tests in `crates/ply-mcp/src/tests.rs` cover the protocol with fixed
//! answers. These cover what they can't: that each tool's answer is the
//! command's, read from the repository as it is at the time of the call.

// Helpers sit in a `cfg(test)` module so that the workspace lint that bans
// `unwrap` in shipped code treats them as test code.
#[cfg(test)]
mod stdio {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{json, Value};

    const PLY: &str = env!("CARGO_BIN_EXE_ply");

    /// How long a test waits for the server. A server that doesn't answer
    /// fails the test with a message, and doesn't hang the run.
    const WAIT: Duration = Duration::from_secs(60);

    const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
    const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";

    const CONFIG: &str = "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\"]\n";
    const CHARGE: &str = "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n";
    const RULE: &str = "---\nid: inv/charge\nkind: invariant\n---\n# Charge\n\n[[sym:charge]] adds the flat fee of 1.\n";

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(root: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The command, with the parse cache off so that two runs report the
    /// same index counts.
    fn ply(root: &Path, args: &[&str]) -> Output {
        Command::new(PLY)
            .arg("--root")
            .arg(root)
            .args(args)
            .env("PLY_NO_CACHE", "1")
            .output()
            .unwrap()
    }

    /// What a command prints as JSON. `ply check --strict` and
    /// `ply diff --fail-on` print their report and then fail, so the exit
    /// code isn't checked here.
    fn printed_json(root: &Path, args: &[&str]) -> Value {
        let out = ply(root, args);
        serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
            panic!(
                "{args:?} printed no JSON ({err}): {}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
    }

    fn printed_text(root: &Path, args: &[&str]) -> String {
        let out = ply(root, args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn empty_folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ply-mcp-{name}-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// A repository whose `main` holds one binding doc that anchors `charge`,
    /// acknowledged, with the branch `feature` checked out.
    fn repo(name: &str) -> PathBuf {
        let root = empty_folder(name);
        write(&root, "ply.toml", CONFIG);
        write(&root, "src/lib.rs", CHARGE);
        write(&root, "docs/charge.md", RULE);
        assert!(ply(&root, &["ack"]).status.success());
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "user.email", "test@example.com"]);
        git(&root, &["config", "user.name", "Test"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-m", "start"]);
        git(&root, &["checkout", "-b", "feature"]);
        root
    }

    /// The branch changes the code under the binding doc and adds a doc with
    /// an anchor that doesn't resolve, so `check` and `diff` have findings.
    fn drift(root: &Path) {
        write(root, "src/lib.rs", &CHARGE.replace("+ 1", "+ 2"));
        write(
            root,
            "docs/refund.md",
            "# Refund\n\n[[sym:refund]] returns the fee.\n",
        );
    }

    /// Every file under `root` outside `.git`, with its bytes.
    fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut folders = vec![root.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if path.file_name().unwrap() != ".git" {
                        folders.push(path);
                    }
                } else {
                    let bytes = fs::read(&path).unwrap();
                    found.insert(path.strip_prefix(root).unwrap().to_path_buf(), bytes);
                }
            }
        }
        found
    }

    fn uri(path: &Path) -> String {
        format!("file://{}", path.canonicalize().unwrap().display())
    }

    /// A client of one `ply mcp` process.
    struct Client {
        child: Child,
        stdin: Option<ChildStdin>,
        lines: Receiver<String>,
        next_id: u64,
        /// The client's capabilities. A stateless client sends them with
        /// each request, and a handshake client sent them in `initialize`.
        capabilities: Value,
        stateless: bool,
    }

    impl Client {
        /// Starts the server in `root`, as a client that reads a project's
        /// `.mcp.json` does.
        fn start(root: &Path, stateless: bool, capabilities: Value) -> Self {
            let mut child = Command::new(PLY)
                .arg("mcp")
                .current_dir(root)
                .env("PLY_NO_CACHE", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take();
            let stdout = BufReader::new(child.stdout.take().unwrap());
            let (sender, lines) = mpsc::channel();
            thread::spawn(move || {
                for line in stdout.lines() {
                    let Ok(line) = line else { break };
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
            let mut client = Self {
                child,
                stdin,
                lines,
                next_id: 0,
                capabilities,
                stateless,
            };
            if !stateless {
                let params = json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": client.capabilities,
                    "clientInfo": {"name": "test", "version": "0"},
                });
                let answer = client.request("initialize", params);
                assert_eq!(
                    answer["result"]["protocolVersion"], "2025-11-25",
                    "{answer}"
                );
                client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
            }
            client
        }

        fn send_line(&mut self, line: &str) {
            let stdin = self.stdin.as_mut().unwrap();
            stdin.write_all(line.as_bytes()).unwrap();
            stdin.write_all(b"\n").unwrap();
            stdin.flush().unwrap();
        }

        fn send(&mut self, message: &Value) {
            self.send_line(&message.to_string());
        }

        /// The next message from the server. Every line that it writes must
        /// be one JSON message: anything else on standard output breaks the
        /// client's parser.
        fn read(&mut self) -> Value {
            let line = (self.lines.recv_timeout(WAIT))
                .unwrap_or_else(|err| panic!("the server wrote nothing: {err}"));
            serde_json::from_str(&line).unwrap_or_else(|err| panic!("{err}: {line}"))
        }

        /// Sends a request and returns its id.
        fn ask(&mut self, method: &str, mut params: Value) -> u64 {
            self.next_id += 1;
            if self.stateless {
                params["_meta"] = json!({
                    VERSION_KEY: "2026-07-28",
                    CAPABILITIES_KEY: self.capabilities,
                });
            }
            let id = self.next_id;
            self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
            id
        }

        /// Sends a request and returns the answer to it, which must be the
        /// next message.
        fn request(&mut self, method: &str, params: Value) -> Value {
            let id = self.ask(method, params);
            let answer = self.read();
            assert_eq!(answer["id"], id, "{answer}");
            answer
        }

        /// Calls a tool and returns its text blocks, and whether it failed.
        fn call(&mut self, tool: &str, arguments: Value) -> (Vec<String>, bool) {
            let answer = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
            blocks(&answer)
        }

        /// The first block of a call that succeeds.
        fn text(&mut self, tool: &str, arguments: Value) -> String {
            let (mut blocks, failed) = self.call(tool, arguments);
            assert!(!failed, "{tool}: {blocks:?}");
            blocks.swap_remove(0)
        }

        fn json(&mut self, tool: &str, arguments: Value) -> Value {
            serde_json::from_str(&self.text(tool, arguments)).unwrap()
        }

        /// Closes the server's input, which is how a client ends a session,
        /// and returns how the server exited.
        fn finish(mut self) -> ExitStatus {
            drop(self.stdin.take());
            let deadline = Instant::now() + WAIT;
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status;
                }
                assert!(Instant::now() < deadline, "the server didn't exit");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl Drop for Client {
        fn drop(&mut self) {
            // A test that failed leaves no server behind.
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn blocks(answer: &Value) -> (Vec<String>, bool) {
        let result = &answer["result"];
        let content = result["content"]
            .as_array()
            .unwrap_or_else(|| panic!("{answer}"));
        let texts = (content.iter())
            .map(|block| block["text"].as_str().unwrap().to_string())
            .collect();
        (texts, result["isError"].as_bool().unwrap())
    }

    /// A tool's envelope with the `view` taken out: what the command prints.
    fn without_view(mut envelope: Value) -> Value {
        let view = envelope.as_object_mut().unwrap().remove("view");
        assert!(view.is_some(), "{envelope}");
        envelope
    }

    /// The arguments that turn a tool's compact view off.
    const WHOLE: [(&str, &str); 2] = [
        ("ply_check", r#"{"collapsed": false, "limit": 1000}"#),
        (
            "ply_diff",
            r#"{"base": "main", "include_evidence": true, "limit": 1000}"#,
        ),
    ];

    fn whole(tool: &str, extra: Value) -> Value {
        let (_, arguments) = WHOLE.iter().find(|(name, _)| *name == tool).unwrap();
        let mut arguments: Value = serde_json::from_str(arguments).unwrap();
        let extra = extra.as_object().unwrap().clone();
        arguments.as_object_mut().unwrap().extend(extra);
        arguments
    }

    /// The reason for the server: an agent that calls a tool gets what the
    /// command would print, so a team reads one answer whether a person, CI,
    /// or an agent asked. A tool with its own logic would drift from the
    /// command, and an agent would act on a verdict that CI then contradicts.
    /// Both ways to open a session give the same answers, and the server
    /// changes no file: it never acknowledges drift.
    #[test]
    fn a_client_gets_from_each_tool_what_the_command_prints() {
        let root = repo("commands");
        drift(&root);
        let before = files(&root);

        let check = printed_json(&root, &["check", "--json"]);
        let strict = printed_json(&root, &["check", "--strict", "--json"]);
        let diff = printed_json(&root, &["diff", "main", "--json"]);
        let gated = printed_json(&root, &["diff", "main", "--json", "--fail-on", "binding"]);
        let bundle = printed_text(&root, &["context", "--for", "src/lib.rs"]);
        let small = [
            "context",
            "--for",
            "src/lib.rs",
            "--budget",
            "500",
            "--json",
        ];
        let bundle_json = printed_json(&root, &small);
        let refused = ply(&root, &["context", "--for", "../outside.rs"]);
        let refused = String::from_utf8(refused.stderr).unwrap();
        assert!(refused.contains("outside the repository"), "{refused}");
        // The fixture has what each command reports, so the comparison
        // isn't between two empty reports.
        assert_eq!(
            check["diagnostics"][0]["code"], "E_BROKEN_ANCHOR",
            "{check}"
        );
        assert_eq!(check["diagnostics"][1]["code"], "W_BODY_DRIFT", "{check}");
        assert_eq!(
            (&check["passed"], &check["strict"]),
            (&json!(false), &json!(false))
        );
        assert_eq!(strict["strict"], true);
        assert_eq!(diff["counts"]["unacknowledged"], 2, "{diff}");
        assert_eq!(
            (&diff["passed"], &diff["fail_on"]),
            (&json!(true), &json!("none"))
        );
        assert_eq!(
            (&gated["passed"], &gated["fail_on"]),
            (&json!(false), &json!("binding"))
        );
        assert!(!diff["evidence"].as_array().unwrap().is_empty(), "{diff}");
        assert!(bundle.contains("adds the flat fee of 1."), "{bundle}");

        for stateless in [false, true] {
            let mut client = Client::start(&root, stateless, json!({}));
            let listed = client.request("tools/list", json!({}));
            let names: Vec<&str> = (listed["result"]["tools"].as_array().unwrap().iter())
                .map(|tool| tool["name"].as_str().unwrap())
                .collect();
            assert_eq!(
                names,
                ["ply_context", "ply_check", "ply_diff", "ply_search"]
            );

            let hits = client.json(
                "ply_search",
                json!({"query":"fee", "path":"src/lib.rs", "authorities":["binding"], "limit":1}),
            );
            assert_eq!(
                hits,
                printed_json(
                    &root,
                    &[
                        "search",
                        "fee",
                        "--for",
                        "src/lib.rs",
                        "--authority",
                        "binding",
                        "--limit",
                        "1",
                        "--json"
                    ]
                )
            );
            assert_eq!(hits["results"][0]["authority"], "binding");
            let got = client.json("ply_check", whole("ply_check", json!({})));
            assert_eq!(without_view(got), check);
            let got = client.json("ply_check", whole("ply_check", json!({"strict": true})));
            assert_eq!(without_view(got), strict);

            let got = client.json("ply_diff", whole("ply_diff", json!({})));
            assert_eq!(without_view(got), diff);
            let got = client.json("ply_diff", whole("ply_diff", json!({"fail_on": "binding"})));
            assert_eq!(without_view(got), gated);

            let paths = json!({"paths": ["src/lib.rs"]});
            assert_eq!(client.text("ply_context", paths), bundle);
            let as_json = json!({"paths": ["src/lib.rs"], "token_budget": 500, "format": "json"});
            assert_eq!(client.json("ply_context", as_json), bundle_json);

            // A path outside the repository is refused with the command's
            // words: the tool reads no file that the command wouldn't.
            let outside = json!({"paths": ["../outside.rs"]});
            let (refusal, failed) = client.call("ply_context", outside);
            assert!(failed, "{refusal:?}");
            assert_eq!(format!("error: {}\n", refusal[0]), refused);

            // The evidence comes with the item that it's for, so `limit`
            // bounds an answer that has evidence, and no page repeats it.
            let mut paged = Vec::new();
            for offset in 0..2 {
                let page =
                    json!({"base": "main", "include_evidence": true, "limit": 1, "offset": offset});
                let page = client.json("ply_diff", page);
                let shown = &page["unacknowledged"][0]["anchor"];
                let evidence = page["evidence"].as_array().unwrap().clone();
                assert!(
                    evidence.iter().all(|piece| &piece["anchor"] == shown),
                    "{page}"
                );
                paged.push(evidence);
            }
            assert_eq!(&paged.concat(), diff["evidence"].as_array().unwrap());

            // The default view is smaller than the command's output, and
            // says so. Its verdict is still the one for the whole report.
            let compact = client.json("ply_diff", json!({"base": "main"}));
            assert_eq!(compact["evidence"], json!([]));
            assert_eq!(compact["view"]["include_evidence"], false);
            assert_eq!(compact["counts"], diff["counts"]);

            assert!(client.finish().success());
        }
        assert_eq!(files(&root), before, "a tool changed a file");
        fs::remove_dir_all(&root).unwrap();
    }

    /// One server runs for a whole agent session, while the agent and the
    /// user edit docs and code. An answer from before an edit would tell the
    /// agent that a rule still says what it said, or that its own change
    /// drifted nothing. Each call reads the working tree again.
    #[test]
    fn an_edit_between_two_calls_changes_the_second_answer() {
        let root = repo("edits");
        let mut client = Client::start(&root, false, json!({}));
        let paths = || json!({"paths": ["src/lib.rs"]});

        let bundle = client.text("ply_context", paths());
        assert!(bundle.contains("adds the flat fee of 1."), "{bundle}");
        let check = client.json("ply_check", json!({}));
        assert_eq!(check["diagnostics"], json!([]), "{check}");
        let diff = client.json("ply_diff", json!({"base": "main"}));
        assert_eq!(diff["counts"]["unacknowledged"], 0, "{diff}");

        // A doc changes.
        write(
            &root,
            "docs/charge.md",
            &RULE.replace("fee of 1", "fee of 3"),
        );
        let bundle = client.text("ply_context", paths());
        assert!(bundle.contains("adds the flat fee of 3."), "{bundle}");
        assert_eq!(
            bundle,
            printed_text(&root, &["context", "--for", "src/lib.rs"])
        );

        // A file of code changes.
        write(&root, "src/lib.rs", &CHARGE.replace("+ 1", "+ 3"));
        let check = client.json("ply_check", whole("ply_check", json!({})));
        let codes: Vec<&str> = (check["diagnostics"].as_array().unwrap().iter())
            .map(|diagnostic| diagnostic["code"].as_str().unwrap())
            .collect();
        assert!(codes.contains(&"W_BODY_DRIFT"), "{check}");
        assert_eq!(
            without_view(check),
            printed_json(&root, &["check", "--json"])
        );
        let diff = client.json("ply_diff", json!({"base": "main"}));
        assert_ne!(diff["counts"]["unacknowledged"], 0, "{diff}");

        assert!(client.finish().success());
        fs::remove_dir_all(&root).unwrap();
    }

    /// An unlinked living requirement is discoverable on the first run.
    /// A stronger text match in an open change cannot silently replace it.
    #[test]
    fn search_finds_an_unlinked_requirement_over_mcp_and_the_cli() {
        let root = empty_folder("search");
        let spec = "openspec/specs/auth/spec.md";
        let delta = "openspec/changes/add-mfa/specs/auth/spec.md";
        let archived = "openspec/changes/archive/old/specs/auth/spec.md";
        write(
            &root,
            spec,
            "# Auth\n### Requirement: Login\nA sessionToken expires.\n",
        );
        write(&root, delta, "# Session token\nOnly in a proposal.");
        write(&root, archived, "# Session token\nOld policy.");
        let before = files(&root);
        let mut client = Client::start(&root, true, json!({}));
        let got = client.json("ply_search", json!({"query":"Session token"}));
        assert_eq!(
            got,
            printed_json(&root, &["search", "Session token", "--json"])
        );
        assert_eq!(got["view"]["matched"], 2);
        assert_eq!(got["unlinked_docs"], 2);
        assert_eq!(got["results"][0]["path"], spec);
        assert_eq!(got["results"][0]["heading"], "### Requirement: Login");
        assert_eq!(got["results"][0]["evidence"], "prose");
        assert_eq!(got["results"][0]["progress"], "unknown");
        let args = json!({"query":"sessionToken", "kinds":["spec"], "change":delta, "include_inactive":true, "limit":1});
        let selected = client.json("ply_search", args);
        assert_eq!(
            selected,
            printed_json(
                &root,
                &[
                    "search",
                    "sessionToken",
                    "--kind",
                    "spec",
                    "--change",
                    delta,
                    "--include-inactive",
                    "--limit",
                    "1",
                    "--json"
                ]
            )
        );
        assert_eq!(selected["results"][0]["path"], delta);
        assert_eq!(selected["results"][0]["current"], false);
        assert_eq!(selected["view"]["matched"], 3);
        assert_eq!(selected["view"]["returned"], 1);
        let last = client.json(
            "ply_search",
            json!({"query":"sessionToken","include_inactive":true,"offset":2}),
        );
        assert_eq!(last["results"][0]["path"], archived);
        assert_eq!(last["results"][0]["inactive"], true);
        for invalid in [
            json!({"query":"session","knds":["spec"]}),
            json!({"query":"session","authorities":["fake"]}),
            json!({"query":"session","path":"../outside"}),
            json!({"query":"session","change":archived}),
            json!({"query":"session","limit":0}),
            json!({"query":"session","limit":1001}),
            json!({"query":" --- "}),
            json!({}),
        ] {
            assert!(client.call("ply_search", invalid.clone()).1, "{invalid}");
        }
        assert!(client.finish().success());
        assert_eq!(before, files(&root));
        fs::remove_dir_all(&root).unwrap();
    }

    /// A repository that adopts Ply on its OpenSpec files has no anchor and
    /// no link yet. An empty bundle there reads as "no rule applies", which
    /// is the wrong conclusion, so the tool's answer says that no doc is
    /// linked, as the command's does. `change` selects a change as
    /// `--change` does.
    #[test]
    fn in_an_openspec_repository_with_no_link_the_context_tool_says_so() {
        let root = empty_folder("openspec");
        write(&root, "src/lib.rs", "pub fn login() {}\n");
        write(
            &root,
            "openspec/specs/auth/spec.md",
            "# Auth\n\nA session lasts 1 day.\n",
        );
        let delta = "openspec/changes/add-mfa/specs/auth/spec.md";
        write(&root, delta, "# Delta\n\nA session lasts 1 hour.\n");

        let mut client = Client::start(&root, false, json!({}));
        let bundle = client.text("ply_context", json!({"paths": ["src/lib.rs"]}));
        assert!(
            bundle.contains("No doc is linked to `src/lib.rs`. A rule can still apply."),
            "{bundle}"
        );
        assert!(!bundle.contains("A session lasts"), "{bundle}");
        assert_eq!(
            bundle,
            printed_text(&root, &["context", "--for", "src/lib.rs"])
        );

        let change = "openspec/changes/add-mfa";
        let selected = json!({"paths": ["src/lib.rs"], "change": change, "format": "json"});
        let selected = client.json("ply_context", selected);
        let printed = [
            "context",
            "--for",
            "src/lib.rs",
            "--change",
            change,
            "--json",
        ];
        assert_eq!(selected, printed_json(&root, &printed));
        assert_eq!(selected["selected_change"], change, "{selected}");

        let gone = json!({"paths": ["src/lib.rs"], "change": "openspec/changes/gone"});
        let (refusal, failed) = client.call("ply_context", gone);
        assert!(
            failed && refusal[0].contains("openspec/changes/gone"),
            "{refusal:?}"
        );

        assert!(client.finish().success());
        fs::remove_dir_all(&root).unwrap();
    }

    /// The model writes the `root` argument, and a model can be told by a
    /// file that it reads to name any folder. The client's roots are the
    /// folders that the user opened, so the server reads another repository
    /// only inside one of them, and refuses the rest.
    #[test]
    fn a_root_outside_the_clients_roots_is_refused() {
        let served = repo("roots-served");
        let other = repo("roots-other");
        write(
            &other,
            "docs/charge.md",
            &RULE.replace("fee of 1", "fee of 7"),
        );
        let mut client = Client::start(&served, false, json!({"roots": {}}));

        let mut call_with_roots = |tool: &str, mut arguments: Value, roots: &[&Path]| {
            arguments["root"] = other.to_string_lossy().into_owned().into();
            let id = client.ask("tools/call", json!({"name": tool, "arguments": arguments}));
            let asked = client.read();
            assert_eq!(asked["method"], "roots/list", "{asked}");
            let roots: Vec<Value> = roots.iter().map(|root| json!({"uri": uri(root)})).collect();
            let listed = json!({"jsonrpc": "2.0", "id": asked["id"], "result": {"roots": roots}});
            client.send(&listed);
            let answer = client.read();
            assert_eq!(answer["id"], id, "{answer}");
            blocks(&answer)
        };

        let paths = json!({"paths": ["src/lib.rs"]});
        let attempts = [
            ("ply_context", paths.clone()),
            ("ply_check", json!({})),
            ("ply_diff", json!({"base": "main"})),
        ];
        for (tool, arguments) in attempts {
            let (refusal, failed) = call_with_roots(tool, arguments, &[&served]);
            assert!(failed, "{tool}: {refusal:?}");
            assert!(
                refusal[0].contains("isn't a folder inside the roots that the client lists"),
                "{refusal:?}"
            );
            assert!(!refusal.concat().contains("fee of 7"), "{refusal:?}");
        }

        // Inside a root, the answer is the other repository's.
        let (bundle, failed) = call_with_roots("ply_context", paths, &[&served, &other]);
        assert!(
            !failed && bundle[0].contains("adds the flat fee of 7."),
            "{bundle:?}"
        );
        assert_eq!(
            bundle[0],
            printed_text(&other, &["context", "--for", "src/lib.rs"])
        );

        // With no `root`, the server asks nothing and reads its own.
        let own = client.text("ply_context", json!({"paths": ["src/lib.rs"]}));
        assert!(own.contains("adds the flat fee of 1."), "{own}");

        assert!(client.finish().success());
        fs::remove_dir_all(&served).unwrap();
        fs::remove_dir_all(&other).unwrap();
    }

    /// A client or a proxy that sends a line that the server can't read must
    /// not end the agent's session: the server answers with an error and
    /// reads on. The limit on a line keeps one message from taking all of
    /// the machine's memory, and the error keeps the client from waiting for
    /// an answer that never comes.
    #[test]
    fn a_malformed_line_and_an_oversized_line_get_an_error_and_the_next_call_works() {
        let root = repo("lines");
        let mut client = Client::start(&root, false, json!({}));

        client.send_line("{\"jsonrpc\": \"2.0\", \"id\": 50, \"method\": \"tools/list\"");
        let malformed = client.read();
        assert_eq!(malformed["error"]["code"], -32700, "{malformed}");
        assert!(malformed.get("id").is_none(), "{malformed}");
        let check = client.json("ply_check", json!({}));
        assert_eq!(check["passed"], true, "{check}");

        let padding = "x".repeat(ply_mcp::MAX_LINE_BYTES);
        let oversized =
            json!({"jsonrpc": "2.0", "id": 51, "method": "ping", "params": {"padding": padding}});
        client.send(&oversized);
        let refused = client.read();
        assert_eq!(refused["error"]["code"], -32600, "{refused}");
        assert!(refused.get("id").is_none(), "{refused}");
        let check = client.json("ply_check", json!({}));
        assert_eq!(check["passed"], true, "{check}");

        assert!(client.finish().success());
        fs::remove_dir_all(&root).unwrap();
    }

    /// `ply mcp --manifest` is what setup instructions and the eval's
    /// stand-in server read to learn the tools without a session. If it
    /// listed other tools or schemas than the running server, they would
    /// describe a server that doesn't exist.
    #[test]
    fn the_manifest_lists_the_tools_that_the_server_lists() {
        let root = empty_folder("manifest");
        let manifest = printed_json(&root, &["mcp", "--manifest"]);
        let manifest = manifest.as_array().unwrap();
        let mut client = Client::start(&root, true, json!({}));
        let listed = client.request("tools/list", json!({}));
        let listed = listed["result"]["tools"].as_array().unwrap();
        assert_eq!(manifest.len(), 4);
        assert_eq!(listed.len(), manifest.len());
        for (printed, served) in manifest.iter().zip(listed) {
            assert_eq!(printed["name"], served["name"]);
            assert_eq!(printed["description"], served["description"]);
            assert_eq!(printed["input_schema"], served["inputSchema"]);
        }
        assert!(client.finish().success());
        fs::remove_dir_all(&root).unwrap();
    }
}
