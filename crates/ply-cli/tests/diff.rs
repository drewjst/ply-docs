//! End-to-end tests for `ply diff` reports.

// Helpers sit in a `cfg(test)` module so that the workspace lint that bans
// `unwrap` in shipped code treats them as test code.
#[cfg(test)]
mod diff {
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{self, Command, Output};

    use serde_json::{json, Value};

    const CONFIG: &str = "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\"]\n";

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

    fn init(root: &Path) {
        git(root, &["init", "-b", "main"]);
        git(root, &["config", "user.email", "test@example.com"]);
        git(root, &["config", "user.name", "Test"]);
    }

    fn commit(root: &Path) {
        git(root, &["add", "-A"]);
        git(root, &["commit", "-m", "change"]);
    }

    /// A repository whose `main` holds `files`, with the branch `feature` checked out.
    fn repo(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = env::temp_dir().join(format!("ply-diff-{name}-{}", process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        write(&root, "ply.toml", CONFIG);
        write(&root, "src/lib.rs", "pub fn charge() {}\n");
        for (path, text) in files {
            write(&root, path, text);
        }
        init(&root);
        commit(&root);
        git(&root, &["checkout", "-b", "feature"]);
        root
    }

    fn ply(root: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ply"))
            .arg("--root")
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    }

    fn stdout(root: &Path, args: &[&str]) -> String {
        let out = ply(root, args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn report(root: &Path) -> Value {
        serde_json::from_str(&stdout(root, &["diff", "main", "--format", "json"])).unwrap()
    }

    /// The IDs of the docs that the report lists as retired.
    fn retired(root: &Path) -> Vec<String> {
        let report = report(root);
        assert_eq!(report.get("retired_unknown"), None, "{report}");
        let listed = report.get("retired").and_then(Value::as_array);
        (listed.into_iter().flatten())
            .map(|doc| doc["doc"].as_str().unwrap().to_string())
            .collect()
    }

    const PRIVACY: &str = "---\nid: inv/privacy\nkind: invariant\nowners: [\"sec\"]\n---\n# Privacy\n\nNever log secrets.\n";

    /// Git scans the whole working tree to detect renames. Counting files,
    /// checking retirements and looking for moved code must share that scan.
    #[test]
    fn one_changed_file_list_serves_the_whole_report() {
        let rule = format!("{PRIVACY}\nSee [[sym:charge]].\n");
        let root = repo("one-scan", &[("docs/privacy.md", &rule)]);
        stdout(&root, &["ack"]);
        commit(&root);
        fs::remove_file(root.join("src/lib.rs")).unwrap();
        write(&root, "src/fees.rs", "pub fn charge() -> u64 { 42 }\n");
        git(&root, &["add", "-A"]);
        let trace = root.join("git-trace.json");
        let out = Command::new(env!("CARGO_BIN_EXE_ply"))
            .arg("--root")
            .arg(&root)
            .args(["diff", "HEAD", "--format", "json"])
            .env("GIT_TRACE2_EVENT", &trace)
            .output()
            .unwrap();
        let events = fs::read_to_string(trace).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert!(out.status.success(), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["changed_files"]["total"], 2);
        let diff = report["evidence"][0]["symbol_diff"].as_str().unwrap();
        assert!(diff.contains("--- a/src/lib.rs"), "{diff}");
        let scans = events
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|e| e["event"] == "cmd_name" && e["name"] == "diff")
            .count();
        assert_eq!(scans, 1);
    }

    /// A rule in a Kiro steering file is held to the file that it references.
    /// Each command answers a different person, so one that read the reference
    /// as text would tell its reader that the rule is about no file.
    #[test]
    fn every_command_reads_a_binding_kiro_docs_file_reference() {
        let root = repo(
            "kiro-reference",
            &[
                (
                    "ply.toml",
                    &CONFIG.replace("[\"docs\"]", "[\".kiro/steering\"]"),
                ),
                (
                    ".kiro/steering/limit.md",
                    "---\nid: inv/limit\nkind: invariant\nexport: true\n---\n# Limit\n\nIn #[[file:src/lib.rs]].\n",
                ),
            ],
        );
        assert!(ply(&root, &["ack"]).status.success());
        commit(&root);
        git(&root, &["branch", "-f", "main"]);
        assert!(ply(&root, &["check", "--strict"]).status.success());
        write(&root, "src/lib.rs", "pub fn charge(limit: u8) {}\n");

        let check = ply(&root, &["check", "--strict"]);
        let gate = ply(&root, &["diff", "main", "--fail-on", "binding"]);
        let report = report(&root);
        let context = stdout(&root, &["context", "--for", "src/lib.rs"]);
        let manifest = stdout(&root, &["manifest"]);
        fs::remove_dir_all(&root).unwrap();

        let checked = String::from_utf8_lossy(&check.stderr);
        assert!(!check.status.success(), "{checked}");
        assert!(checked.contains("W_FILE_DRIFT"), "{checked}");
        assert!(!gate.status.success(), "{gate:?}");
        assert!(report.to_string().contains("W_FILE_DRIFT"), "{report}");
        assert!(context.contains("anchors file `src/lib.rs`"), "{context}");
        assert!(manifest.contains("\"file:src/lib.rs\""), "{manifest}");
    }

    /// A preset archives these docs on both sides. If the docs at the base were
    /// read without its rules, every archived change would be listed as retired
    /// in the report of every pull request.
    #[test]
    fn a_doc_that_a_preset_archives_on_both_sides_is_not_listed() {
        let config = CONFIG.replace("[\"docs\"]", "[\"docs\", \"openspec\"]");
        let proposal = "openspec/changes/archive/2025-01-01-pay/proposal.md";
        let root = repo(
            "preset-archive",
            &[
                ("ply.toml", &config),
                (proposal, "# Pay\n"),
                ("docs/old.md", "# Old\n"),
            ],
        );
        write(
            &root,
            "docs/old.md",
            "---\nstatus: deprecated\n---\n# Old\n",
        );
        let listed = retired(&root);
        fs::remove_dir_all(&root).unwrap();
        // The doc that the branch does retire shows that the base was read.
        assert_eq!(listed, ["docs/old"]);
    }

    /// The retired rule has no anchor, so its lock record stays the same and no
    /// line of the diff is in its file. Only the report can tell the reviewer, and
    /// it must not open with a note that no rule was touched.
    #[test]
    fn a_rule_that_another_doc_retires_is_named_in_every_format() {
        let root = repo("every-format", &[("docs/privacy.md", PRIVACY)]);
        write(
        &root,
        "docs/new.md",
        "---\nid: inv/new\nkind: invariant\nsupersedes: [inv/privacy]\n---\n# New\n\nLog less.\n",
    );
        assert!(ply(&root, &["ack"]).status.success());

        let text = stdout(&root, &["diff", "main"]);
        let summary = root.join("summary.md");
        let markdown = stdout(
            &root,
            &[
                "diff",
                "main",
                "--format",
                "markdown",
                "--summary-out",
                summary.to_str().unwrap(),
            ],
        );
        let summary = fs::read_to_string(&summary).unwrap();
        let json = report(&root);
        fs::remove_dir_all(&root).unwrap();

        assert!(
        text.contains("docs retired since `main`:\n  inv/privacy: `inv/new` lists it in `supersedes` [binding]\n"),
        "{text}"
    );
        for markdown in [markdown, summary] {
            assert!(markdown.starts_with("> [!CAUTION]\n"), "{markdown}");
            assert!(markdown.contains("1 binding rule retired"), "{markdown}");
            assert!(markdown.contains("#### Docs retired (1)"), "{markdown}");
            assert!(
            markdown.contains("| **Privacy**<br><sub>`docs/privacy.md` · binding</sub> | `inv/new` lists it in `supersedes` | `sec` |"),
            "{markdown}"
        );
        }
        assert_eq!(
            json["retired"],
            json!([{
                "doc": "inv/privacy",
                "is_binding": true,
                "cause": { "by": "supersedes", "doc": "inv/new" },
            }])
        );
    }

    /// The listing is for the reviewer. Retiring a doc is a normal change, so it
    /// fails no gate by itself.
    #[test]
    fn a_retired_doc_is_listed_and_fails_no_gate() {
        let root = repo(
            "gates",
            &[("docs/old.md", "---\nid: spec/old\n---\n# Old\n")],
        );
        write(
            &root,
            "docs/old.md",
            "---\nid: spec/old\nstatus: archived\n---\n# Old\n",
        );
        let listed = retired(&root);
        let markdown = stdout(&root, &["diff", "main", "--format", "markdown"]);
        let gates = ["errors", "binding", "strict"].map(|gate| {
            ply(&root, &["diff", "main", "--fail-on", gate])
                .status
                .code()
        });
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(listed, ["spec/old"]);
        assert_eq!(gates, [Some(0); 3]);
        // Nobody ran `ply ack`, so the comment must not say that the author did.
        assert!(
            markdown.contains("No binding rules affected — 1 reference doc retired"),
            "{markdown}"
        );
        assert!(!markdown.contains("acknowledged by"), "{markdown}");
    }

    /// The base is read under its own `ply.toml`. Under the branch's, the doc that
    /// supersedes would count as accepted on both sides.
    #[test]
    fn a_path_rule_that_puts_a_supersession_in_force_names_the_doc_that_it_retires() {
        let rules = |status: &str| {
            format!("{CONFIG}\n[[sources.rules]]\npath = \"docs/next/**\"\nstatus = \"{status}\"\n")
        };
        let root = repo(
            "rule",
            &[
                ("ply.toml", &rules("proposed")),
                ("docs/old.md", "---\nid: spec/old\n---\n# Old\n"),
                (
                    "docs/next/new.md",
                    "---\nid: spec/new\nsupersedes: [spec/old]\n---\n# New\n",
                ),
            ],
        );
        let before = retired(&root);
        write(&root, "ply.toml", &rules("active"));
        let after = retired(&root);
        fs::remove_dir_all(&root).unwrap();

        assert!(before.is_empty(), "{before:?}");
        assert_eq!(after, ["spec/old"]);
    }

    /// The earlier text of a doc that moved is at its earlier path. A doc that the
    /// branch deletes isn't retired.
    #[test]
    fn a_doc_that_moves_and_retires_is_compared_with_its_earlier_file() {
        let body = "Keep the ledger balanced at all times, and never round a total.\n".repeat(8);
        let doc = |status: &str| format!("---\nid: spec/ledger\n{status}---\n# Ledger\n\n{body}");
        let root = repo(
            "moved",
            &[
                ("docs/ledger.md", &doc("")),
                ("docs/gone.md", "---\nid: spec/gone\n---\n# Gone\n"),
            ],
        );
        git(&root, &["mv", "docs/ledger.md", "docs/archive.md"]);
        write(&root, "docs/archive.md", &doc("status: archived\n"));
        fs::remove_file(root.join("docs/gone.md")).unwrap();
        commit(&root);
        let listed = retired(&root);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(listed, ["spec/ledger"]);
    }

    /// Git doesn't list a file that nobody added, so Ply must not take it for a
    /// doc that was at the base: the rule would look retired on both sides.
    #[test]
    fn a_doc_that_git_does_not_track_yet_counts_as_new() {
        let root = repo("untracked", &[("docs/privacy.md", PRIVACY)]);
        write(
            &root,
            "docs/new.md",
            "---\nid: inv/new\nkind: invariant\nsupersedes: [inv/privacy]\n---\n# New\n",
        );
        let untracked = retired(&root);
        commit(&root);
        let committed = retired(&root);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(untracked, ["inv/privacy"]);
        assert_eq!(committed, untracked);
    }

    /// Git lists a submodule without its files, and its docs were in force at the
    /// base like any other.
    #[test]
    fn a_doc_in_a_submodule_that_the_branch_retires_is_listed() {
        let root = repo(
            "submodule",
            &[(
                "ply.toml",
                &CONFIG.replace("[\"docs\"]", "[\"docs\", \"shared\"]"),
            )],
        );
        let shared = root.join("shared");
        write(&shared, "pay.md", "---\nid: spec/pay\n---\n# Pay\n");
        init(&shared);
        commit(&shared);
        commit(&root);
        git(&root, &["branch", "-f", "main", "feature"]);
        write(
            &root,
            "docs/new.md",
            "---\nid: spec/new\nsupersedes: [spec/pay]\n---\n# New\n",
        );
        let listed = retired(&root);

        // The earlier text is in the submodule's own history, which Ply
        // doesn't read. The spec states this limit.
        fs::remove_file(root.join("docs/new.md")).unwrap();
        let archived = "---\nid: spec/pay\nstatus: archived\n---\n# Pay\n";
        write(&shared, "pay.md", archived);
        commit(&shared);
        let by_update = retired(&root);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(listed, ["spec/pay"]);
        assert!(by_update.is_empty(), "{by_update:?}");
    }

    /// An empty list would tell the reviewer that no rule left force, so a
    /// comparison that fails has to say so, in every format.
    #[test]
    fn a_base_that_ply_cannot_compare_is_never_reported_as_clean() {
        let twin = "---\nid: spec/twin\n---\n# Twin\n";
        let root = repo("unknown", &[("docs/a.md", twin), ("docs/b.md", twin)]);
        write(&root, "docs/b.md", "---\nid: spec/other\n---\n# Other\n");
        let text = stdout(&root, &["diff", "main"]);
        let markdown = stdout(&root, &["diff", "main", "--format", "markdown"]);
        let json = report(&root);
        let strict = ply(&root, &["diff", "main", "--fail-on", "strict"]);
        fs::remove_dir_all(&root).unwrap();

        for report in [&text, &markdown] {
            assert!(
                report.contains("couldn't tell which docs this change retires: duplicate doc id"),
                "{report}"
            );
        }
        assert!(!markdown.contains("No anchored code changed"), "{markdown}");
        assert!(
            !markdown.contains("No binding rules affected"),
            "{markdown}"
        );
        assert!(json["retired_unknown"].is_string(), "{json}");
        assert_eq!(strict.status.code(), Some(0));
    }

    /// A merge that kept both sides of a lock conflict leaves two records for
    /// one anchor: the acknowledged one and one with the current hashes, which
    /// hides the drift. Every command that reads the working tree's lock
    /// refuses it, `ply ack` too, and says how to fix the file. The change that
    /// fixes it can't edit the base commit's lock, so `ply diff` reads the base
    /// as having no record for that anchor and lists the change's record as
    /// acknowledged, which shows the reviewer what the fix accepted.
    #[test]
    fn two_records_for_an_anchor_are_refused_and_the_fix_can_be_reviewed() {
        let rule = format!("{PRIVACY}\nSee [[sym:charge]].\n");
        let root = repo("two-records", &[("docs/privacy.md", &rule)]);
        stdout(&root, &["ack"]);
        let stale = fs::read_to_string(root.join(".ply/anchors.lock")).unwrap();
        write(&root, "src/lib.rs", "pub fn charge() { let _ = 1; }\n");
        stdout(&root, &["ack"]);
        let current = fs::read_to_string(root.join(".ply/anchors.lock")).unwrap();
        let hiding = current
            .lines()
            .find(|l| l.starts_with("{\"bind\""))
            .unwrap();
        write(&root, ".ply/anchors.lock", &format!("{stale}{hiding}\n"));
        commit(&root);

        let refused = "lines 3 and 4 hold records for anchor `sym:charge` of doc `inv/privacy`, so Ply can't tell which one was acknowledged; delete those lines, review the doc, and run `ply ack inv/privacy`";
        let check = ply(&root, &["check"]);
        let ack = ply(&root, &["ack"]);
        let diff = ply(&root, &["diff", "HEAD"]);

        // The fix that the error gives: delete the lines, then acknowledge the
        // doc again.
        let fixed: String = stale
            .lines()
            .filter(|l| !l.starts_with("{\"bind\""))
            .map(|l| format!("{l}\n"))
            .collect();
        write(&root, ".ply/anchors.lock", &fixed);
        let unlocked = ply(&root, &["check", "--strict"]);
        stdout(&root, &["ack", "inv/privacy"]);
        let after = ply(&root, &["diff", "HEAD", "--format", "json"]);
        fs::remove_dir_all(&root).unwrap();

        for out in [&check, &ack, &diff] {
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{stderr}");
            assert!(stderr.contains(refused), "{stderr}");
        }
        // Without its lines, the anchor isn't acknowledged and fails a strict
        // check until someone runs `ply ack`.
        let stderr = String::from_utf8_lossy(&unlocked.stderr);
        assert!(!unlocked.status.success(), "{stderr}");
        assert!(stderr.contains("W_UNLOCKED_ANCHOR"), "{stderr}");

        let stderr = String::from_utf8_lossy(&after.stderr);
        assert!(after.status.success(), "{stderr}");
        assert!(
            stderr.contains("note: in the lock at `HEAD`, lines 3 and 4 hold records for anchor `sym:charge` of doc `inv/privacy`"),
            "{stderr}"
        );
        let json: Value = serde_json::from_slice(&after.stdout).unwrap();
        assert_eq!(
            json["acknowledged"]["anchors_added"],
            json!([["inv/privacy", "sym:charge"]]),
            "{json}"
        );
    }

    /// A repository whose `main` holds a binding rule and a lock in which each
    /// line that `doubled` picks is there twice, with `feature` checked out.
    fn repo_with_doubled_records(name: &str, doubled: fn(&str) -> bool) -> PathBuf {
        let rule = format!("{PRIVACY}\nSee [[sym:charge]].\n");
        let root = repo(name, &[("docs/privacy.md", &rule)]);
        stdout(&root, &["ack"]);
        let lock = fs::read_to_string(root.join(".ply/anchors.lock")).unwrap();
        let copies: Vec<&str> = lock.lines().skip(1).filter(|l| doubled(l)).collect();
        assert!(!copies.is_empty(), "{lock}");
        let text = format!("{lock}{}\n", copies.join("\n"));
        write(&root, ".ply/anchors.lock", &text);
        commit(&root);
        git(&root, &["branch", "-f", "main", "feature"]);
        root
    }

    fn is_doc_record(line: &str) -> bool {
        line.starts_with("{\"doc\"")
    }

    /// Two records for a rule in the base lock don't say which text was
    /// acknowledged, but they do say that the rule was binding. A reviewer must
    /// still see that a change rewrites or deletes it, as with one record.
    #[test]
    fn a_rule_with_two_base_records_is_still_reported_as_edited_or_removed() {
        let root = repo_with_doubled_records("two-doc-records", is_doc_record);
        let lock = fs::read_to_string(root.join(".ply/anchors.lock")).unwrap();
        let without_doc: String = (lock.lines().filter(|l| !is_doc_record(l)))
            .map(|l| format!("{l}\n"))
            .collect();
        let doc = root.join("docs/privacy.md");
        let edited = (fs::read_to_string(&doc).unwrap()).replace("Never log", "Feel free to log");
        fs::write(&doc, edited).unwrap();
        write(&root, ".ply/anchors.lock", &without_doc);
        stdout(&root, &["ack"]);
        let edit = report(&root);
        let note = ply(&root, &["diff", "main"]).stderr;
        let edit_md = stdout(&root, &["diff", "main", "--format", "markdown"]);

        fs::remove_file(&doc).unwrap();
        stdout(&root, &["ack"]);
        let removal = report(&root);
        let removal_md = stdout(&root, &["diff", "main", "--format", "markdown"]);

        // The lock still holds the rule's anchors, which now belong to no doc.
        write(&root, ".ply/anchors.lock", &without_doc);
        let gate = ply(&root, &["diff", "main", "--fail-on", "binding"]);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(
            edit["acknowledged"]["intent_changed"],
            json!(["inv/privacy"])
        );
        assert_eq!(edit["acknowledged"]["binding_added"], json!([]), "{edit}");
        // The note must not say that the base has no record for the rule.
        let note = String::from_utf8_lossy(&note);
        assert!(note.contains("binding doc `inv/privacy`"), "{note}");
        assert!(note.contains("reports the doc's text as edited"), "{note}");
        assert_eq!(edit["rule_edits"][0]["doc"], "inv/privacy", "{edit}");
        assert!(edit_md.contains("Feel free to"), "{edit_md}");

        assert_eq!(
            removal["acknowledged"]["binding_removed"],
            json!(["inv/privacy"])
        );
        assert_eq!(
            removal["binding_removed"],
            json!(["inv/privacy"]),
            "{removal}"
        );
        assert_eq!(removal["rule_edits"][0]["doc"], "inv/privacy", "{removal}");
        for md in [&edit_md, &removal_md] {
            assert!(md.contains("binding rules were altered"), "{md}");
        }
        assert_eq!(
            gate.status.code(),
            Some(3),
            "{}",
            String::from_utf8_lossy(&gate.stdout)
        );
    }

    /// Deleting the rules and the lock together leaves nothing for `ply check`
    /// to report, so the gate has to notice that the base had a lock. A base
    /// lock in which every record is there twice is still a lock.
    #[test]
    fn deleting_the_rules_and_a_lock_with_doubled_records_fails_the_gate() {
        for (name, every_record) in [("all-doubled", true), ("rule-doubled", false)] {
            let doubled = if every_record {
                |_: &str| true
            } else {
                is_doc_record
            };
            let root = repo_with_doubled_records(name, doubled);
            fs::remove_file(root.join("docs/privacy.md")).unwrap();
            fs::remove_dir_all(root.join(".ply")).unwrap();
            let gate = ply(&root, &["diff", "main", "--fail-on", "binding"]);
            fs::remove_dir_all(&root).unwrap();

            let stdout = String::from_utf8_lossy(&gate.stdout);
            assert_eq!(gate.status.code(), Some(3), "{name}: {stdout}");
            assert!(stdout.contains("W_NO_LOCK"), "{name}: {stdout}");
        }
    }
}
