//! Which docs a change takes out of force, for the pull request report.

use std::fmt;

use serde::Serialize;

use crate::graph::KnowledgeGraph;
use crate::model::DocStatus;

/// A doc that was in force at the base and that the branch still holds, but
/// that is no longer in force there: it leaves agent context and drift checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RetiredDoc {
    pub doc: String,
    /// Whether the doc was binding at the base, whatever the branch makes it.
    pub is_binding: bool,
    pub cause: RetiredBy,
}

/// What retires a doc on the branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum RetiredBy {
    /// The doc's own frontmatter sets an inactive `status`.
    Status { status: DocStatus },
    /// The doc's own frontmatter sets `superseded_by`.
    SupersededBy { doc: String },
    /// A path rule in `ply.toml` sets an inactive `status`.
    PathRule { path: String, status: DocStatus },
    /// Another doc names this one in its `supersedes` list.
    Supersedes { doc: String },
}

impl RetiredBy {
    /// A clause that names the edit. `code` formats each code span, whose text
    /// comes from the repository, so a Markdown renderer must escape it there.
    pub fn describe(&self, code: impl Fn(&str) -> String) -> String {
        let name = |status: &DocStatus| format!("{status:?}").to_lowercase();
        match self {
            Self::Status { status } => format!(
                "its frontmatter sets {}",
                code(&format!("status: {}", name(status)))
            ),
            Self::SupersededBy { doc } => format!(
                "its frontmatter sets {}",
                code(&format!("superseded_by: {doc}"))
            ),
            Self::PathRule { path, status } => format!(
                "the path rule {} in {} sets {}",
                code(path),
                code("ply.toml"),
                code(&format!("status = \"{}\"", name(status)))
            ),
            Self::Supersedes { doc } => {
                format!("{} lists it in {}", code(doc), code("supersedes"))
            }
        }
    }
}

impl fmt::Display for RetiredBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe(|text| format!("`{text}`")))
    }
}

/// The docs in force in `base` that `head` holds and that aren't in force
/// there, binding docs first and then by ID.
///
/// A doc that `head` doesn't hold was deleted, renamed, or moved out of the doc
/// roots. It isn't listed, because nothing in `head` retires it.
pub fn retired_docs(base: &KnowledgeGraph, head: &KnowledgeGraph) -> Vec<RetiredDoc> {
    let inactive_at_base = base.effective_inactive_docs();
    let inactive = head.effective_inactive_docs();
    let superseders = head.superseders();
    let mut retired: Vec<RetiredDoc> = base
        .sorted_docs()
        .into_iter()
        .filter(|doc| !inactive_at_base.contains(doc.id.as_str()))
        .filter(|doc| inactive.contains(doc.id.as_str()))
        .filter_map(|before| {
            let doc = head.docs.get(&before.id)?;
            let cause = if let Some(new) = &doc.superseded_by {
                RetiredBy::SupersededBy { doc: new.clone() }
            } else if doc.status.is_inactive() {
                match &doc.rule {
                    Some(path) if doc.status_from_rule => RetiredBy::PathRule {
                        path: path.clone(),
                        status: doc.status,
                    },
                    _ => RetiredBy::Status { status: doc.status },
                }
            } else {
                let new = superseders.get(doc.id.as_str())?;
                RetiredBy::Supersedes {
                    doc: (*new).to_string(),
                }
            };
            Some(RetiredDoc {
                doc: doc.id.clone(),
                is_binding: before.is_binding(),
                cause,
            })
        })
        .collect();
    // The sort is stable, so each group stays in ID order.
    retired.sort_by_key(|doc| !doc.is_binding);
    retired
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::parser::parse_document_str_with;
    use crate::sources::DocRules;
    use crate::PlyConfig;

    fn graph_under(rules: &DocRules, docs: &[(&str, &str)]) -> KnowledgeGraph {
        let docs = docs.iter().map(|(id, frontmatter)| {
            let raw = format!("---\nid: {id}\n{frontmatter}\n---\n# T\n");
            let path = format!("docs/{id}.md");
            parse_document_str_with(Path::new(&path), &raw, rules).unwrap()
        });
        KnowledgeGraph::from_documents(docs.collect()).unwrap()
    }

    fn graph(docs: &[(&str, &str)]) -> KnowledgeGraph {
        graph_under(&DocRules::none(), docs)
    }

    fn listed(base: &KnowledgeGraph, head: &KnowledgeGraph) -> Vec<(String, bool, String)> {
        retired_docs(base, head)
            .into_iter()
            .map(|r| (r.doc, r.is_binding, r.cause.to_string()))
            .collect()
    }

    /// A reviewer has to find the edit that retired the doc, and each of the
    /// four is in a different place.
    #[test]
    fn each_way_to_retire_a_doc_names_the_edit_that_did_it() {
        let cfg =
            PlyConfig::parse("[[sources.rules]]\npath = \"docs/old/**\"\nstatus = \"archived\"\n")
                .unwrap();
        let spec = "kind: spec";
        let base = graph(&[
            ("a", spec),
            ("b", spec),
            ("inv/c", "kind: invariant"),
            ("old/d", spec),
            ("e", spec),
        ]);
        let head = graph_under(
            &cfg.sources.doc_rules(Path::new("/nonexistent")),
            &[
                ("a", "kind: spec\nstatus: deprecated"),
                ("b", "kind: spec\nsuperseded_by: e"),
                ("inv/c", "kind: invariant"),
                ("old/d", spec),
                ("e", spec),
                // Two docs name it, and the report must not change from run to run.
                ("inv/newer", "kind: invariant\nsupersedes: [inv/c]"),
                ("inv/new", "kind: invariant\nsupersedes: [inv/c]"),
            ],
        );
        let row = |doc: &str, binding, why: &str| (doc.to_string(), binding, why.to_string());
        assert_eq!(
            listed(&base, &head),
            [
                row("inv/c", true, "`inv/new` lists it in `supersedes`"),
                row("a", false, "its frontmatter sets `status: deprecated`"),
                row("b", false, "its frontmatter sets `superseded_by: e`"),
                row(
                    "old/d",
                    false,
                    "the path rule `docs/old/**` in `ply.toml` sets `status = \"archived\"`"
                ),
            ]
        );
    }

    /// Only what the change did is worth a reviewer's time.
    #[test]
    fn docs_that_were_already_inactive_deleted_or_new_are_not_listed() {
        let base = graph(&[
            ("gone", "kind: spec"),
            ("old", "kind: spec\nstatus: archived"),
            ("v1", "kind: spec"),
            ("v2", "kind: spec\nsupersedes: [v1]"),
            ("back", "kind: spec\nstatus: archived"),
        ]);
        let head = graph(&[
            ("old", "kind: spec\nstatus: deprecated"),
            ("v1", "kind: spec\nstatus: superseded"),
            ("v2", "kind: spec\nsupersedes: [v1]"),
            ("back", "kind: spec"),
            ("born-old", "kind: spec\nstatus: archived"),
        ]);
        assert!(retired_docs(&base, &head).is_empty());
    }

    /// Accepting a draft puts its `supersedes` list in force without an edit
    /// to that list, or to the docs that it names.
    #[test]
    fn accepting_a_draft_lists_every_doc_down_its_chain() {
        let rest = [
            ("v2", "kind: spec\nstatus: superseded\nsupersedes: [v1]"),
            ("v1", "kind: spec"),
        ];
        let v3 = |status| format!("kind: spec\nstatus: {status}\nsupersedes: [v2]");
        let (draft, active) = (v3("draft"), v3("active"));
        let base = graph(&[&[("v3", draft.as_str())], &rest[..]].concat());
        let head = graph(&[&[("v3", active.as_str())], &rest[..]].concat());
        assert_eq!(
            listed(&base, &head),
            [(
                "v1".to_string(),
                false,
                "`v2` lists it in `supersedes`".to_string()
            )]
        );
    }

    /// Making a rule advisory in the same change must not hide that a binding
    /// rule left force.
    #[test]
    fn a_rule_that_is_also_downgraded_is_listed_as_binding() {
        let base = graph(&[("inv/a", "kind: invariant")]);
        let head = graph(&[(
            "inv/a",
            "kind: invariant\nauthority: advisory\nstatus: archived",
        )]);
        assert_eq!(
            retired_docs(&base, &head)
                .iter()
                .map(|r| r.is_binding)
                .collect::<Vec<_>>(),
            [true]
        );
    }
}
