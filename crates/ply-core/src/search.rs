//! Offline section search shared by the CLI and MCP. A match is a reason
//! to read a passage. It never creates a link or upgrades evidence.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;

use anyhow::{bail, Result};
use ply_ast::SymbolIndex;
use serde::Serialize;

use crate::graph::is_excluded;
use crate::links::Files;
use crate::lock::resolved_evidence;
use crate::parser::DocOutline;
use crate::query::SCHEMA_VERSION;
use crate::{
    Authority, DocKind, DocStatus, Document, Evidence, KnowledgeGraph, PlyConfig, Relevance,
    RelevanceOrigin, View,
};

pub const DEFAULT_LIMIT: usize = 10;
pub const MAX_LIMIT: usize = 1000;

/// Text, filters, and page shared by both callers. File arguments pass
/// through the same repository boundary checks as `ply context` first.
#[derive(Debug)]
pub struct Search {
    pub query: String,
    pub kinds: Vec<DocKind>,
    pub authorities: Vec<Authority>,
    pub include_inactive: bool,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Serialize)]
pub struct SearchOutput {
    pub schema_version: u32,
    pub query: String,
    pub searched_docs: usize,
    pub unlinked_docs: usize,
    pub view: View,
    pub results: Vec<SearchHit>,
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub doc_id: String,
    pub path: String,
    pub heading: Option<String>,
    pub start_line: usize,
    pub end_line: usize,
    pub excerpt: String,
    pub kind: DocKind,
    pub status: DocStatus,
    pub current: bool,
    /// Includes retirement through another doc's `supersedes` declaration.
    pub inactive: bool,
    pub authority: Authority,
    pub evidence: Evidence,
    pub relevance: Vec<Relevance>,
    /// A doc's status and evidence cannot tell us whether the work shipped.
    pub progress: &'static str,
}

/// Visit the words of identifiers and prose in a single pass. Split before
/// the T in both sessionToken and HTTPToken, keeping UTF-8 byte offsets.
fn words(text: &str, mut visit: impl FnMut(usize, &str)) {
    let mut chars = text.char_indices().peekable();
    let mut start = 0;
    let mut previous = ' ';
    while let Some((i, c)) = chars.next() {
        let separator = !c.is_alphanumeric();
        let capital = c.is_uppercase()
            && (previous.is_lowercase()
                || previous.is_numeric()
                || chars.peek().is_some_and(|(_, next)| next.is_lowercase()));
        if separator || capital {
            if start < i {
                visit(start, &text[start..i]);
            }
            start = if separator { i + c.len_utf8() } else { i };
        }
        previous = c;
    }
    if start < text.len() {
        visit(start, &text[start..]);
    }
}

fn excerpt(line: &str, offset: usize) -> String {
    let start = line[..offset]
        .char_indices()
        .rev()
        .nth(59)
        .map_or(0, |(i, _)| i);
    let text = line[start..].trim();
    let end = text.char_indices().nth(180).map_or(text.len(), |(i, _)| i);
    format!(
        "{}{}{}",
        if start == 0 { "" } else { "…" },
        &text[..end],
        if end == text.len() { "" } else { "…" }
    )
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum Place {
    Selected,
    Current,
    Pending,
    Inactive,
}

// One copy per doc, even if every section matches. Only materialize the
// full result (including all matching anchors) for sections on this page.
struct Source<'a> {
    doc: &'a Document,
    place: Place,
    evidence: Evidence,
    relevance: Vec<Relevance>,
}

struct Ranked<'a> {
    source: Rc<Source<'a>>,
    section: Section,
}

impl Ranked<'_> {
    fn key(&self) -> impl Ord + '_ {
        (
            self.source.place,
            Reverse(self.section.matched),
            Reverse(self.section.in_heading),
            &self.source.doc.path,
            self.section.start,
        )
    }

    fn into_hit(self) -> SearchHit {
        let source = self.source;
        let doc = source.doc;
        let mut relevance = source.relevance.clone();
        relevance.push(Relevance {
            origin: RelevanceOrigin::Search,
            detail: self.section.terms,
        });
        SearchHit {
            doc_id: doc.id.clone(),
            path: doc.path.to_string_lossy().into_owned(),
            heading: self.section.heading,
            start_line: self.section.start,
            end_line: self.section.end,
            excerpt: self.section.excerpt,
            kind: doc.kind,
            status: doc.status,
            current: source.place == Place::Current,
            inactive: source.place == Place::Inactive,
            authority: doc.authority,
            evidence: source.evidence,
            relevance,
            progress: "unknown",
        }
    }
}

/// A heading owns the text up to the next heading at any level. A nested
/// requirement therefore matches once, without also returning every parent.
fn sections(doc: &Document, terms: &BTreeSet<String>, mut emit: impl FnMut(Section)) {
    let outline = DocOutline::of(&doc.body, doc.body_line_offset);
    let lines: Vec<_> = doc.body.lines().collect();
    let mut headings = outline.headings.into_iter().peekable();
    let mut start = outline.first_line;
    while start <= outline.last_line {
        let heading = headings.next_if(|h| h.line == start).map(|h| h.text);
        let end = headings.peek().map_or(outline.last_line, |h| h.line - 1);
        let mut found = BTreeSet::new();
        let mut in_heading = 0;
        let mut sample = None;
        let mut most = 0;
        let section = &lines[start - outline.first_line..=end - outline.first_line];
        for (i, line) in section.iter().enumerate() {
            let mut first = None;
            let mut line_terms = BTreeSet::new();
            words(line, |offset, word| {
                if let Some(term) = terms.get(&word.to_lowercase()) {
                    first.get_or_insert(offset);
                    line_terms.insert(term.as_str());
                }
            });
            found.extend(line_terms.iter().copied());
            if i == 0 && heading.is_some() {
                in_heading = found.len();
            } else if let Some(offset) = first.filter(|_| line_terms.len() > most) {
                most = line_terms.len();
                sample = Some(excerpt(line, offset));
                if most == terms.len() {
                    break;
                }
            }
        }
        if !found.is_empty() {
            // For a heading-only match, show the first line of its answer.
            let excerpt = sample.unwrap_or_else(|| {
                excerpt(
                    section
                        .iter()
                        .skip(1)
                        .find(|s| !s.trim().is_empty())
                        .unwrap_or(&section[0]),
                    0,
                )
            });
            emit(Section {
                heading,
                start,
                end,
                excerpt,
                matched: found.len(),
                terms: found.into_iter().collect::<Vec<_>>().join(" "),
                in_heading,
            });
        }
        start = end + 1;
    }
}

struct Section {
    heading: Option<String>,
    start: usize,
    end: usize,
    excerpt: String,
    matched: usize,
    terms: String,
    in_heading: usize,
}

impl Search {
    /// Search the repository after resolving any path and change arguments.
    /// A target may have both a lexical and a canonical spelling.
    ///
    /// # Errors
    ///
    /// Reject an empty query, invalid page, unknown change, or unreadable repository.
    pub fn run(
        &self,
        root: &Path,
        cfg: &PlyConfig,
        targets: &[String],
        change: Option<&[String]>,
    ) -> Result<SearchOutput> {
        if !(1..=MAX_LIMIT).contains(&self.limit) {
            bail!("limit must be from 1 to {MAX_LIMIT}");
        }
        let mut terms = BTreeSet::new();
        words(&self.query, |_, word| {
            terms.insert(word.to_lowercase());
        });
        if terms.is_empty() {
            bail!("search query must contain at least one letter or number");
        }

        let graph = KnowledgeGraph::build_from_repo(root, cfg)?;
        let selection = change
            .map(|paths| graph.select_change(paths, cfg))
            .transpose()?;
        let inactive = graph.effective_inactive_docs();
        // A prose-only repository needs no code index, even for --for.
        let syms = if graph
            .docs
            .values()
            .any(|d| d.anchors.iter().any(|a| a.kind.names_symbol()))
        {
            SymbolIndex::build_from_repo(root, &cfg.project.code)?
        } else {
            SymbolIndex::default()
        };
        let mut files = Files::default();
        let link_targets = graph.link_targets(root, targets);
        let target_of: Vec<_> = (0..targets.len()).collect();
        let mut searched_docs = 0;
        let mut unlinked_docs = 0;
        let mut ranked = Vec::new();
        for doc in graph.docs.values() {
            let retired = inactive.contains(doc.id.as_str());
            if (retired && !self.include_inactive)
                || is_excluded(doc, cfg)
                || (!self.kinds.is_empty() && !self.kinds.contains(&doc.kind))
                || (!self.authorities.is_empty() && !self.authorities.contains(&doc.authority))
            {
                continue;
            }
            let mut relevance = Vec::new();
            if !targets.is_empty() {
                let links =
                    graph.direct_links(root, doc, &syms, targets, &target_of, &link_targets);
                if links.linked_targets.is_empty() {
                    continue;
                }
                relevance = links.relevance;
            }
            searched_docs += 1;
            let evidence = resolved_evidence(root, doc, &syms);
            if targets.is_empty()
                && evidence == Evidence::Prose
                && !graph.links.link_to_code(root, doc, &mut files)
            {
                unlinked_docs += 1;
            }
            let current = !retired && doc.status.is_current();
            let place =
                if let Some(change) = selection.as_ref().filter(|s| s.docs.contains(&doc.id)) {
                    relevance.push(Relevance {
                        origin: RelevanceOrigin::SelectedChange,
                        detail: change.path.clone(),
                    });
                    Place::Selected
                } else if retired {
                    Place::Inactive
                } else if current {
                    Place::Current
                } else {
                    Place::Pending
                };
            let source = Rc::new(Source {
                doc,
                place,
                evidence,
                relevance,
            });
            sections(doc, &terms, |section| {
                ranked.push(Ranked {
                    source: Rc::clone(&source),
                    section,
                });
            });
        }
        ranked.sort_unstable_by(|a, b| a.key().cmp(&b.key()));
        let matched = ranked.len();
        let results: Vec<_> = ranked
            .into_iter()
            .skip(self.offset)
            .take(self.limit)
            .map(Ranked::into_hit)
            .collect();
        Ok(SearchOutput {
            schema_version: SCHEMA_VERSION,
            query: self.query.clone(),
            searched_docs,
            unlinked_docs,
            view: View {
                collapsed: None,
                include_evidence: None,
                min_severity: None,
                offset: self.offset,
                limit: self.limit,
                matched,
                returned: results.len(),
            },
            results,
        })
    }
}
