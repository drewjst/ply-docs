//! The slice of a doc that a context bundle delivers when the whole doc
//! doesn't fit. `docs/specs/v0.3.x-section-level-context.md`, "What a slice
//! is", defines it, and `scripts/context/measure.py --simulate` applies the
//! same rules, so Step 3 of that spec can compare the two.

use std::collections::{BTreeSet, HashSet};

use crate::graph::SliceSection;
use crate::lock::anchor_key;
use crate::model::Document;
use crate::parser::DocOutline;

/// A level-2 section with one of these names, in any case, states the doc's
/// rules. The eval's index arm reads the same sections.
const RULE_NAMES: [&str; 5] = [
    "constraints",
    "decision",
    "decisions",
    "guarantees",
    "rules",
];

/// The lead or a section of a doc, by file lines, inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    /// The heading line, trimmed, or `None` for the lead.
    heading: Option<String>,
    start: usize,
    end: usize,
}

impl Part {
    fn holds(&self, other: &Part) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

/// A part that holds matching anchors, with the lock keys and the anchors
/// that are in it and in none of its subsections.
struct Found {
    part: Part,
    keys: BTreeSet<String>,
    /// Each anchor's line and its text as written.
    anchors: Vec<(usize, String)>,
}

/// A part that a slice can hold: a rule section, or the section that holds
/// an anchor through which the doc names a target file.
#[derive(Debug, Clone)]
struct Candidate {
    part: Part,
    rules: bool,
    /// The matching anchors in the part, as written, by line.
    anchors: Vec<(usize, String)>,
}

/// The parts of one doc that a slice can hold, in the order that the fill
/// tries them: the rule sections in the doc's order, and then the anchoring
/// sections, the one with the most matching anchors first and earlier first
/// among equals. A section inside another part is a part too, so that it can
/// fit when the outer one doesn't. A slice holds its text once.
pub(crate) struct Plan<'a> {
    lines: Vec<&'a str>,
    first_line: usize,
    title: Option<usize>,
    /// Every section other than the title, whose headings a slice can show as
    /// parents.
    sections: Vec<Part>,
    parts: Vec<Candidate>,
}

/// What a slice delivers.
pub(crate) struct Cut {
    pub body: String,
    pub approx_tokens: usize,
    pub kept: Vec<SliceSection>,
    pub dropped: Vec<SliceSection>,
}

/// Ply's token estimate: bytes divided by 4, at least 1.
fn tokens(text: &str) -> usize {
    (text.len() / 4).max(1)
}

fn is_rules(heading: &str, level: usize) -> bool {
    level == 2
        && RULE_NAMES.iter().any(|name| {
            heading
                .trim_start_matches('#')
                .trim()
                .eq_ignore_ascii_case(name)
        })
}

/// Every section of `doc` other than its title, in the doc's order, for a
/// doc of which no part is known to be about the target. A section holds its
/// subsections, so the sizes overlap.
pub(crate) fn outline(doc: &Document) -> Vec<SliceSection> {
    let outline = DocOutline::of(&doc.body, doc.body_line_offset);
    let lines: Vec<&str> = doc.body.lines().collect();
    let title = outline.headings.iter().position(|h| h.level == 1);
    (outline.headings.iter().enumerate())
        .filter(|(i, _)| Some(*i) != title)
        .map(|(i, h)| {
            let end = outline.section_end(i);
            let text = lines[h.line - outline.first_line..=end - outline.first_line].join("\n");
            SliceSection {
                heading: Some(h.text.clone()),
                start_line: h.line,
                end_line: end,
                approx_tokens: tokens(&text),
                anchors: Vec::new(),
                rules: is_rules(&h.text, h.level),
            }
        })
        .collect()
}

/// The plan for `doc`. Its anchors with a lock key in `keys` name a target
/// file, and `mapped` holds the heading line of each section that a link to a
/// target file names. Such a section is an anchoring section, as if an anchor
/// to the target sat in it.
pub(crate) fn plan<'a>(
    doc: &'a Document,
    keys: &HashSet<String>,
    mapped: &BTreeSet<usize>,
) -> Plan<'a> {
    let outline = DocOutline::of(&doc.body, doc.body_line_offset);
    let title_at = outline.headings.iter().position(|h| h.level == 1);
    let title = title_at.map(|i| outline.headings[i].line);
    let preamble = Part {
        heading: None,
        start: outline.first_line,
        end: outline
            .headings
            .first()
            .map_or(outline.last_line, |h| h.line - 1),
    };
    let mut lead = preamble.clone();
    let mut sections = Vec::new();
    let mut rule_parts = Vec::new();
    for (i, h) in outline.headings.iter().enumerate() {
        if Some(i) == title_at {
            lead = Part {
                heading: None,
                start: h.line,
                end: outline
                    .headings
                    .get(i + 1)
                    .map_or(outline.last_line, |next| next.line - 1),
            };
            continue;
        }
        let part = Part {
            heading: Some(h.text.clone()),
            start: h.line,
            end: outline.section_end(i),
        };
        if is_rules(&h.text, h.level) {
            rule_parts.push(part.clone());
        }
        sections.push(part);
    }

    // The innermost part that holds each matching anchor.
    let mut found: Vec<Found> = Vec::new();
    for anchor in &doc.anchors {
        // Frontmatter anchors link the doc but identify no body lines.
        if anchor.line < outline.first_line {
            continue;
        }
        let Some(key) = anchor_key(anchor).filter(|k| keys.contains(k)) else {
            continue;
        };
        let holder = (sections.iter())
            .filter(|s| s.start <= anchor.line && anchor.line <= s.end)
            .max_by_key(|s| s.start)
            .unwrap_or(if anchor.line <= preamble.end {
                &preamble
            } else {
                &lead
            });
        let at = match found.iter().position(|f| &f.part == holder) {
            Some(at) => at,
            None => {
                found.push(Found {
                    part: holder.clone(),
                    keys: BTreeSet::new(),
                    anchors: Vec::new(),
                });
                found.len() - 1
            }
        };
        found[at].keys.insert(key);
        found[at].anchors.push((anchor.line, anchor.raw.clone()));
    }
    for line in mapped {
        // The title's section is the whole doc, which is no part of it.
        let Some(section) = sections.iter().find(|s| s.start == *line) else {
            continue;
        };
        let at = match found.iter().position(|f| &f.part == section) {
            Some(at) => at,
            None => {
                found.push(Found {
                    part: section.clone(),
                    keys: BTreeSet::new(),
                    anchors: Vec::new(),
                });
                found.len() - 1
            }
        };
        // No anchor has a key that starts this way.
        found[at].keys.insert(format!("link:{line}"));
    }
    // What `part` holds of the anchors that were found.
    let held = |part: &Part| {
        let mut keys = BTreeSet::new();
        let mut anchors: Vec<(usize, String)> = Vec::new();
        for f in found.iter().filter(|f| part.holds(&f.part)) {
            keys.extend(f.keys.iter().cloned());
            anchors.extend(f.anchors.iter().cloned());
        }
        anchors.sort();
        let mut seen = HashSet::new();
        anchors.retain(|(_, raw)| seen.insert(raw.clone()));
        (keys.len(), anchors)
    };

    // A direct anchor in a rule already belongs to the higher-priority
    // rule candidate. Keep distinct subsections for the fallback pass.
    let mut anchoring: Vec<(usize, Candidate)> = (found.iter())
        .filter(|f| !rule_parts.contains(&f.part))
        .map(|f| {
            let (count, anchors) = held(&f.part);
            let part = f.part.clone();
            (
                count,
                Candidate {
                    part,
                    rules: false,
                    anchors,
                },
            )
        })
        .collect();
    anchoring.sort_by_key(|(count, c)| (std::cmp::Reverse(*count), c.part.start));

    let mut parts: Vec<Candidate> = (rule_parts.into_iter())
        .map(|part| {
            let (_, anchors) = held(&part);
            Candidate {
                part,
                rules: true,
                anchors,
            }
        })
        .collect();
    parts.extend(anchoring.into_iter().map(|(_, c)| c));

    Plan {
        lines: doc.body.lines().collect(),
        first_line: outline.first_line,
        title,
        sections,
        parts,
    }
}

impl Plan<'_> {
    /// The text of `part`.
    fn text(&self, part: &Part) -> String {
        self.lines[part.start - self.first_line..=part.end - self.first_line].join("\n")
    }

    fn section(&self, c: &Candidate) -> SliceSection {
        SliceSection {
            heading: c.part.heading.clone(),
            start_line: c.part.start,
            end_line: c.part.end,
            approx_tokens: tokens(&self.text(&c.part)),
            anchors: c.anchors.iter().map(|(_, raw)| raw.clone()).collect(),
            rules: c.rules,
        }
    }

    /// Every part that a slice could hold, for a doc that gets none.
    pub(crate) fn listed(&self) -> Vec<SliceSection> {
        self.missing(&[])
    }

    /// The parts that `kept` doesn't hold, in the doc's order. A part inside
    /// another missing part is left out, because the outer one names its
    /// lines.
    fn missing(&self, kept: &[&Candidate]) -> Vec<SliceSection> {
        let missing: Vec<&Candidate> = (self.parts.iter())
            .filter(|c| !kept.iter().any(|k| k.part.holds(&c.part)))
            .collect();
        (Self::outer(&missing).into_iter())
            .map(|c| self.section(c))
            .collect()
    }

    /// The chosen parts that no other chosen part holds, in the doc's order.
    fn outer<'p>(chosen: &[&'p Candidate]) -> Vec<&'p Candidate> {
        let mut outer = chosen.to_vec();
        outer.sort_by_key(|c| (c.part.start, std::cmp::Reverse(c.part.end)));
        // An earlier part that ends at this one's end or later holds it.
        let mut end = None;
        outer.retain(|c| {
            let outside = end.is_none_or(|end| c.part.end > end);
            if outside {
                end = Some(c.part.end);
            }
            outside
        });
        outer
    }

    /// The slice body: the title, each chosen part once, the heading of each
    /// section that encloses one, and a line that names each run of lines in
    /// between that the slice leaves out.
    fn body(&self, chosen: &[&Candidate]) -> String {
        let mut keep = BTreeSet::new();
        keep.extend(self.title);
        for c in Self::outer(chosen) {
            keep.extend(c.part.start..=c.part.end);
            keep.extend(
                (self.sections.iter())
                    .filter(|p| p.start < c.part.start && c.part.end <= p.end)
                    .map(|p| p.start),
            );
        }
        let mut out = String::new();
        let mut prev: Option<usize> = None;
        for line in keep {
            if let Some(prev) = prev.filter(|&p| line > p + 1) {
                out.push_str(&format!("[ply: lines {}-{} omitted]\n", prev + 1, line - 1));
            }
            out.push_str(self.lines[line - self.first_line]);
            out.push('\n');
            prev = Some(line);
        }
        out
    }

    /// The slice that `fit` accepts: every part if it accepts them all, or
    /// else the parts that it accepts when they are added one at a time in the
    /// plan's order. `None` when it accepts no part.
    ///
    /// `fit` gets the whole cut and not its size, because the header that the
    /// bundle prints depends on which parts the cut holds and drops.
    pub(crate) fn cut<T>(&self, mut fit: impl FnMut(Cut) -> Option<T>) -> Option<T> {
        if self.parts.is_empty() {
            return None;
        }
        let all: Vec<&Candidate> = self.parts.iter().collect();
        let mut best = fit(self.cut_of(&all));
        if best.is_none() {
            let mut chosen = Vec::new();
            for c in &self.parts {
                chosen.push(c);
                match fit(self.cut_of(&chosen)) {
                    Some(fits) => best = Some(fits),
                    None => {
                        chosen.pop();
                    }
                }
            }
        }
        best
    }

    fn cut_of(&self, chosen: &[&Candidate]) -> Cut {
        let body = self.body(chosen);
        let outer = Self::outer(chosen);
        Cut {
            approx_tokens: tokens(&body),
            dropped: self.missing(&outer),
            kept: outer.into_iter().map(|c| self.section(c)).collect(),
            body,
        }
    }
}
