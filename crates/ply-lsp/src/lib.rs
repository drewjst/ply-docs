//! Editor support for Ply: the hover card that lists the docs bound to a code
//! symbol, and the `ply lsp` server in [`server`].

pub mod server;

use anyhow::{bail, Result};
use ply_ast::{Resolution, SymbolIndex, SymbolRecord};
use ply_core::lock::{anchor_key, resolve_anchor};
use ply_core::{Authority, DocKind, DocStatus, KnowledgeGraph, Report, Severity};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct SymbolHoverCard {
    /// Fully qualified name of the symbol.
    pub symbol: String,
    /// Repo-relative file that declares the symbol.
    pub file: String,
    /// 1-based line of the symbol's declaration.
    pub line: usize,
    pub bound_docs: Vec<BoundDocSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BoundDocSummary {
    pub id: String,
    pub title: String,
    pub kind: DocKind,
    pub status: DocStatus,
    pub authority: Authority,
    pub path: String,
    /// The anchor that binds the doc to the symbol, for example `sym:Billing::charge`.
    pub anchor: String,
    /// 1-based line of that anchor in the doc.
    pub anchor_line: usize,
    /// Unacknowledged drift on that anchor, as `ply check` reports it. `None`
    /// means the check reports nothing for the anchor.
    pub drift: Option<BindingDrift>,
}

/// The diagnostic that `ply check` reports for one anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BindingDrift {
    pub code: String,
    pub severity: Severity,
    pub message: String,
}

/// Lists the docs bound to `symbol`, most authoritative first.
///
/// A doc is bound to a symbol when one of its `[[sym:...]]` or `[[test:...]]`
/// anchors resolves to that symbol, the rule that
/// `KnowledgeGraph::compile_context` uses. Matching by resolution keeps a doc
/// about `other::charge` off the card for `billing::charge`. Superseded and
/// deprecated docs are left out. Each entry carries the diagnostic that
/// `report` holds for its anchor, so the card and `ply check` agree.
pub fn hover_card(
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
    report: &Report,
    symbol: &SymbolRecord,
) -> SymbolHoverCard {
    let mut bound_docs = Vec::new();
    let inactive = kg.effective_inactive_docs();
    for doc in kg.sorted_docs() {
        if inactive.contains(doc.id.as_str()) {
            continue;
        }
        let mut entry: Option<BoundDocSummary> = None;
        for anchor in &doc.anchors {
            if !anchor.kind.names_symbol() {
                continue;
            }
            let Resolution::Unique(resolved) = resolve_anchor(syms, anchor) else {
                continue;
            };
            if resolved.fqn != symbol.fqn || resolved.file != symbol.file {
                continue;
            }
            let key = anchor_key(anchor).unwrap_or_else(|| anchor.raw.clone());
            let drift = anchor_drift(report, &doc.id, &key);
            match &mut entry {
                None => {
                    entry = Some(BoundDocSummary {
                        id: doc.id.clone(),
                        title: doc.title.clone(),
                        kind: doc.kind,
                        status: doc.status,
                        authority: doc.authority,
                        path: doc.path.to_string_lossy().replace('\\', "/"),
                        anchor: key,
                        anchor_line: anchor.line,
                        drift,
                    });
                }
                // A doc that names the symbol twice is listed once, with the
                // more severe of the two drift states.
                Some(existing) => {
                    if severity_rank(drift.as_ref()) > severity_rank(existing.drift.as_ref()) {
                        existing.drift = drift;
                    }
                }
            }
        }
        bound_docs.extend(entry);
    }

    bound_docs.sort_by(|a, b| {
        b.kind
            .rank_weight()
            .cmp(&a.kind.rank_weight())
            .then_with(|| a.id.cmp(&b.id))
    });

    SymbolHoverCard {
        symbol: symbol.fqn.clone(),
        file: symbol.file.to_string_lossy().replace('\\', "/"),
        line: symbol.line,
        bound_docs,
    }
}

/// Resolves `name` the way an anchor resolves, and returns the card for the
/// one symbol that it names.
///
/// # Errors
///
/// Returns an error when `name` matches no symbol, or more than one. The
/// error for an ambiguous name lists every candidate.
pub fn hover_for_symbol(
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
    report: &Report,
    name: &str,
) -> Result<SymbolHoverCard> {
    match syms.resolve(name) {
        Resolution::Unique(symbol) => Ok(hover_card(kg, syms, report, symbol)),
        Resolution::Missing => bail!("no indexed symbol matches `{name}`"),
        Resolution::Ambiguous(candidates) => {
            let names: Vec<String> = candidates
                .iter()
                .map(|c| format!("`{}` ({}:{})", c.fqn, c.file.display(), c.line))
                .collect();
            bail!(
                "`{name}` matches {} symbols; add leading path segments to pick one of: {}",
                candidates.len(),
                names.join(", ")
            )
        }
    }
}

fn anchor_drift(report: &Report, doc_id: &str, anchor: &str) -> Option<BindingDrift> {
    report
        .diagnostics
        .iter()
        .filter(|d| d.doc.as_deref() == Some(doc_id) && d.anchor.as_deref() == Some(anchor))
        .max_by_key(|d| severity_rank_of(d.severity))
        .map(|d| BindingDrift {
            code: d.code.to_string(),
            severity: d.severity,
            message: d.message.clone(),
        })
}

fn severity_rank_of(severity: Severity) -> u8 {
    match severity {
        Severity::Note => 1,
        Severity::Warning => 2,
        Severity::Error => 3,
    }
}

fn severity_rank(drift: Option<&BindingDrift>) -> u8 {
    drift.map_or(0, |d| severity_rank_of(d.severity))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ply_core::{build_lock, parse_document_str, verify, LockState, PlyConfig};

    use super::*;

    const CODE: &str = "pub mod billing {\n    pub fn charge(amount: u64) -> u64 {\n        amount + 1\n    }\n}\npub mod other {\n    pub fn charge(amount: u64) -> u64 {\n        amount\n    }\n}\n";

    fn doc(id: &str, kind: &str, extra: &str, body: &str) -> String {
        format!("---\nid: {id}\nkind: {kind}\n{extra}---\n# {id}\n\n{body}\n")
    }

    fn graph(docs: &[(&str, String)]) -> KnowledgeGraph {
        let docs = docs
            .iter()
            .map(|(path, raw)| parse_document_str(Path::new(path), raw).unwrap())
            .collect();
        KnowledgeGraph::from_documents(docs).unwrap()
    }

    fn index(code: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("src/lib.rs", code)]).unwrap()
    }

    /// Verifies `code` against a lock acknowledged on `acked_code`.
    fn report(kg: &KnowledgeGraph, acked_code: &str, syms: &SymbolIndex) -> Report {
        let root = Path::new("/nonexistent");
        let lock = build_lock(root, kg, &index(acked_code));
        verify(
            root,
            kg,
            syms,
            &LockState::Loaded(lock),
            &PlyConfig::default(),
        )
    }

    fn card_ids(card: &SymbolHoverCard) -> Vec<&str> {
        card.bound_docs.iter().map(|d| d.id.as_str()).collect()
    }

    /// An editor knows the symbol, not how a doc spelled it. Matching by text
    /// put docs about `other::charge` on the card for `billing::charge`, and
    /// missed a doc that names the symbol with its file path.
    #[test]
    fn hover_card_lists_only_docs_whose_anchors_resolve_to_the_symbol() {
        let kg = graph(&[
            (
                "docs/a.md",
                doc("spec/a", "spec", "", "[[sym:billing::charge]]"),
            ),
            (
                "docs/b.md",
                doc("spec/b", "spec", "", "[[sym:other::charge]]"),
            ),
            (
                "docs/c.md",
                doc("spec/c", "spec", "", "[[sym:src/lib.rs::billing::charge]]"),
            ),
        ]);
        let syms = index(CODE);
        let report = report(&kg, CODE, &syms);
        let Resolution::Unique(billing) = syms.resolve("billing::charge") else {
            panic!("billing::charge must resolve");
        };
        let card = hover_card(&kg, &syms, &report, billing);
        assert_eq!(card_ids(&card), vec!["spec/a", "spec/c"]);
        assert_eq!(card.line, 2);
        assert_eq!(card.bound_docs[0].status, DocStatus::Active);
        assert_eq!(card.file, "src/lib.rs");
    }

    /// A `.proto` message is bound by `[[proto:...]]` anchors as well as
    /// `[[sym:...]]` ones, so its card lists both, each with the anchor as
    /// the doc wrote it.
    #[test]
    fn hover_card_lists_docs_bound_by_proto_anchors() {
        let kg = graph(&[
            (
                "docs/a.md",
                doc("spec/a", "spec", "", "[[proto:billing.v1.Invoice]]"),
            ),
            (
                "docs/b.md",
                doc("spec/b", "spec", "", "[[sym:billing::v1::Invoice]]"),
            ),
        ]);
        let syms = SymbolIndex::from_sources(&[(
            "proto/billing.proto",
            "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice { int64 amount_cents = 1; }\n",
        )])
        .unwrap();
        let report = verify(
            Path::new("/nonexistent"),
            &kg,
            &syms,
            &LockState::Missing,
            &PlyConfig::default(),
        );
        let Resolution::Unique(invoice) = syms.resolve_proto("billing.v1.Invoice") else {
            panic!("billing.v1.Invoice must resolve");
        };
        let card = hover_card(&kg, &syms, &report, invoice);
        let anchors: Vec<(&str, &str)> = card
            .bound_docs
            .iter()
            .map(|d| (d.id.as_str(), d.anchor.as_str()))
            .collect();
        assert_eq!(
            anchors,
            [
                ("spec/a", "proto:billing.v1.Invoice"),
                ("spec/b", "sym:billing::v1::Invoice")
            ]
        );
    }

    /// Rule 1 of `inv/agent-authority-boundaries` for people: a decision that
    /// was replaced must not look current on the card.
    #[test]
    fn hover_card_omits_inactive_docs() {
        let anchored = "[[sym:billing::charge]]";
        let kg = graph(&[
            (
                "docs/a.md",
                doc(
                    "inv/live",
                    "invariant",
                    "supersedes: [spec/one-way]\n",
                    anchored,
                ),
            ),
            (
                "docs/b.md",
                doc("inv/old", "invariant", "status: superseded\n", anchored),
            ),
            (
                "docs/c.md",
                doc("inv/dep", "invariant", "status: deprecated\n", anchored),
            ),
            (
                "docs/d.md",
                doc("adr/1", "adr", "superseded_by: inv/live\n", anchored),
            ),
            ("docs/e.md", doc("spec/one-way", "spec", "", anchored)),
        ]);
        let syms = index(CODE);
        let report = report(&kg, CODE, &syms);
        let card = hover_for_symbol(&kg, &syms, &report, "billing::charge").unwrap();
        assert_eq!(card_ids(&card), vec!["inv/live"]);
    }

    /// The card is where an editor shows that the code under the cursor no
    /// longer matches what a doc acknowledged. It must say what `ply check`
    /// says, at the same severity.
    #[test]
    fn hover_card_reports_the_drift_state_of_each_binding() {
        let kg = graph(&[
            (
                "docs/a.md",
                doc("inv/charge", "invariant", "", "[[sym:billing::charge]]"),
            ),
            (
                "docs/b.md",
                doc("spec/charge", "spec", "", "[[sym:billing::charge]]"),
            ),
            (
                "docs/c.md",
                doc("spec/other", "spec", "", "[[sym:other::charge]]"),
            ),
        ]);
        let changed = CODE.replace("amount + 1", "amount + 2");
        let syms = index(&changed);
        let report = report(&kg, CODE, &syms);

        let card = hover_for_symbol(&kg, &syms, &report, "billing::charge").unwrap();
        let drift = |id: &str| {
            card.bound_docs
                .iter()
                .find(|d| d.id == id)
                .unwrap()
                .drift
                .clone()
        };
        let binding = drift("inv/charge").expect("binding doc drifted");
        assert_eq!(binding.code, "W_BODY_DRIFT");
        assert_eq!(binding.severity, Severity::Warning);
        let advisory = drift("spec/charge").expect("advisory doc drifted");
        assert_eq!(advisory.code, "W_BODY_DRIFT");
        assert_eq!(advisory.severity, Severity::Note);

        let untouched = hover_for_symbol(&kg, &syms, &report, "other::charge").unwrap();
        assert_eq!(untouched.bound_docs.len(), 1);
        assert_eq!(untouched.bound_docs[0].drift, None);
    }
}
