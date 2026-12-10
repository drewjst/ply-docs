//! Runs the `ply` binary with a `--root` that names no directory.

#[cfg(test)]
mod root {
    use std::process::Command;

    const PLY: &str = env!("CARGO_BIN_EXE_ply");

    /// CI runs `ply check --strict --root <path>`. A mistyped path read as an
    /// empty repository reported 0 errors and exited 0, so the gate passed
    /// without checking anything. Every command must fail and name the path.
    #[test]
    fn a_root_that_is_not_a_directory_fails_every_command() {
        let missing = std::env::temp_dir().join(format!("ply-no-such-root-{}", std::process::id()));
        let file = std::env::temp_dir().join(format!("ply-root-is-a-file-{}", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        for root in [&missing, &file] {
            for args in [
                &["check", "--strict"][..],
                &["ack"],
                &["diff", "HEAD"],
                &["graph"],
            ] {
                let out = Command::new(PLY)
                    .arg("--root")
                    .arg(root)
                    .args(args)
                    .env("PLY_NO_CACHE", "1")
                    .output()
                    .unwrap();
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(!out.status.success(), "{args:?} {root:?} succeeded");
                assert!(
                    stderr.contains("does not exist or is not a directory"),
                    "{args:?}: {stderr}"
                );
            }
        }
        assert!(!missing.exists(), "ack must not create the root");
        std::fs::remove_file(&file).unwrap();
    }
}
