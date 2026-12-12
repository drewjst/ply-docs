//! Runs `ply check` on a fixture repository and reads what a person sees.

#[cfg(test)]
mod check {
    use std::fs;
    use std::process::{Command, Output};

    const PLY: &str = env!("CARGO_BIN_EXE_ply");

    /// The last line is what people read and quote. If it counts records that
    /// the output shows as one finding, one warning reads as a wall of them.
    #[test]
    fn the_last_line_counts_the_findings_that_were_printed() {
        let root = std::env::temp_dir().join(format!("ply-check-totals-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        let code = "pub fn a() -> u8 { 1 }\npub fn b() -> u8 { 1 }\npub fn c() {}\n";
        fs::write(root.join("src/lib.rs"), code).unwrap();
        fs::write(
            root.join("docs/a.md"),
            "---\nid: inv/a\nkind: invariant\n---\n# A\n\n[[sym:a]] [[sym:b]] [[sym:c]]\n",
        )
        .unwrap();
        let ply = |args: &[&str]| -> Output {
            Command::new(PLY)
                .arg("--root")
                .arg(&root)
                .args(args)
                .env("PLY_NO_CACHE", "1")
                .output()
                .unwrap()
        };
        assert!(ply(&["ack"]).status.success());
        // A lock from before records named their rules, which come last in a
        // record with the hash of the text.
        let lock = root.join(".ply/anchors.lock");
        let named = fs::read_to_string(&lock).unwrap();
        let unnamed: String = named
            .lines()
            .map(|line| match line.split_once(",\"rules\":\"rust-1\"") {
                Some((record, _)) => format!("{record}}}\n"),
                None => format!("{line}\n"),
            })
            .collect();
        assert_ne!(named, unnamed);
        fs::write(&lock, unnamed).unwrap();
        // Two bodies change, and one anchor breaks.
        let edited = code.replace("{ 1 }", "{ 2 }").replace("fn c", "fn d");
        fs::write(root.join("src/lib.rs"), edited).unwrap();
        let out = ply(&["check"]);
        fs::remove_dir_all(&root).unwrap();

        let stderr = String::from_utf8(out.stderr).unwrap();
        let stdout = String::from_utf8(out.stdout).unwrap();
        let printed = |label: &str| stderr.lines().filter(|l| l.starts_with(label)).count();
        let (errors, warnings) = (printed("error["), printed("warning["));
        assert_eq!((errors, warnings), (1, 1), "{stderr}");
        assert!(
            stdout.contains(&format!("[{errors} errors, {warnings} warnings]")),
            "{stdout}"
        );
    }
}
