//! Runs `ply render` and `ply render --check` on a fixture repository, as a
//! person or an agent's stop hook runs them.

// Helpers sit in a `cfg(test)` module so that the workspace lint that bans
// `unwrap` in shipped code treats them as test code.
#[cfg(test)]
mod render {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    const PLY: &str = env!("CARGO_BIN_EXE_ply");
    const DOC: &str = "docs/billing.md";
    const QUERY: &str = "# Billing\n\n```ply-graph\nsymbols(path=\"src\")\n```\n";

    fn fixture(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ply-render-{name}-{}", std::process::id()));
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
        fs::write(root.join("src/lib.rs"), "pub fn charge() {}\n").unwrap();
        fs::write(root.join(DOC), QUERY).unwrap();
        root
    }

    fn ply(root: &Path, args: &[&str]) -> Output {
        Command::new(PLY)
            .arg("--root")
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    }

    fn doc(root: &Path) -> String {
        fs::read_to_string(root.join(DOC)).unwrap()
    }

    #[test]
    fn render_leaves_an_existing_temporary_file_alone() {
        let root = fixture("collision");
        let other = root.join("docs/billing.md.ply-render.tmp");
        fs::write(&other, "unsaved work").unwrap();
        assert!(ply(&root, &["render"]).status.success());
        assert!(doc(&root).contains("`charge`"));
        assert_eq!(fs::read_to_string(other).unwrap(), "unsaved work");
        fs::remove_dir_all(root).unwrap();
    }

    /// A regenerated table must not make a private document readable by others.
    #[cfg(unix)]
    #[test]
    fn render_preserves_the_documents_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let root = fixture("private");
        let path = root.join(DOC);
        for mode in [0o600, 0o640, 0o755] {
            fs::write(&path, QUERY).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert!(ply(&root, &["render"]).status.success());
            assert!(doc(&root).contains("`charge`"));
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A committed region that no longer matches the code must fail the check,
    /// or an inventory drifts as silently as a hand-written one.
    #[test]
    fn render_check_rejects_a_stale_region() {
        let root = fixture("stale");
        assert!(ply(&root, &["render"]).status.success());
        assert!(ply(&root, &["render", "--check"]).status.success());

        // The code gains a function; the committed region still lists one.
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge() {}\npub fn refund() {}\n",
        )
        .unwrap();
        let before = doc(&root);
        let out = ply(&root, &["render", "--check"]);
        assert!(!out.status.success(), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("stale: docs/billing.md:3:"), "{stderr}");
        assert_eq!(doc(&root), before, "--check must write nothing");

        assert!(ply(&root, &["render"]).status.success());
        assert!(doc(&root).contains("`refund`"), "{}", doc(&root));
        assert!(ply(&root, &["render", "--check"]).status.success());
    }

    /// `ply render` owns the region: a hand edit is replaced, and a second run
    /// changes no byte, so a stop hook that runs it leaves a clean tree.
    #[test]
    fn render_restores_a_hand_edited_region() {
        let root = fixture("hand-edit");
        assert!(ply(&root, &["render"]).status.success());
        let rendered = doc(&root);
        assert!(rendered.contains("`charge`"), "{rendered}");

        fs::write(
            root.join(DOC),
            rendered.replace("`charge`", "`charge_card`"),
        )
        .unwrap();
        assert!(!ply(&root, &["render", "--check"]).status.success());
        assert!(ply(&root, &["render"]).status.success());
        assert_eq!(doc(&root), rendered);

        let again = ply(&root, &["render"]);
        assert!(String::from_utf8_lossy(&again.stdout).contains("0 rewritten"));
        assert_eq!(doc(&root), rendered);
    }

    /// One failing query anywhere means no doc is written, so a run never
    /// leaves the tree half rendered.
    #[test]
    fn render_writes_nothing_when_a_query_fails() {
        let root = fixture("fails");
        fs::write(
            root.join("docs/broken.md"),
            "```ply-graph\nsymbols(pth=src)\n```\n",
        )
        .unwrap();
        let out = ply(&root, &["render"]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr)
            .contains("docs/broken.md:1: view `symbols` has no argument `pth`"));
        assert_eq!(doc(&root), QUERY);
        assert!(!ply(&root, &["render", "--check"]).status.success());
    }

    /// `ply check` only notes another tool's frontmatter in a folder that a
    /// preset reads. If `ply render` refused the same file, its view could
    /// never be written, and the two commands would disagree about the doc.
    #[test]
    fn render_reads_each_doc_that_the_check_reads() {
        let root = fixture("foreign");
        fs::remove_file(root.join("ply.toml")).unwrap();
        let foreign = "---\nkind: Flow\n---\n";
        let steering = root.join(".kiro/steering/billing.md");
        fs::create_dir_all(steering.parent().unwrap()).unwrap();
        fs::write(&steering, format!("{foreign}{QUERY}")).unwrap();
        assert!(ply(&root, &["check"]).status.success());

        let out = ply(&root, &["render"]);
        assert!(out.status.success(), "{out:?}");
        let written = fs::read_to_string(&steering).unwrap();
        assert!(written.starts_with(foreign), "{written}");
        assert!(written.contains("`charge`"), "{written}");
        assert!(ply(&root, &["render", "--check"]).status.success());

        // Outside a preset's folder, the same file is still an error.
        fs::write(root.join(DOC), format!("{foreign}{QUERY}")).unwrap();
        assert!(!ply(&root, &["render"]).status.success());
        fs::remove_dir_all(&root).unwrap();
    }
}
