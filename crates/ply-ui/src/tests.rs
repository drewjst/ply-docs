//! Snapshot tests on small repositories built in a temporary directory.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use ply_ast::SymbolIndex;
use ply_core::{build_lock, load_lock, verify, write_lock_atomic, KnowledgeGraph, PlyConfig};

use crate::snapshot::{build_snapshot, snapshot_for_repo, Inputs, NodeKind, Snapshot, State};

const CONFIG: &str = "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\"]\n";

struct Repo {
    root: PathBuf,
}

impl Repo {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("ply-ui-{name}-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        Repo { root }
    }

    fn with_config(name: &str) -> Self {
        let repo = Repo::new(name);
        repo.write("ply.toml", CONFIG);
        repo
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn ack(&self) {
        let cfg = PlyConfig::load_or_default(&self.root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&self.root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&self.root, &cfg.project.code).unwrap();
        write_lock_atomic(&self.root, &build_lock(&self.root, &kg, &syms)).unwrap();
    }

    /// Runs git with no user or system configuration, so that a signing key,
    /// a hook, or a default branch name on the test machine changes nothing.
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn snapshot(&self, search_depth: usize) -> Snapshot {
        let cfg = PlyConfig::load_or_default(&self.root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&self.root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&self.root, &cfg.project.code).unwrap();
        let lock = load_lock(&self.root).unwrap();
        let report = verify(&self.root, &kg, &syms, &lock, &cfg);
        build_snapshot(&Inputs {
            root: &self.root,
            cfg: &cfg,
            kg: &kg,
            syms: &syms,
            lock: &lock,
            report: &report,
            search_depth,
        })
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn doc(id: &str, kind: &str, status: &str, body: &str) -> String {
    format!("---\nid: {id}\nkind: {kind}\nstatus: {status}\n---\n\n# {id}\n\n{body}\n")
}

/// The graph exists to show which docs constrain the same code. If anchors
/// joined on their text, two docs that name one function differently would
/// look unrelated, and the overlap that matters most would be invisible.
#[test]
fn snapshot_joins_anchors_by_resolved_symbol() {
    let repo = Repo::with_config("join");
    repo.write(
        "src/lib.rs",
        "pub struct Billing;\n\nimpl Billing {\n    pub fn charge(&self) -> u64 {\n        1\n    }\n}\n",
    );
    repo.write(
        "docs/a.md",
        &doc("spec/a", "spec", "accepted", "[[sym:charge]] adds the fee."),
    );
    repo.write(
        "docs/b.md",
        &doc(
            "spec/b",
            "spec",
            "accepted",
            "[[sym:Billing::charge]] rounds up. [[sym:no_such_fn]] is gone.",
        ),
    );
    repo.ack();
    let snapshot = repo.snapshot(50);

    let symbols: Vec<_> = snapshot
        .graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Symbol)
        .collect();
    assert_eq!(symbols.len(), 1, "{:#?}", snapshot.graph.nodes);
    let into_symbol: Vec<_> = snapshot
        .graph
        .edges
        .iter()
        .filter(|e| e.to == symbols[0].id)
        .map(|e| e.from.as_str())
        .collect();
    assert_eq!(into_symbol, ["doc:spec/a", "doc:spec/b"]);

    let broken: Vec<_> = snapshot
        .graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Broken)
        .map(|n| n.label.as_str())
        .collect();
    assert_eq!(broken, ["no_such_fn"]);
}

/// The board answers "what is in flight". Columns out of lifecycle order, or
/// an invariant mixed in with the specs, would answer a different question.
#[test]
fn snapshot_board_orders_columns_by_lifecycle() {
    let repo = Repo::with_config("board");
    repo.write("src/lib.rs", "pub fn charge() {}\n");
    for (id, status) in [
        ("spec/done", "implemented"),
        ("spec/idea", "draft"),
        ("spec/old", "superseded"),
        ("spec/next", "accepted"),
    ] {
        repo.write(
            &format!("docs/{}.md", id.replace('/', "-")),
            &doc(id, "spec", status, "Text."),
        );
    }
    repo.write(
        "docs/inv.md",
        &doc("inv/rule", "invariant", "active", "[[sym:charge]] holds."),
    );
    let snapshot = repo.snapshot(50);

    let keys: Vec<_> = snapshot.board.columns.iter().map(|c| c.key).collect();
    assert_eq!(
        keys,
        [
            "draft",
            "proposed",
            "accepted",
            "approved",
            "active",
            "implemented",
            "verified",
            "closed"
        ]
    );
    let placed: Vec<(&str, Vec<&str>)> = snapshot
        .board
        .columns
        .iter()
        .filter(|c| !c.cards.is_empty())
        .map(|c| (c.key, c.cards.iter().map(|card| card.id.as_str()).collect()))
        .collect();
    assert_eq!(
        placed,
        [
            ("draft", vec!["spec/idea"]),
            ("accepted", vec!["spec/next"]),
            ("implemented", vec!["spec/done"]),
            ("closed", vec!["spec/old"]),
        ]
    );
}

/// A cell that averaged its anchors, or showed the first one, would paint a
/// broken contract the same color as a clean one.
#[test]
fn heatmap_cell_takes_the_most_severe_state() {
    let repo = Repo::with_config("heat");
    repo.write(
        "src/lib.rs",
        "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n\npub fn refund(amount: u64) -> u64 {\n    amount\n}\n",
    );
    repo.write(
        "docs/inv.md",
        &doc(
            "inv/billing",
            "invariant",
            "active",
            "[[sym:charge]] adds the fee. [[sym:refund]] returns it.",
        ),
    );
    repo.ack();
    repo.write(
        "src/lib.rs",
        "pub fn charge(amount: u64, fee: u64) -> u64 {\n    amount + fee\n}\n\npub fn refund(amount: u64) -> u64 {\n    amount\n}\n",
    );
    let snapshot = repo.snapshot(50);

    let heat = &snapshot.heatmap;
    assert_eq!(heat.rows, ["inv/billing"]);
    assert_eq!(heat.columns, ["src"]);
    assert_eq!(heat.cells.len(), 1);
    assert_eq!(heat.cells[0].anchors, 2);
    assert_eq!(heat.cells[0].state, State::Error);
    let drifted: Vec<_> = heat
        .drifted
        .iter()
        .map(|d| (d.anchor.as_str(), d.code.as_str()))
        .collect();
    assert_eq!(drifted, [("sym:charge", "E_SIGNATURE_DRIFT")]);
}

const V1: &str = "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n";
const V2: &str = "pub fn charge(amount: u64) -> u64 {\n    amount + 2\n}\n";
const V3: &str = "pub fn charge(amount: u64) -> u64 {\n    amount + 3\n}\n";

/// Commits the acknowledged version, then two unacknowledged changes.
fn three_commits(name: &str) -> (Repo, String) {
    let repo = Repo::with_config(name);
    repo.git(&["init", "-q"]);
    repo.write("src/lib.rs", V1);
    repo.write(
        "docs/inv.md",
        &doc(
            "inv/fee",
            "invariant",
            "active",
            "[[sym:charge]] adds the fee.",
        ),
    );
    repo.ack();
    let acknowledged = repo.commit("acknowledged");
    repo.write("src/lib.rs", V2);
    repo.commit("second");
    repo.write("src/lib.rs", V3);
    repo.commit("third");
    (repo, acknowledged)
}

/// The reviewer asks "what changed since someone agreed to this". A diff from
/// the previous commit would hide every change before it.
#[test]
fn drift_diff_starts_from_the_acknowledged_version() {
    let (repo, acknowledged) = three_commits("ackdiff");
    let snapshot = repo.snapshot(50);

    let [drift] = snapshot.heatmap.drifted.as_slice() else {
        panic!("{:#?}", snapshot.heatmap.drifted);
    };
    assert_eq!(drift.code, "W_BODY_DRIFT");
    assert_eq!(
        drift.acknowledged_commit.as_deref(),
        Some(acknowledged.as_str())
    );
    let diff = drift.diff.as_deref().unwrap();
    assert!(diff.contains("-    amount + 1"), "{diff}");
    assert!(diff.contains("+    amount + 3"), "{diff}");
    assert!(!diff.contains("amount + 2"), "{diff}");
    assert_eq!(drift.diff_note, None);
    assert!(drift.section_text.contains("adds the fee"));
}

/// A diff from the wrong base would look as authoritative as a right one, so
/// when Ply cannot find the base it shows no diff and says why.
#[test]
fn drift_diff_reports_a_missing_acknowledged_version() {
    let (repo, _) = three_commits("nodiff");
    let snapshot = repo.snapshot(2);

    let [drift] = snapshot.heatmap.drifted.as_slice() else {
        panic!("{:#?}", snapshot.heatmap.drifted);
    };
    assert_eq!(drift.diff, None);
    assert_eq!(drift.acknowledged_commit, None);
    let note = drift.diff_note.as_deref().unwrap();
    assert!(note.contains("not among the last 2 changes"), "{note}");
}

/// Zero ceremony: someone who runs `ply ui` in a folder of plain Markdown
/// sees their docs, without writing a config file or frontmatter first.
#[test]
fn snapshot_accepts_plain_markdown_without_config() {
    let repo = Repo::new("plain");
    repo.write("docs/notes.md", "# Notes\n\nJust text.\n");
    let snapshot = snapshot_for_repo(&repo.root).unwrap();

    let docs: Vec<_> = snapshot
        .docs
        .iter()
        .map(|d| (d.path.as_str(), d.kind.as_str(), d.title.as_str()))
        .collect();
    assert_eq!(docs, [("docs/notes.md", "doc", "Notes")]);
    assert_eq!(snapshot.commit, None);
    assert!(snapshot.docs[0].html.contains("<p>Just text.</p>"));
}

#[test]
fn search_reads_paths_relative_to_a_ply_root_below_the_git_root() {
    let repo = Repo::new("nested");
    repo.git(&["init", "-q"]);
    repo.write("svc/ply.toml", CONFIG);
    repo.write("svc/src/lib.rs", V1);
    repo.write(
        "svc/docs/inv.md",
        &doc(
            "inv/fee",
            "invariant",
            "active",
            "[[sym:charge]] adds the fee.",
        ),
    );
    let inner = Repo {
        root: repo.root.join("svc"),
    };
    inner.ack();
    repo.commit("acknowledged");
    inner.write("src/lib.rs", V2);
    let snapshot = inner.snapshot(50);

    let [drift] = snapshot.heatmap.drifted.as_slice() else {
        panic!("{:#?}", snapshot.heatmap.drifted);
    };
    let diff = drift.diff.as_deref().unwrap();
    assert!(
        diff.starts_with("--- a/src/lib.rs\n+++ b/src/lib.rs\n"),
        "{diff}"
    );
}
