//! Runs `ply ack` as an author runs it, and reads what it prints.

// Helpers sit in a `cfg(test)` module so that the workspace lint that bans
// `unwrap` in shipped code treats them as test code.
#[cfg(test)]
mod ack {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    fn ply_ack(root: &Path, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_ply"))
            .arg("--root")
            .arg(root)
            .arg("ack")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// After an upgrade, `ply ack` rewrites the lock and accepts nothing. If it
    /// said only "nothing changed", the author would commit a diff of the whole
    /// lock without an explanation. If it listed the records, they would look
    /// like decisions that the author made.
    #[test]
    fn an_ack_that_only_moves_records_to_new_rules_says_so() {
        let root = std::env::temp_dir().join(format!("ply-ack-output-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        for dir in ["src", "docs"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let config = "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\"]\n";
        fs::write(root.join("ply.toml"), config).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn charge() {}\n").unwrap();
        fs::write(root.join("docs/a.md"), "# A\n\n[[sym:charge]] adds.\n").unwrap();
        ply_ack(&root, &[]);

        let path = root.join(".ply/anchors.lock");
        let current = fs::read_to_string(&path).unwrap();
        let older = current.replace("\"rules\":\"rust-1\"", "\"rules\":\"rust-0\"");
        assert_ne!(older, current);
        fs::write(&path, &older).unwrap();
        let line =
            "The source text behind 1 lock record is unchanged, although its hash rules changed.";
        let dry_run = ply_ack(&root, &["--dry-run"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), older);
        let first = ply_ack(&root, &[]);
        assert_eq!(fs::read_to_string(&path).unwrap(), current);
        let second = ply_ack(&root, &[]);
        fs::remove_dir_all(&root).unwrap();

        assert!(dry_run.contains("nothing would change"), "{dry_run}");
        assert!(dry_run.contains(line), "{dry_run}");
        assert!(first.contains("nothing changed since"), "{first}");
        assert!(first.contains(line), "{first}");
        for text in [dry_run, first] {
            assert!(!text.contains("accept"), "{text}");
        }
        assert!(!second.contains("hash rules"), "{second}");
    }
}
