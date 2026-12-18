//! The Markdown that `ply context` prints, and its size. The fill in
//! `KnowledgeGraph::compile_context` counts this text against the budget, so
//! the text and its size have one definition here.

use std::fmt::Write as _;

use crate::graph::{
    CompiledContext, ContextSlice, Coverage, OmittedDoc, Relevance, RelevanceOrigin, SliceSection,
};

/// The cause in [`OmittedDoc::reason`] of a doc that didn't fit.
pub(crate) const OVER_BUDGET: &str = "over the token budget";
/// The cause in [`OmittedDoc::reason`] of a doc that didn't fit and that only
/// a link ties to the target, when the link names no section. No line of the
/// doc says which part is about the target, so Ply cuts none.
pub(crate) const NO_SECTION: &str = "no section is known for these files";
/// What follows [`NO_SECTION`] when the doc's outline didn't fit either.
pub(crate) const NO_OUTLINE: &str = ", and its outline doesn't fit";

/// How many items of one list in a header the bundle names: the anchors that
/// link a doc, the targets with no doc, and the sections that didn't fit.
/// `ply context --json` lists them all.
const SHOWN: usize = 3;
/// The targets that the coverage line names.
const SHOWN_TARGETS: usize = 5;
/// The line ranges that one entry names. A range is a few characters, and the
/// agent needs it to read the section.
const SHOWN_RANGES: usize = 10;

/// `items` joined by `sep`, cut after `shown` items with a count of the rest.
fn capped(items: &[String], shown: usize, sep: &str) -> String {
    let mut out = items[..items.len().min(shown)].join(sep);
    if items.len() > shown {
        let _ = write!(out, "{sep}and {} more", items.len() - shown);
    }
    out
}

/// Why a doc appears in context or search, short enough for a header: the first anchors
/// that link it and a count of the rest. A long spec can name one file through
/// 40 anchors, and the list says nothing that the doc's text doesn't.
pub fn why(relevance: &[Relevance]) -> String {
    let mut anchors = Vec::new();
    let mut mapped = Vec::new();
    let mut other = Vec::new();
    for r in relevance {
        match r.origin {
            RelevanceOrigin::Search => other.push(format!("matches `{}`", r.detail)),
            RelevanceOrigin::Mapping => mapped.push(format!("`{}`", r.detail)),
            RelevanceOrigin::Anchor => anchors.push(match r.detail.split_once(':') {
                Some(("file", path)) => format!("file `{path}`"),
                Some((_, name)) => format!("`{name}`"),
                None => format!("`{}`", r.detail),
            }),
            RelevanceOrigin::RepoWide => other.push(format!("repo-wide {}", r.detail)),
            RelevanceOrigin::SelectedChange => {
                other.push(format!("in the selected change `{}`", r.detail));
            }
        }
    }
    let mut parts = Vec::new();
    if !anchors.is_empty() {
        parts.push(format!("anchors {}", capped(&anchors, SHOWN, ", ")));
    }
    if !mapped.is_empty() {
        parts.push(format!("mapped to {}", capped(&mapped, SHOWN, ", ")));
    }
    parts.extend(other);
    parts.join("; ")
}

/// What the bundle can't know, as one line, or `None` when every target has a
/// linked doc and every current doc is linked or repo-wide.
fn coverage_line(coverage: &Coverage) -> Option<String> {
    let bare: Vec<String> = (coverage.targets.iter())
        .filter(|t| t.linked_docs == 0)
        .map(|t| format!("`{}`", t.path))
        .collect();
    let mut parts = Vec::new();
    if !bare.is_empty() {
        parts.push(format!(
            "No doc is linked to {}. A rule can still apply.",
            capped(&bare, SHOWN_TARGETS, ", ")
        ));
    }
    if coverage.unlinked_docs > 0 {
        parts.push(format!(
            "{} of {} current docs have no link to code, so this bundle can't say whether they apply.",
            coverage.unlinked_docs, coverage.current_docs
        ));
    }
    (!parts.is_empty()).then(|| {
        format!(
            "**Coverage:** {} Try `ply search` to find unlinked docs.",
            parts.join(" ")
        )
    })
}

/// The file lines that `sections` cover, with adjacent ranges merged:
/// `14-66, 74-86`.
fn line_ranges(sections: &[SliceSection]) -> String {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for s in sections {
        match ranges.last_mut() {
            Some(last) if last.1 + 1 >= s.start_line => last.1 = last.1.max(s.end_line),
            _ => ranges.push((s.start_line, s.end_line)),
        }
    }
    let ranges: Vec<String> = ranges.iter().map(|(a, b)| format!("{a}-{b}")).collect();
    capped(&ranges, SHOWN_RANGES, ", ")
}

/// The sections that a partial slice was to hold and that didn't fit, as
/// `. Not included: `## Step 4: UI snapshot`, lines 121-140`, or nothing.
fn not_included(slice: &ContextSlice) -> String {
    if slice.dropped_sections.is_empty() {
        return String::new();
    }
    let dropped: Vec<String> = (slice.dropped_sections.iter())
        .map(|s| {
            let heading = s.heading.as_deref().unwrap_or("the lead");
            format!("`{heading}`, lines {}-{}", s.start_line, s.end_line)
        })
        .collect();
    format!(". Not included: {}", capped(&dropped, SHOWN, "; "))
}

/// The header and the text of one doc. The text starts with the doc's title,
/// so the header names the doc by its path.
pub(crate) fn slice_block(slice: &ContextSlice) -> String {
    let mut out = format!(
        "---\n## [{}] `{}`\n- **Authority:** {:?} | **Agent Editable:** {} | **Evidence:** {:?} | **Status:** {} | **Why:** {}\n",
        slice.kind.as_str().to_uppercase(),
        slice.path,
        slice.authority,
        slice.editable_by_agent,
        slice.evidence,
        slice.status.label(),
        why(&slice.relevance)
    );
    if slice.partial {
        let _ = writeln!(
            out,
            "- **Partial:** lines {}, about {} of {} tokens{}. The rest of the doc isn't in this bundle and can still apply.",
            line_ranges(&slice.sections),
            slice.approx_tokens,
            slice.doc_tokens,
            not_included(slice)
        );
    }
    let _ = write!(out, "\n{}\n\n", slice.body.trim());
    out
}

/// An omitted doc's line in the closing list. Nearly every doc is there
/// because it didn't fit, so a line gives the cause only when it's another one.
/// The lines of an outline follow it, one for each section.
pub(crate) fn omitted_line(doc: &OmittedDoc) -> String {
    let mut out = format!(
        "- [{}] `{}` (~{} tokens, {:?}, status: {}): {}",
        doc.kind.as_str().to_uppercase(),
        doc.path,
        doc.approx_tokens,
        doc.authority,
        doc.status.label(),
        why(&doc.relevance)
    );
    if let Some((_, cause)) = doc.reason.rsplit_once("; ") {
        if cause != OVER_BUDGET {
            let _ = write!(out, "; {cause}");
        }
    }
    if !doc.sections.is_empty() {
        let _ = write!(
            out,
            ". Sections to read: lines {}",
            line_ranges(&doc.sections)
        );
    }
    if doc.outline.is_empty() {
        out.push_str(".\n");
    } else {
        out.push_str(". Its sections:\n");
        for s in &doc.outline {
            let _ = writeln!(
                out,
                "  - `{}`, lines {}-{}, about {} tokens",
                s.heading.as_deref().unwrap_or("the lead"),
                s.start_line,
                s.end_line,
                s.approx_tokens
            );
        }
    }
    out
}

/// The end of the bundle: the omitted docs, from their lines, and what to do
/// about a doc that the agent didn't get whole. Each partial doc's header
/// says what is missing, so no list repeats it.
fn closing(partial: bool, omitted: &str) -> String {
    let mut out = String::new();
    if partial || !omitted.is_empty() {
        out.push_str("---\n");
    }
    if !omitted.is_empty() {
        let _ = write!(
            out,
            "## Omitted: docs left out of this bundle\n\n{omitted}\n"
        );
    }
    let read = match (partial, omitted.is_empty()) {
        (false, true) => return out,
        (false, false) => "Read an omitted doc",
        (true, true) => "Read the rest of a partial doc",
        (true, false) => "Read an omitted doc, or the rest of a partial one,",
    };
    let _ = writeln!(out, "{read} before you change code that it might govern.");
    out
}

/// The length in bytes of each part of the printed bundle that the fill
/// changes as it adds docs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Printed {
    /// Every [`slice_block`].
    pub blocks: usize,
    /// Whether a block is a partial doc's.
    pub partial: bool,
    /// Every [`omitted_line`].
    pub omitted: usize,
}

impl CompiledContext {
    /// The bundle as the Markdown that `ply context` prints.
    pub fn markdown(&self) -> String {
        let mut out = self.head();
        for slice in &self.slices {
            out.push_str(&slice_block(slice));
        }
        let omitted: String = self.omitted.iter().map(omitted_line).collect();
        out.push_str(&closing(self.slices.iter().any(|s| s.partial), &omitted));
        out
    }

    /// The text before the first doc.
    fn head(&self) -> String {
        let mut out = format!(
            "# Ply Context Bundle ({} / {} tokens · naive repo docs: {} tokens · pruned: {} · excluded: {})\n\n",
            self.tokens_used,
            self.token_budget,
            self.naive_repo_doc_tokens,
            self.pruned_inactive_docs,
            self.excluded_docs
        );
        if self.over_budget {
            let _ = write!(
                out,
                "> Over budget: this bundle is {} tokens. Ply never drops a binding doc that governs these files, or the list of docs that it leaves out.\n\n",
                self.tokens_used
            );
        }
        if let Some(line) = coverage_line(&self.coverage) {
            let _ = write!(out, "{line}\n\n");
        }
        out
    }

    /// Sets `tokens_used` and `over_budget` for a bundle whose docs have the
    /// lengths in `printed`, and says whether it fits. The head states both
    /// values, so its own length depends on them.
    pub(crate) fn measure(&mut self, printed: Printed) -> bool {
        // `closing` copies the list and otherwise reads only whether it's empty.
        let closing = match printed.omitted {
            0 => closing(printed.partial, "").len(),
            len => closing(printed.partial, "-").len() - 1 + len,
        };
        self.over_budget = false;
        self.tokens_used = 0;
        loop {
            let used = ((self.head().len() + printed.blocks + closing) / 4).max(1);
            let over = used > self.token_budget;
            if used == self.tokens_used && over == self.over_budget {
                return !over;
            }
            // Both only grow, so the loop ends.
            self.tokens_used = used;
            self.over_budget = over;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::TargetCoverage;
    use crate::model::{Authority, DocKind, DocStatus, Evidence};

    /// The line is there only when there is something that the bundle can't
    /// know, and a long list of targets doesn't fill the bundle.
    #[test]
    fn the_coverage_line_is_short_and_only_there_when_needed() {
        let coverage = |linked_docs, targets: usize, unlinked_docs| Coverage {
            targets: (0..targets)
                .map(|i| TargetCoverage {
                    path: format!("src/{i}.rs"),
                    linked_docs,
                    indexed: true,
                })
                .collect(),
            current_docs: 3,
            unlinked_docs,
        };
        assert_eq!(coverage_line(&coverage(1, 2, 0)), None);
        let five = coverage_line(&coverage(0, 5, 0)).unwrap();
        assert!(
            five.contains("`src/4.rs`.") && !five.contains("more"),
            "{five}"
        );
        assert!(five.contains("ply search"));
        let seven = coverage_line(&coverage(0, 7, 0)).unwrap();
        assert!(seven.contains("`src/4.rs`, and 2 more."), "{seven}");
        assert!(!seven.contains("current docs"), "{seven}");
    }

    fn anchor(key: String) -> Relevance {
        Relevance {
            origin: RelevanceOrigin::Anchor,
            detail: key,
        }
    }

    /// A long spec can name one file through 40 anchors. The header says why
    /// the doc is here, and a list of them all took up to 1,571 characters
    /// that held no rule.
    #[test]
    fn a_header_names_three_anchors_and_counts_the_rest() {
        let mut relevance: Vec<Relevance> =
            (0..3).map(|i| anchor(format!("sym:a::f{i}"))).collect();
        assert_eq!(why(&relevance), "anchors `a::f0`, `a::f1`, `a::f2`");
        relevance.extend((3..40).map(|i| anchor(format!("test:f{i}"))));
        relevance.push(Relevance {
            origin: RelevanceOrigin::RepoWide,
            detail: "invariant".to_string(),
        });
        assert_eq!(
            why(&relevance),
            "anchors `a::f0`, `a::f1`, `a::f2`, and 37 more; repo-wide invariant"
        );
        assert_eq!(
            why(&[anchor("file:src/a.rs".to_string())]),
            "anchors file `src/a.rs`"
        );
    }

    /// A spec can have hundreds of sections that didn't fit. Naming each one
    /// would spend the budget on headings in place of rules.
    #[test]
    fn a_partial_header_names_three_missing_sections_and_counts_the_rest() {
        let dropped_sections = (1..=5)
            .map(|i| SliceSection {
                heading: Some(format!("## S{i}")),
                start_line: i * 10,
                end_line: i * 10 + 1,
                approx_tokens: 1,
                anchors: Vec::new(),
                rules: false,
            })
            .collect();
        let slice = ContextSlice {
            doc_id: "spec/a".to_string(),
            path: "docs/a.md".to_string(),
            title: "A".to_string(),
            kind: DocKind::Spec,
            status: DocStatus::Active,
            current: true,
            authority: Authority::Advisory,
            editable_by_agent: true,
            evidence: Evidence::Anchored,
            reason: String::new(),
            relevance: Vec::new(),
            approx_tokens: 1,
            body: String::new(),
            partial: true,
            doc_tokens: 9,
            sections: Vec::new(),
            dropped_sections,
        };
        assert_eq!(
            not_included(&slice),
            ". Not included: `## S1`, lines 10-11; `## S2`, lines 20-21; `## S3`, lines 30-31; and 2 more"
        );
    }

    /// A doc with 2,000 sections would otherwise fill the bundle with line
    /// numbers. Ranges that touch are one range.
    #[test]
    fn a_long_list_of_line_ranges_is_cut_with_a_count() {
        let section = |start_line, end_line| SliceSection {
            heading: None,
            start_line,
            end_line,
            approx_tokens: 1,
            anchors: Vec::new(),
            rules: false,
        };
        let touching = [
            section(1, 4),
            section(5, 9),
            section(11, 20),
            section(12, 15),
        ];
        assert_eq!(line_ranges(&touching), "1-9, 11-20");
        let many: Vec<SliceSection> = (0..12).map(|i| section(i * 10, i * 10 + 1)).collect();
        let text = line_ranges(&many);
        assert!(text.ends_with("90-91, and 2 more"), "{text}");
    }
}
