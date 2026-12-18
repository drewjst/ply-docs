//! The sections a reviewer can find before and after linking a document.
#[cfg(test)]
mod search {
    use std::fs;
    use std::path::PathBuf;
    use std::process::{Command, Output};

    use serde_json::Value;

    struct Repo(PathBuf);

    impl Repo {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ply-search-{name}-{}", std::process::id()));
            if dir.exists() {
                fs::remove_dir_all(&dir).unwrap();
            }
            fs::create_dir_all(dir.join("docs")).unwrap();
            Self(dir)
        }

        fn write(&self, path: &str, text: &str) {
            let file = self.0.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }

        fn run(&self, args: &[&str]) -> Output {
            Command::new(env!("CARGO_BIN_EXE_ply"))
                .arg("--root")
                .arg(&self.0)
                .arg("search")
                .args(args)
                .env("PLY_NO_CACHE", "1")
                .output()
                .unwrap()
        }

        fn search(&self, args: &[&str]) -> Value {
            let mut args = args.to_vec();
            args.push("--json");
            let out = self.run(&args);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            serde_json::from_slice(&out.stdout).unwrap()
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_full_match_beats_a_partial_heading_and_repetition_cannot_buy_rank() {
        let repo = Repo::new("rank");
        repo.write("docs/a.md", "## Session session\nSession session\n## Login\nSession\nToken\n## Retry\nsession_token");
        repo.write("docs/b.md", "A SESSION TOKEN\n");
        repo.write("docs/z.md", "## SessionToken\nExpires after an hour.\n");
        let out = repo.search(&["SESSION token"]);
        let hits = out["results"].as_array().unwrap();
        let order: Vec<_> = hits
            .iter()
            .map(|h| {
                (
                    h["path"].as_str().unwrap(),
                    h["start_line"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            order,
            [
                ("docs/z.md", 1),
                ("docs/a.md", 3),
                ("docs/a.md", 6),
                ("docs/b.md", 1),
                ("docs/a.md", 1)
            ]
        );
        assert_eq!(hits[0]["excerpt"], "Expires after an hour.");
        assert_eq!(hits[3].get("heading"), Some(&Value::Null));
        let page = repo.search(&["sessionToken", "--offset", "1", "--limit", "2"]);
        assert_eq!(page["view"]["matched"], 5);
        assert_eq!(page["view"]["returned"], 2);
        assert_eq!(page["results"].as_array().unwrap(), &hits[1..3]);
        let past = repo.search(&["session token", "--offset", "10"]);
        assert_eq!(past["view"]["matched"], 5);
        assert_eq!(past["view"]["returned"], 0);
    }

    #[test]
    fn a_section_points_to_the_file_lines_even_with_yaml_fences_and_nested_headings() {
        let repo = Repo::new("lines");
        repo.write("docs/doc.md", &format!("---\ntags: [secret]\n---\n# Parent\n### Child\n```sh\n# fake\n```\n{} HTTPToken {}\n## After\n", "é".repeat(300), "ñ".repeat(300)));
        let out = repo.search(&["http token"]);
        assert_eq!(out["view"]["matched"], 1);
        let hit = &out["results"][0];
        assert_eq!(hit["heading"], "### Child");
        assert_eq!(hit["start_line"], 5);
        assert_eq!(hit["end_line"], 9);
        let text = hit["excerpt"].as_str().unwrap();
        assert!(text.contains("HTTPToken") && text.chars().count() <= 182);
        let empty = repo.run(&["secret"]);
        assert!(empty.status.success());
        let summary = String::from_utf8(empty.stdout).unwrap();
        assert!(
            summary.contains("0 of 0") && summary.contains("1 doc searched, 1 unlinked"),
            "{summary}"
        );
    }

    #[test]
    fn a_retired_doc_cannot_look_current_even_if_its_own_status_is_active() {
        let repo = Repo::new("history");
        repo.write("docs/old.md", "---\nid: old\n---\n# Cache");
        repo.write(
            "docs/new.md",
            "---\nid: new\nsupersedes: [old]\n---\nCache policy",
        );
        repo.write("docs/draft.md", "---\nstatus: draft\n---\n# Cache");
        repo.write("docs/scratch.md", "---\nkind: scratch\n---\n# Cache");
        let out = repo.search(&["cache"]);
        assert_eq!(out["searched_docs"], 2);
        assert_eq!(out["results"][0]["doc_id"], "new");
        let history = repo.search(&["cache", "--include-inactive"]);
        assert_eq!(history["searched_docs"], 3);
        let old = &history["results"][2];
        assert_eq!(old["doc_id"], "old");
        assert_eq!(old["status"], "active");
        assert_eq!(old["current"], false);
        assert_eq!(old["inactive"], true);
    }

    /// Searching a folder must respect the same boundary as naming the
    /// file directly, even when a wildcard would match the link's name.
    #[cfg(unix)]
    #[test]
    fn folder_search_counts_only_symlinks_that_stay_inside_the_repo() {
        use std::os::unix::fs::symlink;

        let repo = Repo::new("symlinks");
        let other = Repo::new("outside");
        other.write("other.rs", "");
        repo.write("local.rs", "");
        repo.write("docs/auth.md", "Auth policy");
        fs::create_dir(repo.0.join("src")).unwrap();
        let alias = repo.0.join("src/alias.rs");
        symlink(other.0.join("other.rs"), &alias).unwrap();
        repo.write(
            ".ply/links.toml",
            "[[links]]\ndoc='docs/auth.md'\ncode=['src/*.rs']\n",
        );

        assert!(!repo
            .run(&["auth", "--for", "src/alias.rs"])
            .status
            .success());
        assert_eq!(repo.search(&["auth", "--for", "src"])["searched_docs"], 0);
        assert_eq!(repo.search(&["auth"])["unlinked_docs"], 1);

        fs::remove_file(&alias).unwrap();
        symlink("../local.rs", &alias).unwrap();
        assert_eq!(repo.search(&["auth", "--for", "src"])["searched_docs"], 1);
        assert_eq!(repo.search(&["auth"])["unlinked_docs"], 0);
    }

    /// On a case-insensitive filesystem, the caller can spell the path
    /// just like a stale mapping. That can't turn it into a real link.
    #[test]
    fn a_misspelled_mapping_stays_unlinked_for_file_and_folder_searches() {
        let repo = Repo::new("case");
        repo.write("src/lib.rs", "");
        repo.write("docs/auth.md", "Auth policy");
        repo.write(
            ".ply/links.toml",
            "[[links]]\ndoc='docs/auth.md'\ncode=['SRC/lib.rs']\n",
        );
        assert_eq!(repo.search(&["auth"])["unlinked_docs"], 1);
        for path in ["src", "src/lib.rs", "SRC", "SRC/lib.rs"] {
            if repo.0.join(path).exists() {
                assert_eq!(
                    repo.search(&["auth", "--for", path])["searched_docs"],
                    0,
                    "{path}"
                );
            } else {
                assert!(!repo.run(&["auth", "--for", path]).status.success());
            }
        }
        repo.write(
            ".ply/links.toml",
            "[[links]]\ndoc='docs/auth.md'\ncode=['src/lib.rs']\n",
        );
        for path in [".", "src", "src/lib.rs"] {
            assert_eq!(
                repo.search(&["auth", "--for", path])["searched_docs"],
                1,
                "{path}"
            );
        }
    }

    /// A link from another source must not make a deleted file look like
    /// a second reason for the hit.
    #[test]
    fn folder_search_explains_only_the_links_that_resolve() {
        let repo = Repo::new("reasons");
        repo.write("src/login.rs", "");
        repo.write("docs/policy.md", "Login [[file:src/gone.rs]]");
        repo.write(
            ".ply/links.toml",
            "[[links]]\ndoc='docs/policy.md'\ncode=['src/login.rs']\n",
        );
        let out = repo.search(&["login", "--for", "src"]);
        let reasons = out["results"][0]["relevance"].as_array().unwrap();
        assert_eq!(reasons.len(), 2);
        assert_eq!(reasons[0]["origin"], "mapping");
        assert_eq!(reasons[1]["origin"], "search");
    }

    /// Path matching normalizes separators, but a backslash on Unix
    /// names a different file. A broken anchor cannot satisfy --for.
    #[cfg(unix)]
    #[test]
    fn a_normalized_name_is_no_substitute_for_a_resolved_anchor() {
        let repo = Repo::new("backslash");
        repo.write("src/login.rs", "");
        repo.write("docs/policy.md", r"Login [[file:src\login.rs]]");
        assert_eq!(repo.search(&["login"])["unlinked_docs"], 1);
        assert_eq!(
            repo.search(&["login", "--for", "src/login.rs"])["searched_docs"],
            0
        );
    }

    /// A one-line excerpt may leave out a matching term, and a partial
    /// match must not claim that every word in the query was present.
    #[test]
    fn text_explains_matches_beyond_the_excerpt_and_the_path_filter() {
        let repo = Repo::new("text");
        repo.write("docs/auth.md", "# Login\nSession token\nExpiry\n");
        repo.write("src/auth.rs", "");
        repo.write(
            ".ply/links.toml",
            "[[links]]\ndoc='docs/auth.md'\ncode=['src/**']\n",
        );
        let out = repo.run(&["sessionToken expiry missing", "--for", "src/auth.rs"]);
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        let why = text
            .lines()
            .find(|line| line.contains("matches"))
            .unwrap_or_else(|| panic!("missing match details in {text}"));
        assert!(
            why.contains("expiry") && why.contains("session") && why.contains("token"),
            "{why}"
        );
        assert!(!why.contains("missing"), "{why}");
        assert!(why.contains("src/**"), "{why}");
    }

    /// A search for a word should also find the acronym suffix of a
    /// camel-case identifier. Authority alone must narrow those hits.
    #[test]
    fn an_authority_filter_alone_narrows_identifier_matches() {
        let repo = Repo::new("authority");
        repo.write("docs/api.md", "Pass the sessionID to the server.");
        repo.write(
            "docs/rule.md",
            "---\nkind: contract\n---\nNever log a session ID.",
        );
        let all = repo.search(&["id"]);
        assert_eq!(all["view"]["matched"], 2);
        let binding = repo.search(&["id", "--authority", "binding"]);
        assert_eq!(binding["searched_docs"], 1);
        assert_eq!(binding["results"][0]["path"], "docs/rule.md");
    }

    #[test]
    fn path_search_requires_a_real_link_and_keeps_evidence_separate() {
        let repo = Repo::new("links");
        repo.write("src/lib.rs", "pub fn login() {}\n");
        repo.write("src/unrelated.rs", "pub fn other() {}\n");
        repo.write("docs/a.md", "Auth [[sym:login]]");
        repo.write("docs/b.md", "---\nkind: spec\n---\nAuth policy");
        repo.write("docs/c.md", "---\nkind: invariant\n---\nAuth rule");
        repo.write("docs/d.md", "Auth [[file:src/gone.rs]]");
        repo.write("docs/e.md", "Auth [[file:src/lib.rs]]");
        repo.write(
            ".ply/links.toml",
            "[[links]]\ndoc='docs/b.md'\ncode=['src/lib.rs']\n",
        );
        let all = repo.search(&["auth"]);
        assert_eq!(all["searched_docs"], 5);
        assert_eq!(all["unlinked_docs"], 2);
        let folder = repo.search(&["auth", "--for", "src"]);
        assert_eq!(folder["searched_docs"], 3);
        assert_eq!(folder["results"][0]["evidence"], "anchored");
        assert_eq!(folder["results"][1]["relevance"][0]["origin"], "mapping");
        assert_eq!(folder["results"][1]["evidence"], "prose");
        assert_eq!(folder["results"][2]["path"], "docs/e.md");
        let spec = repo.search(&[
            "auth",
            "--for",
            "src/lib.rs",
            "--kind",
            "spec",
            "--authority",
            "advisory",
        ]);
        assert_eq!(spec["searched_docs"], 1);
        assert_eq!(spec["results"][0]["path"], "docs/b.md");
        let unrelated = repo.search(&["auth", "--for", "src/unrelated.rs"]);
        assert_eq!(unrelated["searched_docs"], 0);
        for args in [
            ["--for", "../elsewhere"],
            ["--kind", "fake"],
            ["--authority", "unknown"],
            ["--limit", "0"],
        ] {
            assert!(!repo.run(&["auth", args[0], args[1]]).status.success());
        }
    }
}
