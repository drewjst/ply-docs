//! What changed in the text of a binding doc, for the pull request report.
//!
//! A reviewer who reads "rule wording edited" has to find the edit before
//! they can judge it, and one word is enough to weaken a rule. This module
//! finds the passages that differ between the base and the head, and marks the
//! words that were removed and added.
//!
//! The comparison ignores what [`crate::lock::doc_text_hash`] ignores: line
//! wrapping and generated view text.

use serde::Serialize;

use crate::render::generated_line_ranges;
use crate::report::{diff_lines, md_text, EditOp};

/// How the text of one binding doc differs between the base and the head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleEdit {
    pub doc: String,
    /// The doc's path on the head, or on the base when the head has no such doc.
    pub doc_path: String,
    /// False when Ply found no earlier text to compare with, so that an empty
    /// `passages` doesn't read as "nothing changed".
    pub compared: bool,
    /// The changed passages in document order. Empty when the base already
    /// had the same text.
    pub passages: Vec<Passage>,
}

/// One run of changed lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Passage {
    /// The first line of `after` on the head. When `after` is empty, the first
    /// line of `before` on the base.
    pub line: usize,
    pub before: String,
    pub after: String,
}

impl RuleEdit {
    /// Compares two versions of a doc's source. `None` for `new` means that
    /// the doc was deleted. `None` for `old` means that no earlier version was
    /// found.
    pub fn between(doc: &str, doc_path: &str, old: Option<&str>, new: Option<&str>) -> Self {
        Self {
            doc: doc.to_string(),
            doc_path: doc_path.to_string(),
            compared: old.is_some(),
            passages: old
                .map(|old| changed_passages(old, new.unwrap_or_default()))
                .unwrap_or_default(),
        }
    }
}

/// The lines of `raw` with their 1-based numbers, without generated view text.
fn authored_lines(raw: &str) -> Vec<(usize, &str)> {
    let generated = generated_line_ranges(raw);
    raw.lines()
        .enumerate()
        .filter(|(idx, _)| !generated.iter().any(|range| range.contains(idx)))
        .map(|(idx, line)| (idx + 1, line))
        .collect()
}

fn changed_passages(old: &str, new: &str) -> Vec<Passage> {
    let old_lines = authored_lines(old);
    let new_lines = authored_lines(new);
    let old_text: Vec<&str> = old_lines.iter().map(|(_, line)| *line).collect();
    let new_text: Vec<&str> = new_lines.iter().map(|(_, line)| *line).collect();

    let mut passages = Vec::new();
    let mut before: Vec<(usize, &str)> = Vec::new();
    let mut after: Vec<(usize, &str)> = Vec::new();
    let mut close = |before: &mut Vec<(usize, &str)>, after: &mut Vec<(usize, &str)>| {
        let text = |lines: &[(usize, &str)]| {
            let lines: Vec<&str> = lines.iter().map(|(_, line)| *line).collect();
            lines.join("\n")
        };
        let (old, new) = (text(before), text(after));
        // Rewrapped lines say the same thing.
        if !old.split_whitespace().eq(new.split_whitespace()) {
            let said = |lines: &[(usize, &str)]| {
                let first = lines.iter().find(|(_, line)| !line.trim().is_empty());
                first.map(|(number, _)| *number)
            };
            passages.push(Passage {
                line: said(after).or_else(|| said(before)).unwrap_or(1),
                before: old,
                after: new,
            });
        }
        before.clear();
        after.clear();
    };

    let (mut i, mut j) = (0, 0);
    for op in diff_lines(&old_text, &new_text) {
        match op {
            EditOp::Context(_) => {
                close(&mut before, &mut after);
                i += 1;
                j += 1;
            }
            EditOp::Delete(_) => {
                before.push(old_lines[i]);
                i += 1;
            }
            EditOp::Insert(_) => {
                after.push(new_lines[j]);
                j += 1;
            }
        }
    }
    close(&mut before, &mut after);
    passages
}

/// One word of a passage.
#[derive(Debug, Clone, Copy)]
struct Word<'a> {
    text: &'a str,
    starts_line: bool,
}

fn words(text: &str) -> Vec<Word<'_>> {
    text.lines()
        .flat_map(|line| {
            line.split_whitespace().enumerate().map(|(idx, text)| Word {
                text,
                starts_line: idx == 0,
            })
        })
        .collect()
}

/// The tags around a run of words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Kept,
    Removed,
    Added,
}

impl Mark {
    fn wrap(self, text: &str) -> String {
        match self {
            Mark::Kept => text.to_string(),
            Mark::Removed => format!("<del>{text}</del>"),
            Mark::Added => format!("<ins><b>{text}</b></ins>"),
        }
    }
}

/// One passage as a single line of Markdown, with the removed words struck
/// through and the added words underlined in bold. Every word comes from the
/// repository under review, so all of it goes through [`md_text`].
pub(crate) fn mark_words(passage: &Passage) -> String {
    let old = words(&passage.before);
    let new = words(&passage.after);
    let old_texts: Vec<&str> = old.iter().map(|word| word.text).collect();
    let new_texts: Vec<&str> = new.iter().map(|word| word.text).collect();
    let ops = diff_lines(&old_texts, &new_texts);
    let kept = ops
        .iter()
        .filter(|op| matches!(op, EditOp::Context(_)))
        .count();

    let mut marked: Vec<(Mark, Word<'_>)> = Vec::with_capacity(ops.len());
    if kept * 2 < old.len().min(new.len()) {
        // Two texts that share only a few words are a rewrite. Word marks
        // would interleave them, so the old text goes before the new text.
        marked.extend(old.iter().map(|word| (Mark::Removed, *word)));
        marked.extend(new.iter().map(|word| (Mark::Added, *word)));
    } else {
        let (mut old, mut new) = (old.iter(), new.iter());
        let mut added: Vec<(Mark, Word<'_>)> = Vec::new();
        for op in ops {
            match op {
                EditOp::Delete(_) => marked.extend(old.next().map(|word| (Mark::Removed, *word))),
                EditOp::Insert(_) => added.extend(new.next().map(|word| (Mark::Added, *word))),
                EditOp::Context(_) => {
                    old.next();
                    // Within one change, the removed words go first.
                    marked.append(&mut added);
                    marked.extend(new.next().map(|word| (Mark::Kept, *word)));
                }
            }
        }
        marked.append(&mut added);
    }

    let mut out = String::new();
    for run in marked.chunk_by(|a, b| a.0 == b.0 && !b.1.starts_line) {
        if !out.is_empty() {
            out.push_str(if run[0].1.starts_line { "<br>" } else { " " });
        }
        let text: Vec<&str> = run.iter().map(|(_, word)| word.text).collect();
        out.push_str(&run[0].0.wrap(&md_text(&text.join(" "))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: &str = "---\nid: inv/charge\nauthority: binding\n---\n\n# Charge once\n\nA retry must persist the key\nbefore it calls the provider.\n\n1. Every charge is logged.\n";

    fn edit(new: &str) -> RuleEdit {
        RuleEdit::between("inv/charge", "docs/charge.md", Some(RULE), Some(new))
    }

    fn marked(new: &str) -> Vec<String> {
        edit(new).passages.iter().map(mark_words).collect()
    }

    /// One word is enough to weaken a rule, and the report is where a reviewer
    /// looks for it. The word is marked even when the paragraph around it was
    /// wrapped again, which a line diff shows as a rewrite.
    #[test]
    fn a_weakened_word_is_the_only_one_marked_in_a_rewrapped_paragraph() {
        let same_lines = RULE.replace("must", "should");
        let rewrapped = RULE.replace(
            "A retry must persist the key\nbefore it calls the provider.",
            "A retry should persist\nthe key before it calls\nthe provider.",
        );
        assert_eq!(
            marked(&same_lines),
            ["A retry <del>must</del> <ins><b>should</b></ins> persist the key"]
        );
        assert_eq!(
            marked(&rewrapped),
            ["A retry <del>must</del> <ins><b>should</b></ins> persist<br>the key before it calls<br>the provider."]
        );
    }

    /// The lock's text hash ignores both, so the report must not send a
    /// reviewer to them.
    #[test]
    fn wrapping_and_generated_text_are_not_edits() {
        let rewrapped = RULE.replace("the key\nbefore it", "the key before\nit");
        assert_ne!(RULE, rewrapped);
        assert_eq!(edit(&rewrapped).passages, []);

        let view = |row: &str, rule: &str| {
            format!(
                "# T\n\n```ply-graph\nview: symbols\n```\n\n{}\n{row}\n{}\n\nKeys {rule}.\n",
                crate::render::BEGIN_MARKER,
                crate::render::END_MARKER,
            )
        };
        let between = |old: &str, new: &str| RuleEdit::between("a", "a.md", Some(old), Some(new));
        let old = view("| a |", "rotate");
        assert_eq!(between(&old, &view("| a |\n| b |", "rotate")).passages, []);

        // An edit after the view is still found, at its line in the file.
        let new = view("| a |\n| b |", "stay");
        let passages = between(&old, &new).passages;
        assert_eq!(passages.len(), 1);
        let line = new.lines().position(|line| line == "Keys stay.").unwrap() + 1;
        assert_eq!(
            (passages[0].line, &*passages[0].after),
            (line, "Keys stay.")
        );
    }

    /// The frontmatter decides whether a rule binds at all.
    #[test]
    fn a_downgrade_in_the_frontmatter_is_an_edit() {
        let passages = edit(&RULE.replace("authority: binding", "authority: advisory")).passages;
        assert_eq!(passages.len(), 1);
        assert_eq!(passages[0].line, 3);
        assert_eq!(
            mark_words(&passages[0]),
            "authority: <del>binding</del> <ins><b>advisory</b></ins>"
        );
    }

    /// Marks on the few words that two sentences share would make both
    /// unreadable.
    #[test]
    fn a_rewrite_shows_the_old_text_and_then_the_new_text() {
        let new = RULE.replace(
            "1. Every charge is logged.",
            "The team reads logs when there is time.",
        );
        assert_eq!(
            marked(&new),
            ["<del>1. Every charge is logged.</del><br><ins><b>The team reads logs when there is time.</b></ins>"]
        );
    }

    #[test]
    fn a_deleted_doc_shows_its_text_and_a_missing_base_is_not_a_match() {
        let deleted = RuleEdit::between("a", "a.md", Some("Keys rotate.\n"), None);
        assert!(deleted.compared);
        assert_eq!(deleted.passages.len(), 1);
        assert_eq!(mark_words(&deleted.passages[0]), "<del>Keys rotate.</del>");
        assert_eq!(deleted.passages[0].after, "");

        let unknown = RuleEdit::between("a", "a.md", None, Some("Keys rotate.\n"));
        assert!(!unknown.compared && unknown.passages.is_empty());
    }
}
