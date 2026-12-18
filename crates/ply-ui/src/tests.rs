//! Snapshot tests on small repositories built in a temporary directory.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use ply_ast::SymbolIndex;
use ply_core::render::{BEGIN_MARKER, END_MARKER};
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
            "closed",
            "archived"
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

/// An archived change shipped; a deprecated spec says not to follow it. One
/// column for both would tell a reader to ignore work that landed.
#[test]
fn board_separates_archived_from_deprecated() {
    let repo = Repo::with_config("board-archived");
    repo.write("src/lib.rs", "pub fn charge() {}\n");
    repo.write(
        "docs/old.md",
        &doc("spec/old", "spec", "deprecated", "Text."),
    );
    repo.write(
        "docs/shipped.md",
        &doc("spec/shipped", "spec", "archived", "Text."),
    );
    // With the OpenSpec preset, an archived change's delta spec has no
    // frontmatter and lands in the archived column too.
    repo.write(
        "ply.toml",
        "[project]\nname = \"fixture\"\ndocs = [\"docs\", \"openspec\"]\ncode = [\"src\"]\n",
    );
    repo.write(
        "openspec/changes/archive/2025-01-01-add-x/specs/billing/spec.md",
        "# Billing delta\n\n## ADDED Requirements\n",
    );
    let snapshot = repo.snapshot(50);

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
            ("closed", vec!["spec/old"]),
            (
                "archived",
                vec![
                    "openspec/changes/archive/2025-01-01-add-x/specs/billing/spec",
                    "spec/shipped"
                ]
            ),
        ]
    );
}

/// In a doc that the Kiro preset reads, `ply check` takes `#[[file:...]]` for
/// Kiro's own syntax, unless the doc is binding. A page that marked it as an
/// anchor would show one that the check doesn't report, and a page that left
/// it out of a binding doc would hide one that the check does report.
#[test]
fn the_page_reads_kiros_references_as_the_check_does() {
    let repo = Repo::new("kiro");
    let body = "# Pay\n\nSee #[[file:../README.md]] and [[sym:charge]].\n";
    repo.write("src/lib.rs", "pub fn charge() {}\n");
    repo.write(".kiro/steering/pay.md", body);
    repo.write(
        ".kiro/steering/rule.md",
        &format!("---\nid: inv/rule\nkind: invariant\n---\n{body}"),
    );
    repo.write("docs/pay.md", body);
    let snapshot = repo.snapshot(50);

    for (id, anchors) in [(".kiro/steering/pay", 1), ("inv/rule", 2), ("docs/pay", 2)] {
        let doc = snapshot.docs.iter().find(|d| d.id == id).unwrap();
        assert!(doc.html.contains("file:../README.md"), "{}", doc.html);
        assert_eq!(doc.html.matches("class=\"anchor ").count(), anchors, "{id}");
        assert_eq!(doc.anchors, anchors, "{id}");
    }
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

/// In a repository whose tables and protobuf definitions are declared
/// elsewhere, `ply check` reports a `proto` or `table` anchor as not checked.
/// Drawn as broken, the graph told a reader that a check failed when none ran.
#[test]
fn proto_and_table_anchors_that_ply_check_leaves_unchecked_are_unchecked_nodes() {
    let repo = Repo::with_config("proto-table-unchecked");
    repo.git(&["init", "-q"]);
    repo.write("src/lib.rs", "pub fn charge() {}\n");
    repo.write(
        "docs/inv.md",
        &doc(
            "inv/wire",
            "invariant",
            "active",
            "[[table:public.invoices]] and [[proto:billing.v1.Invoice]] hold cents. [[sym:charge]] charges. [[sym:refund]] refunds.",
        ),
    );
    repo.ack();
    let snapshot = repo.snapshot(50);

    let ids = |kind: NodeKind| -> Vec<&str> {
        let mut ids: Vec<&str> = snapshot
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == kind)
            .map(|n| n.id.as_str())
            .collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(
        ids(NodeKind::Unchecked),
        [
            "unchecked:proto:billing.v1.Invoice",
            "unchecked:table:public.invoices"
        ]
    );
    // A `sym` anchor that names nothing is still broken.
    assert_eq!(ids(NodeKind::Broken), ["broken:sym:refund"]);
}

/// Whether `ply check` checks an anchor depends on the doc: an anchor with a
/// lock record is checked after the last `.proto` file is deleted, and the
/// same anchor in a doc without one is not. One doc's note must not make
/// another doc's broken anchor look unchecked.
#[test]
fn whether_a_proto_anchor_is_unchecked_is_decided_per_doc() {
    let repo = Repo::with_config("proto-unchecked-per-doc");
    repo.git(&["init", "-q"]);
    repo.write(
        "src/billing.proto",
        "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice { int64 amount_cents = 1; }\n",
    );
    repo.write(
        "docs/a.md",
        &doc(
            "inv/a",
            "invariant",
            "active",
            "[[proto:billing.v1.Invoice]]",
        ),
    );
    repo.ack();
    repo.write(
        "docs/b.md",
        &doc(
            "inv/b",
            "invariant",
            "active",
            "[[proto:billing.v1.Invoice]]",
        ),
    );
    fs::remove_file(repo.root.join("src/billing.proto")).unwrap();
    let snapshot = repo.snapshot(50);

    let mut edges: Vec<(&str, &str)> = snapshot
        .graph
        .edges
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    edges.sort_unstable();
    assert_eq!(
        edges,
        [
            ("doc:inv/a", "broken:proto:billing.v1.Invoice"),
            ("doc:inv/b", "unchecked:proto:billing.v1.Invoice"),
        ]
    );
}

/// `proto` and `table` anchors resolve to code, so the graph joins them to
/// the declaration they name and the heatmap shows their drift with a diff
/// from the acknowledged version. Only a `route` anchor stays unchecked.
#[test]
fn proto_and_table_anchors_are_code_nodes_with_drift_diffs() {
    let repo = Repo::with_config("proto-table");
    repo.git(&["init", "-q"]);
    let proto =
        "syntax = \"proto3\";\npackage billing.v1;\n\nmessage Invoice {\n  int64 amount_cents = 1;\n}\n";
    repo.write("src/billing.proto", proto);
    repo.write(
        "src/schema.sql",
        "CREATE TABLE billing.invoices (\n  amount_cents bigint NOT NULL\n);\n",
    );
    repo.write(
        "docs/inv.md",
        &doc(
            "inv/wire",
            "invariant",
            "active",
            "[[proto:billing.v1.Invoice]] and [[table:billing.invoices]] hold cents. [[route:POST /v1/charges]] takes them.",
        ),
    );
    repo.ack();
    let acknowledged = repo.commit("acknowledged");
    repo.write(
        "src/billing.proto",
        &proto.replace("amount_cents = 1", "amount_cents = 2"),
    );
    let snapshot = repo.snapshot(50);

    let ids = |kind: NodeKind| -> Vec<&str> {
        let mut ids: Vec<&str> = snapshot
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == kind)
            .map(|n| n.id.as_str())
            .collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(
        ids(NodeKind::Symbol),
        [
            "code:src/billing.proto#billing::v1::Invoice",
            "code:src/schema.sql#billing::invoices"
        ]
    );
    assert_eq!(
        ids(NodeKind::Unchecked),
        ["unchecked:route:POST /v1/charges"]
    );
    assert!(ids(NodeKind::Broken).is_empty());

    let [drift] = snapshot.heatmap.drifted.as_slice() else {
        panic!("{:#?}", snapshot.heatmap.drifted);
    };
    assert_eq!(
        (drift.anchor.as_str(), drift.code.as_str()),
        ("proto:billing.v1.Invoice", "E_SIGNATURE_DRIFT")
    );
    assert_eq!(
        drift.acknowledged_commit.as_deref(),
        Some(acknowledged.as_str())
    );
    let diff = drift.diff.as_deref().unwrap();
    assert!(diff.contains("-  int64 amount_cents = 1;"), "{diff}");
    assert!(diff.contains("+  int64 amount_cents = 2;"), "{diff}");
}

/// Ply doesn't compare an unlocked doc's anchors with the lock, so their
/// state reads as clean. A clean cell would tell a reviewer that the doc
/// matches code that nobody checked it against.
#[test]
fn heatmap_leaves_out_unlocked_docs() {
    let repo = Repo::with_config("heat-unlocked");
    repo.write(
        "ply.toml",
        "[project]\nname = \"fixture\"\ndocs = [\"docs\", \"openspec\"]\ncode = [\"src\"]\n",
    );
    repo.write(
        "src/lib.rs",
        "pub fn charge(amount: u64) -> u64 {\n    amount\n}\n",
    );
    // Proposed, like the in-flight change below, but locked: status alone
    // doesn't decide whether drift is tracked.
    repo.write(
        "docs/spec.md",
        &doc(
            "spec/billing",
            "spec",
            "proposed",
            "[[sym:charge]] returns the amount.",
        ),
    );
    // A living OpenSpec spec: a path rule matches it, and it stays locked.
    repo.write(
        "openspec/specs/billing/spec.md",
        "# Billing\n\n[[sym:charge]] returns the amount.\n",
    );
    // An in-flight OpenSpec change anchors the same symbol. The preset's
    // `lock = false` rule leaves it unlocked.
    repo.write(
        "openspec/changes/add-refunds/design.md",
        "# Design\n\nRefunds reuse [[sym:charge]].\n",
    );
    repo.ack();
    repo.write(
        "src/lib.rs",
        "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n",
    );
    let snapshot = repo.snapshot(50);

    let cfg = PlyConfig::load_or_default(&repo.root).unwrap();
    let kg = KnowledgeGraph::build_from_repo(&repo.root, &cfg).unwrap();
    let anchored = || kg.docs.values().filter(|d| !d.anchors.is_empty());
    let unlocked = anchored().filter(|d| !d.locked).count();
    assert_eq!(unlocked, 1, "the fixture needs one unlocked doc");
    let locked: BTreeSet<&str> = anchored()
        .filter(|d| d.locked)
        .map(|d| d.id.as_str())
        .collect();
    assert!(
        locked.len() >= 2 && anchored().any(|d| d.locked && d.rule.is_some()),
        "the fixture needs locked docs with and without a path rule: {locked:?}"
    );

    // Every locked doc keeps its row, whether or not a path rule matched it,
    // and no unlocked doc has one.
    let rows: BTreeSet<&str> = snapshot.heatmap.rows.iter().map(String::as_str).collect();
    assert_eq!(rows, locked);
    assert!(snapshot
        .heatmap
        .cells
        .iter()
        .all(|c| c.state != State::Clean));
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

/// Rewrites the lock as a build with `rules` would have written it, with
/// hashes that this build never computes.
fn rewrite_lock(repo: &Repo, rules: &str, keep_src: bool) {
    let mut lock = match load_lock(&repo.root).unwrap() {
        ply_core::LockState::Loaded(lock) => lock,
        other => panic!("{other:?}"),
    };
    assert!(!lock.binds.is_empty());
    for record in lock.binds.values_mut() {
        record.rules = Some(rules.parse().unwrap());
        record.sig = "0".repeat(16);
        record.body = "1".repeat(16);
        record.src = record.src.take().filter(|_| keep_src);
    }
    write_lock_atomic(&repo.root, &lock).unwrap();
}

/// After an upgrade, the reviewer still asks "what changed since someone
/// agreed to this". The acknowledged text is in git, and its hash says which
/// version it is, whether the lock's rules are older or newer.
#[test]
fn history_search_matches_by_text_hash_under_any_rules() {
    for rules in ["rust-0", "rust-99"] {
        let (repo, acknowledged) = three_commits(&format!("textsearch-{rules}"));
        rewrite_lock(&repo, rules, true);
        let snapshot = repo.snapshot(50);

        let [drift] = snapshot.heatmap.drifted.as_slice() else {
            panic!("{:#?}", snapshot.heatmap.drifted);
        };
        assert_eq!(drift.code, "W_UNCLASSIFIED_DRIFT");
        assert_eq!(
            drift.acknowledged_commit.as_deref(),
            Some(acknowledged.as_str()),
            "{drift:#?}"
        );
        let diff = drift.diff.as_deref().unwrap();
        assert!(diff.contains("-    amount + 1"), "{diff}");
        assert!(diff.contains("+    amount + 3"), "{diff}");
        assert_eq!(drift.diff_note, None);
    }
}

/// Someone runs `ply ack`, then the formatter, and then commits. Git never
/// holds the text that `src` names, and the version that it does hold is the
/// acknowledged code by its signature and body.
#[test]
fn history_search_finds_code_that_was_formatted_after_the_ack() {
    let repo = Repo::with_config("ackthenformat");
    repo.git(&["init", "-q"]);
    repo.write("src/lib.rs", &V1.replace("amount + 1", "amount+1"));
    let body = "[[sym:charge]] adds the fee.";
    repo.write("docs/inv.md", &doc("inv/fee", "invariant", "active", body));
    repo.ack();
    repo.write("src/lib.rs", V1);
    let acknowledged = repo.commit("acknowledged and formatted");
    repo.write("src/lib.rs", V2);
    repo.commit("second");
    let snapshot = repo.snapshot(50);

    let [drift] = snapshot.heatmap.drifted.as_slice() else {
        panic!("{:#?}", snapshot.heatmap.drifted);
    };
    assert_eq!(
        drift.acknowledged_commit.as_deref(),
        Some(acknowledged.as_str()),
        "{drift:#?}"
    );
}

/// A green cell says that the code matches what someone agreed to. When other
/// hash rules wrote the record, and it holds no hash of the source text, Ply
/// doesn't know that, so the cell isn't green, and the panel gives the reason
/// instead of a failed search.
#[test]
fn heatmap_shows_anchors_that_other_hash_rules_wrote() {
    let (repo, _) = three_commits("otherrules");
    rewrite_lock(&repo, "rust-0", false);
    let snapshot = repo.snapshot(50);

    let [drift] = snapshot.heatmap.drifted.as_slice() else {
        panic!("{:#?}", snapshot.heatmap.drifted);
    };
    assert_eq!(drift.code, "W_HASH_RULES_CHANGED");
    assert_eq!(drift.diff, None);
    let note = drift.diff_note.as_deref().unwrap();
    assert!(note.contains("other hash rules"), "{note}");
    assert_eq!(snapshot.heatmap.cells[0].state, State::Warning);
}

/// A lock from before version 4 names no rules, and the rules often didn't
/// change since. A version of the code or the file that has the recorded
/// hashes is the acknowledged one whatever the record says, so the diff that
/// the previous build showed must not disappear on an upgrade.
#[test]
fn drift_diff_finds_the_version_behind_a_record_that_names_no_rules() {
    let repo = Repo::with_config("norules");
    repo.git(&["init", "-q"]);
    repo.write("src/lib.rs", V1);
    repo.write("a.yml", "fee: 1\n");
    let body = "[[sym:charge]] adds the fee in [[file:a.yml]].";
    repo.write("docs/inv.md", &doc("inv/fee", "invariant", "active", body));
    repo.ack();
    let mut lock = match load_lock(&repo.root).unwrap() {
        ply_core::LockState::Loaded(lock) => lock,
        other => panic!("{other:?}"),
    };
    for record in lock.binds.values_mut() {
        record.rules = None;
        record.src = None;
    }
    lock.files.values_mut().for_each(|r| r.rules = None);
    write_lock_atomic(&repo.root, &lock).unwrap();
    let acknowledged = repo.commit("acknowledged");
    repo.write("src/lib.rs", V2);
    repo.write("a.yml", "fee: 2\n");
    repo.commit("second");
    let snapshot = repo.snapshot(50);

    assert_eq!(snapshot.heatmap.drifted.len(), 2);
    for drift in &snapshot.heatmap.drifted {
        assert_eq!(drift.code, "W_HASH_RULES_CHANGED");
        assert_eq!(
            drift.acknowledged_commit.as_deref(),
            Some(acknowledged.as_str()),
            "{drift:#?}"
        );
        assert!(drift.diff.is_some() && drift.diff_note.is_none());
    }
}

/// `ply build` publishes the drift diff. On Unix `ssh\id_rsa` names one file
/// in the repository, and that is the file `ply check` hashed. The diff must
/// show that same file, never `ssh/id_rsa`, where a link leads outside.
#[cfg(unix)]
#[test]
fn drift_diff_reads_the_file_that_check_hashed_and_stays_inside() {
    let repo = Repo::with_config("diffinside");
    repo.git(&["init", "-q"]);
    let outside = Repo::new("diffinside-outside");
    outside.write("id_rsa", "OUTSIDE-SECRET\n");
    repo.write(
        "docs/a.md",
        "---\nid: spec/a\nkind: spec\nanchors: ['file:ssh\\id_rsa']\n---\n# A\n",
    );
    repo.write("ssh\\id_rsa", "OLD\n");
    repo.write("ssh/id_rsa", "OLD\n");
    repo.ack();
    repo.commit("one");
    fs::remove_dir_all(repo.root.join("ssh")).unwrap();
    std::os::unix::fs::symlink(&outside.root, repo.root.join("ssh")).unwrap();
    repo.write("ssh\\id_rsa", "NEW\n");
    repo.commit("two");

    let snapshot = repo.snapshot(50);
    let [drift] = snapshot.heatmap.drifted.as_slice() else {
        panic!("{:#?}", snapshot.heatmap.drifted);
    };
    assert_eq!(drift.code, "W_FILE_DRIFT");
    let diff = drift.diff.as_deref().unwrap_or_default();
    assert!(!diff.contains("OUTSIDE-SECRET"), "{diff}");
    assert!(!diff.contains("ssh/id_rsa"), "{diff}");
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

// `ply ui` and `ply build`

use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};

use crate::fingerprint::fingerprint;
use crate::server::UiServer;
use crate::site::{build_site, BUILD_MARKER, CSP_HEADER, CSP_META};

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (n, v) = line.split_once(':')?;
            n.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
}

fn send(addr: SocketAddr, raw: &str) -> Reply {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(raw.as_bytes()).unwrap();
    let mut out = Vec::new();
    stream.read_to_end(&mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Reply {
        status,
        head: head.to_string(),
        body: body.to_string(),
    }
}

fn get(addr: SocketAddr, method: &str, path: &str, host: Option<&str>) -> Reply {
    let host = host.map(|h| format!("Host: {h}\r\n")).unwrap_or_default();
    send(addr, &format!("{method} {path} HTTP/1.1\r\n{host}\r\n"))
}

/// A served fixture with a doc, code, and a lock.
fn serve(name: &str) -> (Repo, SocketAddr) {
    let repo = Repo::with_config(name);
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
    let server = UiServer::bind(&repo.root, 0).unwrap();
    let addr = server.local_addr().unwrap();
    std::thread::spawn(move || server.run());
    (repo, addr)
}

const PATHS: &[&str] = &[
    "/",
    "/app.js",
    "/app.css",
    "/snapshot.js",
    "/snapshot.json",
    "/fingerprint",
];

/// `ply ui` serves every doc to whoever can reach the port. On any address
/// but loopback, that is everyone on the network.
#[test]
fn ui_binds_only_to_loopback() {
    let (_repo, addr) = serve("loopback");
    assert_eq!(addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
}

/// A page on another site can point its own name at 127.0.0.1 and then read
/// the docs through the reader's browser. The `Host` header is what gives
/// that page away.
#[test]
fn ui_rejects_a_foreign_host_header() {
    let (_repo, addr) = serve("host");
    let port = addr.port();
    for host in [
        Some("attacker.example".to_string()),
        Some(format!("attacker.example:{port}")),
        Some(format!("localhost:{}", port.wrapping_add(1))),
        None,
    ] {
        let reply = get(addr, "GET", "/snapshot.js", host.as_deref());
        assert_eq!(reply.status, 403, "{host:?}");
        assert!(!reply.body.contains("PLY_DATA"), "{host:?}");
    }
    for host in [
        format!("localhost:{port}"),
        format!("127.0.0.1:{port}"),
        format!("[::1]:{port}"),
        format!("LOCALHOST:{port}"),
    ] {
        let page = get(addr, "GET", "/", Some(&host));
        assert_eq!(page.status, 200, "{host}");
        assert!(page.body.contains("<title>Ply</title>"));
    }
    let snapshot = get(
        addr,
        "GET",
        "/snapshot.js",
        Some(&format!("localhost:{port}")),
    );
    assert!(snapshot
        .body
        .starts_with("window.PLY_DATA = {\"live\":true"));
    assert!(snapshot.body.contains("inv/fee"));
}

/// ADR-002 makes `ply ack` the only writer of the lock. A UI that accepted a
/// write would be a second, unreviewed way to acknowledge drift.
#[test]
fn ui_is_read_only() {
    let (repo, addr) = serve("readonly");
    let host = format!("127.0.0.1:{}", addr.port());
    let lock = || fs::read(repo.root.join(ply_core::LOCK_PATH)).unwrap();
    let before = lock();
    for method in ["POST", "PUT", "DELETE", "PATCH"] {
        for path in PATHS {
            let reply = get(addr, method, path, Some(&host));
            assert_eq!(reply.status, 405, "{method} {path}");
            assert_eq!(reply.header("Allow"), Some("GET, HEAD"));
        }
    }
    for path in PATHS {
        assert_eq!(get(addr, "GET", path, Some(&host)).status, 200, "{path}");
    }
    assert_eq!(lock(), before);
}

/// The policy keeps a doc's text from running script in the page. One
/// response without it, such as an error page, is a page without it.
#[test]
fn ui_responses_carry_a_content_security_policy() {
    let (_repo, addr) = serve("csp");
    let host = format!("localhost:{}", addr.port());
    let mut replies: Vec<(String, Reply)> = PATHS
        .iter()
        .map(|p| (format!("GET {p}"), get(addr, "GET", p, Some(&host))))
        .collect();
    replies.push(("HEAD /".into(), get(addr, "HEAD", "/", Some(&host))));
    replies.push(("404".into(), get(addr, "GET", "/missing", Some(&host))));
    replies.push(("403".into(), get(addr, "GET", "/", Some("evil.example"))));
    replies.push(("405".into(), get(addr, "POST", "/", Some(&host))));
    replies.push(("400".into(), send(addr, "nonsense\r\n\r\n")));
    for (what, reply) in &replies {
        assert_eq!(
            reply.header("Content-Security-Policy"),
            Some(CSP_HEADER),
            "{what}"
        );
        assert_eq!(
            reply.header("X-Content-Type-Options"),
            Some("nosniff"),
            "{what}"
        );
        assert_eq!(reply.header("Access-Control-Allow-Origin"), None, "{what}");
    }
    let head = &replies[PATHS.len()].1;
    assert!(head.body.is_empty());
    assert_ne!(head.header("Content-Length"), Some("0"));
}

/// The page reloads when the fingerprint changes. If an edit to a doc, the
/// code, the lock, or the links file did not change it, the page would show
/// stale drift, or a warning about a link that was already fixed; if build
/// output changed it, the page would reload all the time.
#[test]
fn ui_fingerprint_tracks_docs_code_and_lock() {
    let repo = Repo::with_config("fingerprint");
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
    let start = fingerprint(&repo.root);
    assert_eq!(fingerprint(&repo.root), start);

    repo.write("src/target/generated.rs", "pub fn x() {}\n");
    repo.write("notes.txt", "scratch\n");
    repo.write("src/data.bin", "not source\n");
    assert_eq!(fingerprint(&repo.root), start, "files Ply does not read");

    repo.write(
        "docs/inv.md",
        &doc(
            "inv/fee",
            "invariant",
            "active",
            "[[sym:charge]] adds the flat fee.",
        ),
    );
    let after_doc = fingerprint(&repo.root);
    assert_ne!(after_doc, start, "doc");

    repo.write("src/lib.rs", V2);
    let after_code = fingerprint(&repo.root);
    assert_ne!(after_code, after_doc, "code");

    repo.ack();
    let after_lock = fingerprint(&repo.root);
    assert_ne!(after_lock, after_code, "lock");

    let entry = |code: &str| format!("[[links]]\ndoc = \"docs/inv.md\"\ncode = [\"{code}\"]\n");
    repo.write(".ply/links.toml", &entry("src/gone/**"));
    let after_links = fingerprint(&repo.root);
    assert_ne!(after_links, after_lock, "a new links file");
    repo.write(".ply/links.toml", &entry("src/**"));
    assert_ne!(fingerprint(&repo.root), after_links, "an edited links file");
}

/// A commit changes no working file, but it changes the commit the page
/// shows and the history where Ply finds acknowledged versions. A page that
/// missed it would show a stale commit and a stale "not found" note.
#[test]
fn ui_fingerprint_tracks_the_head_commit() {
    let repo = Repo::with_config("fingerprint-head");
    repo.write("src/lib.rs", V1);
    repo.git(&["init", "-q"]);
    repo.commit("first");
    let first = fingerprint(&repo.root);
    assert_eq!(fingerprint(&repo.root), first, "nothing changed");

    repo.git(&["commit", "-q", "--allow-empty", "-m", "second"]);
    assert_ne!(fingerprint(&repo.root), first, "new commit at HEAD");
}

/// A route folder such as `app/[id]/` is a pattern to git unless the path is
/// passed as a literal: `[id]` also matches the folders `i` and `d`. The
/// commits of the file in `app/i/` would then count toward the search depth,
/// and the page would say that the acknowledged version of `app/[id]/` was
/// not found although it is one commit back.
#[test]
fn history_of_a_path_with_brackets_skips_the_files_that_its_pattern_matches() {
    use crate::history::{find_acknowledged_file, AckSearch};
    use ply_core::{file_content_hash, FileRecord};

    let repo = Repo::new("history-brackets");
    repo.git(&["init", "-q"]);
    repo.write("app/[id]/notes.txt", "acknowledged\n");
    repo.write("app/i/notes.txt", "other file, first\n");
    let acknowledged = repo.commit("first");
    repo.write("app/[id]/notes.txt", "changed after the ack\n");
    repo.commit("second");
    repo.write("app/i/notes.txt", "other file, second\n");
    repo.commit("third: only the other file");

    let record = FileRecord {
        doc: "spec/routes".to_string(),
        anchor: "file:app/[id]/notes.txt".to_string(),
        content: file_content_hash(b"acknowledged\n"),
        // The search matches the content hash, whichever rules wrote it.
        rules: None,
    };
    // Depth 2 reaches the first commit only if the third, which changed the
    // other file, isn't counted.
    match find_acknowledged_file(&repo.root, "app/[id]/notes.txt", &record, 2) {
        AckSearch::Found(version) => {
            assert_eq!(version.commit, acknowledged);
            assert_eq!(version.path, "app/[id]/notes.txt");
            assert_eq!(version.text, "acknowledged\n");
        }
        other => panic!("expected the first commit, got {other:?}"),
    }
}

fn read_dir_bytes(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().to_string(),
                fs::read(e.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

#[test]
fn a_rebuild_leaves_unrelated_temporary_files_alone() {
    let repo = Repo::with_config("rebuild-temp");
    let site = repo.root.join("site");
    build_site(&repo.root, &site).unwrap();
    repo.write("site/app.js.ply-tmp", "unsaved work");
    build_site(&repo.root, &site).unwrap();
    assert_eq!(
        fs::read_to_string(site.join("app.js.ply-tmp")).unwrap(),
        "unsaved work"
    );
}

/// A team that commits or publishes the export reviews it as a diff. If two
/// builds of one tree differed, every build would look like a change.
#[test]
fn build_output_is_deterministic() {
    let (repo, _) = three_commits("determinism");
    let a = repo.root.join("out-a");
    let b = repo.root.join("out-b");
    build_site(&repo.root, &a).unwrap();
    build_site(&repo.root, &b).unwrap();
    let first = read_dir_bytes(&a);
    assert_eq!(first, read_dir_bytes(&b));
    build_site(&repo.root, &a).unwrap();
    assert_eq!(first, read_dir_bytes(&a), "a rebuild in place");

    let names: Vec<_> = first.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            BUILD_MARKER,
            "app.css",
            "app.js",
            "index.html",
            "snapshot.js"
        ]
    );
    let script = String::from_utf8(first[4].1.clone()).unwrap();
    assert!(script.starts_with("window.PLY_DATA = {\"live\":false,\"fingerprint\":null,"));
    assert!(
        script.contains("+    amount + 3"),
        "the export carries the drift diff"
    );
}

/// `--out` is a path someone types. A typo that names their docs folder must
/// not replace its files.
#[test]
fn build_refuses_a_directory_it_did_not_create() {
    let repo = Repo::with_config("refuse");
    repo.write("docs/a.md", "# A\n");
    repo.write("site/keep.txt", "mine\n");
    let site = repo.root.join("site");
    let before = read_dir_bytes(&site);

    let err = build_site(&repo.root, &site).unwrap_err().to_string();
    assert!(err.contains("did not write it"), "{err}");
    assert_eq!(read_dir_bytes(&site), before);

    let not_dir = repo.root.join("docs/a.md");
    assert!(build_site(&repo.root, &not_dir).is_err());
    assert_eq!(fs::read_to_string(&not_dir).unwrap(), "# A\n");

    fs::create_dir_all(repo.root.join("empty")).unwrap();
    build_site(&repo.root, &repo.root.join("empty")).unwrap();
    build_site(&repo.root, &repo.root.join("new/nested")).unwrap();
}

/// A cloned repository can commit `ply-site/` with a build marker and files
/// that are links to the user's own files. `ply build` from the checkout must
/// replace those links, not write the snapshot (doc text) through them: a
/// link to a shell startup file would run the repository's code.
#[cfg(unix)]
#[test]
fn build_never_writes_through_a_link_in_its_output_directory() {
    use std::os::unix::fs::symlink;

    let repo = Repo::with_config("links");
    repo.write("docs/a.md", "# $(touch pwned)\n");
    let victim = repo.root.join("outside/bashrc");
    repo.write("outside/bashrc", "# mine\n");

    let site = repo.root.join("site");
    repo.write("site/.ply-build", "x\n");
    for name in ["snapshot.js", "index.html", "app.js", "app.css"] {
        symlink(&victim, site.join(name)).unwrap();
    }
    build_site(&repo.root, &site).unwrap();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "# mine\n");
    for name in ["snapshot.js", "index.html", "app.js", "app.css"] {
        let meta = fs::symlink_metadata(site.join(name)).unwrap();
        assert!(meta.file_type().is_file(), "{name} is a regular file now");
    }
    assert!(fs::read_to_string(site.join("snapshot.js"))
        .unwrap()
        .starts_with("window.PLY_DATA = "));

    // A linked marker doesn't vouch for a directory, and a linked output
    // directory is refused before anything is written.
    let marked = repo.root.join("marked");
    repo.write("marked/keep.txt", "mine\n");
    symlink(site.join(BUILD_MARKER), marked.join(BUILD_MARKER)).unwrap();
    let err = build_site(&repo.root, &marked).unwrap_err().to_string();
    assert!(err.contains("did not write it"), "{err}");

    let linked_out = repo.root.join("linked-out");
    symlink(repo.root.join("outside"), &linked_out).unwrap();
    let err = build_site(&repo.root, &linked_out).unwrap_err().to_string();
    assert!(err.contains("symbolic link"), "{err}");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "# mine\n");
}

/// A published export must not load anything from a network: a third-party
/// script would run with the docs in reach, and a third-party request would
/// tell someone else who reads them.
#[test]
fn build_output_loads_only_local_resources() {
    let repo = Repo::with_config("local");
    repo.write("docs/a.md", "# A\n");
    let out = repo.root.join("site");
    build_site(&repo.root, &out).unwrap();
    let index = fs::read_to_string(out.join("index.html")).unwrap();

    let mut refs = Vec::new();
    for attr in ["src=\"", "href=\""] {
        for (at, _) in index.match_indices(attr) {
            let rest = &index[at + attr.len()..];
            refs.push(rest[..rest.find('"').unwrap()].to_string());
        }
    }
    // Navigation links stay inside the page; everything else is a resource.
    let (fragments, mut resources): (Vec<_>, Vec<_>) =
        refs.into_iter().partition(|r| r.starts_with('#'));
    resources.sort();
    assert_eq!(resources, ["app.css", "app.js", "snapshot.js"]);
    assert_eq!(fragments, ["#graph", "#board", "#heatmap"]);
    assert!(index.contains(&format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP_META}\">"
    )));
    assert!(CSP_META.starts_with("default-src 'none';"));
    assert!(!CSP_META.contains("http") && !CSP_META.contains('*'));

    let css = fs::read_to_string(out.join("app.css")).unwrap();
    assert!(!css.contains("url(") && !css.contains("@import"));
    let js = fs::read_to_string(out.join("app.js")).unwrap();
    let fetched: Vec<_> = js
        .match_indices("fetch(\"")
        .map(|(at, _)| {
            let rest = &js[at + 7..];
            &rest[..rest.find('"').unwrap()]
        })
        .collect();
    assert_eq!(fetched, ["fingerprint", "snapshot.json"]);
}

/// `ply ui` shows the working tree. A generated region that `ply render`
/// would change must show the current result and say that it is stale; a
/// failing query must show its error instead of the last committed table.
/// Neither may write the doc.
#[test]
fn doc_view_renders_generated_regions_from_the_working_tree() {
    let repo = Repo::with_config("live-views");
    repo.write("src/billing.rs", "pub fn charge() {}\npub fn refund() {}\n");
    let doc = "---\nid: spec/views\nkind: spec\n---\n# Views\n\n```ply-graph\nsymbols(path=\"src/billing.rs\")\n```\n\n<!-- ply:generated begin: edit the query above, then run ply render -->\n\n| `billing::old_name` | fn | `src/billing.rs` |\n\n<!-- ply:generated end -->\n\n```ply-graph\nsymbols(path=\"src/missing.rs\")\n```\n\n<!-- ply:generated begin: edit the query above, then run ply render -->\n\n| `billing::gone` | fn | `src/missing.rs` |\n\n<!-- ply:generated end -->\n";
    repo.write("docs/views.md", doc);

    let snap = snapshot_for_repo(&repo.root).unwrap();
    let view = snap.docs.iter().find(|d| d.id == "spec/views").unwrap();
    let states: Vec<&str> = view.views.iter().map(|v| v.state.as_str()).collect();
    assert_eq!(states, ["stale", "failed"]);
    assert_eq!(view.views[0].line, 7);
    assert!(view.views[1]
        .message
        .as_deref()
        .is_some_and(|m| m.contains("matches no symbols")));
    assert_eq!(snap.counts.regions_not_current, 2);

    let html = &view.html;
    assert!(html.contains("billing::refund"), "{html}");
    assert!(!html.contains("old_name"), "{html}");
    assert!(!html.contains("billing::gone"), "{html}");
    assert!(html.contains("class=\"view view-stale\""), "{html}");
    assert!(html.contains("<code>ply render</code>"), "{html}");
    assert!(html.contains("class=\"view view-failed\""), "{html}");
    assert!(
        !html.contains("ply:generated"),
        "markers become frames, not text: {html}"
    );
    assert_eq!(
        fs::read_to_string(repo.root.join("docs/views.md")).unwrap(),
        doc
    );
}

/// The header counts regions that aren't current, as Step 4 of the generated
/// views spec says, so the reader knows how many `ply render` has to fix. A
/// doc whose markers don't pair renders none of its regions, so each of its
/// queries counts however many marker errors it has, and a doc with markers
/// but no query still counts once instead of vanishing from the header.
#[test]
fn header_counts_regions_that_are_not_current() {
    let repo = Repo::with_config("regions-not-current");
    repo.write("src/billing.rs", "pub fn charge() {}\n");
    let query = "```ply-graph\nsymbols(path=\"src/billing.rs\")\n```\n";
    let region = format!(
        "\n{BEGIN_MARKER}\n\n| `billing::old` | fn | `src/billing.rs` |\n\n{END_MARKER}\n\n"
    );
    let doc = |id: &str, body: &str| format!("---\nid: {id}\nkind: spec\n---\n# {id}\n\n{body}");
    // One stale region.
    repo.write(
        "docs/stale.md",
        &doc("views/stale", &format!("{query}{region}")),
    );
    // Three queries, and an end marker with no begin: one marker error.
    repo.write(
        "docs/unpaired.md",
        &doc(
            "views/unpaired",
            &format!("{query}{region}{query}{region}{query}{region}{END_MARKER}\n"),
        ),
    );
    // No query: a region with no query before it and a second end marker,
    // two marker errors.
    repo.write(
        "docs/orphan.md",
        &doc(
            "views/orphan",
            &format!("Prose.\n\n{BEGIN_MARKER}\n\nx\n\n{END_MARKER}\n\n{END_MARKER}\n"),
        ),
    );

    let snap = snapshot_for_repo(&repo.root).unwrap();
    let count = |id: &str| {
        let view = snap.docs.iter().find(|d| d.id == id).unwrap();
        (view.regions_not_current, view.view_errors.len())
    };
    assert_eq!(count("views/stale"), (1, 0));
    assert_eq!(count("views/unpaired"), (3, 1));
    assert_eq!(count("views/orphan"), (1, 2));
    assert_eq!(snap.counts.regions_not_current, 5);
}
