//! Property tests for the three parsers that read text a person or another
//! tool wrote: doc frontmatter, inline anchors, and the lock.
//!
//! Every doc in a repository goes through the parser on each `ply check`, and
//! `ply lsp` reparses a doc on each keystroke. A panic there stops the whole
//! command, and work that grows faster than the input makes a large doc stall
//! an editor. The tests generate inputs from a fixed seed, so a failure
//! reproduces. Each assertion prints the input that broke it.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use ply_core::lock::{
    parse_lock, parse_lock_skipping_duplicates, BindRecord, DocRecord, DuplicateRecord, FileRecord,
    Lock, LockState,
};
use ply_core::parser::{parse_anchor_token, parse_document_str};
use ply_core::render::{BEGIN_MARKER, END_MARKER};
use ply_core::sources::glob_matches;
use ply_core::{AnchorKind, HashRules};

/// A small xorshift generator. A fixed seed makes every run see the same
/// inputs, so a failure in CI reproduces locally.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        // The remainder is below `n`, so it fits.
        usize::try_from(self.next() % n as u64).unwrap_or(0)
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// Pieces that the parsers treat specially, mixed with plain text. Random
/// bytes alone almost never form `[[`, a fence, or a frontmatter delimiter.
const FRAGMENTS: &[&str] = &[
    "---\n",
    "---\r\n",
    "\n",
    "\r\n",
    "\r",
    "\u{feff}",
    "```",
    "````",
    "```ply-graph\n",
    "~~~",
    "`",
    "``",
    "[[",
    "]]",
    "[",
    "]",
    "sym:",
    "file:",
    "test:",
    "doc:",
    "route:",
    ":",
    "::",
    "# ",
    "## ",
    "###### ",
    "####### ",
    " ",
    "\t",
    "id: x\n",
    "kind: invariant\n",
    "status: active\n",
    "authority: binding\n",
    "anchors: [\"sym:a\"]\n",
    "tags: [a, b\n",
    "id: [\n",
    "&a [*a]\n",
    "!!binary x\n",
    "é",
    "🦀",
    "\u{0}",
    "\u{2028}",
    "Billing::charge",
    "src/lib.rs",
    "<!-- ply:generated begin -->",
    "<!-- ply:generated begin",
    "<!-- ply:generated end -->",
    "symbols()\n",
    "text ",
];

fn random_doc(rng: &mut Rng) -> String {
    let len = rng.below(60);
    let mut out = String::new();
    if rng.below(2) == 0 {
        out.push_str("---\n");
    }
    for _ in 0..len {
        if rng.below(8) == 0 {
            let c = u32::try_from(rng.below(0x3000))
                .ok()
                .and_then(char::from_u32)
                .unwrap_or('?');
            out.push(c);
        } else {
            out.push_str(rng.pick(FRAGMENTS));
        }
    }
    out
}

/// The number of lines, as an editor counts them: `\n` ends a line, and a
/// `\r` before it belongs to the line that it ends.
fn line_count(raw: &str) -> usize {
    raw.split('\n').count()
}

#[test]
fn random_docs_never_panic_and_report_lines_inside_the_file() {
    let mut rng = Rng::new(0x5eed_0001);
    for _ in 0..5_000 {
        let raw = random_doc(&mut rng);
        let Ok(doc) = parse_document_str(Path::new("docs/x.md"), &raw) else {
            continue;
        };
        let lines = line_count(&raw);
        for anchor in &doc.anchors {
            assert!(
                (1..=lines).contains(&anchor.line),
                "anchor {:?} on line {} of a {lines}-line doc: {raw:?}",
                anchor.raw,
                anchor.line
            );
            assert!(
                !anchor.target.is_empty() && anchor.target == anchor.target.trim(),
                "untrimmed or empty target {:?}: {raw:?}",
                anchor.target
            );
            assert!(
                !anchor.raw.contains("]]"),
                "an anchor ends at the first `]]`, but {:?} holds one: {raw:?}",
                anchor.raw
            );
        }
        for block in &doc.query_blocks {
            assert!(
                (1..=lines).contains(&block.line),
                "query on line {} of a {lines}-line doc: {raw:?}",
                block.line
            );
        }
    }
}

/// An anchor's line is the line a person sees in an editor. A frontmatter
/// block, CRLF line endings, or a byte order mark must not shift it, or a
/// diagnostic points at the wrong line.
#[test]
fn an_anchor_reports_the_line_it_is_written_on() {
    let mut rng = Rng::new(0x5eed_0002);
    let kinds = [
        ("sym:", AnchorKind::Sym),
        ("file:", AnchorKind::File),
        ("test:", AnchorKind::Test),
        ("", AnchorKind::Doc),
    ];
    let words = [
        "a",
        "Billing::charge",
        "src/lib.rs",
        "é",
        "🦀",
        "x y",
        "[x]y",
        "a]b",
    ];
    for _ in 0..2_000 {
        let nl = if rng.below(2) == 0 { "\n" } else { "\r\n" };
        let bom = if rng.below(4) == 0 { "\u{feff}" } else { "" };
        let mut lines: Vec<String> = Vec::new();
        if rng.below(2) == 0 {
            lines.push("---".into());
            let fields = [
                "tags: [t]",
                "owners: [\"@o\"]",
                "version: \"1\"",
                "export: false",
            ];
            for field in &fields[..rng.below(fields.len() + 1)] {
                lines.push((*field).into());
            }
            lines.push("---".into());
        }
        for _ in 0..rng.below(6) {
            lines.push(
                rng.pick(&["", "# Title", "prose", "## Section", "- item"])
                    .into(),
            );
        }
        let (prefix, kind) = &kinds[rng.below(kinds.len())];
        let target = rng.pick(&words);
        let at = lines.len() + 1;
        lines.push(format!("see [[{prefix}{target}]] here"));
        for _ in 0..rng.below(4) {
            lines.push("more prose".into());
        }
        let raw = format!("{bom}{}{nl}", lines.join(nl));

        let doc = parse_document_str(Path::new("docs/x.md"), &raw)
            .unwrap_or_else(|e| panic!("{e:#}: {raw:?}"));
        assert_eq!(doc.anchors.len(), 1, "{raw:?}");
        let anchor = &doc.anchors[0];
        assert_eq!(anchor.line, at, "{raw:?}");
        assert_eq!(&anchor.kind, kind, "{raw:?}");
        assert_eq!(anchor.target, target, "{raw:?}");
    }
}

/// Text in a code block or a code span is an example, not a claim about the
/// code, so it must never produce an anchor that `ply check` verifies.
#[test]
fn anchors_in_code_produce_nothing() {
    let mut rng = Rng::new(0x5eed_0003);
    for _ in 0..1_000 {
        let anchor = format!("[[sym:{}]]", rng.pick(&["a", "B::c", "é"]));
        let raw = match rng.below(4) {
            0 => format!("```\n{anchor}\n```\n"),
            1 => format!("~~~~ rust\n{anchor}\n~~~\n~~~~\n"),
            2 => format!("text `{anchor}` text\n"),
            _ => format!("text ``a ` {anchor}`` text\n"),
        };
        let doc = parse_document_str(Path::new("docs/x.md"), &raw).expect("parses");
        assert!(doc.anchors.is_empty(), "{raw:?} gave {:?}", doc.anchors);
    }
}

#[test]
fn anchor_tokens_round_trip_through_their_written_form() {
    let mut rng = Rng::new(0x5eed_0004);
    for _ in 0..2_000 {
        let mut raw = String::new();
        for _ in 0..rng.below(12) {
            raw.push_str(rng.pick(FRAGMENTS));
        }
        let Some(anchor) = parse_anchor_token(&raw, 7, None) else {
            continue;
        };
        assert_eq!(anchor.line, 7);
        assert!(!anchor.target.is_empty(), "{raw:?}");
        // Parsing the anchor's own text gives the same anchor back.
        let again = parse_anchor_token(&anchor.raw, 7, None).expect("reparses");
        assert_eq!(again.kind, anchor.kind, "{raw:?}");
        assert_eq!(again.target, anchor.target, "{raw:?}");
    }
}

fn random_text(rng: &mut Rng) -> String {
    let mut out = String::new();
    for _ in 0..rng.below(5) {
        out.push_str(rng.pick(&[
            "a", "sym:B::c", "\"", "\\", "\n", "\r", "\u{2028}", "é", "🦀", "{", "}", " ", "\u{0}",
            "]]", "ply_lock",
        ]));
    }
    out
}

fn random_rules(rng: &mut Rng) -> Option<HashRules> {
    let names = ["", "rust-1", "file-0", "cobol-4294967295"];
    rng.pick(&names).parse().ok()
}

fn random_lock(rng: &mut Rng) -> Lock {
    let mut lock = Lock::default();
    for _ in 0..rng.below(6) {
        let record = DocRecord {
            text: random_text(rng),
            rules: random_rules(rng),
        };
        lock.docs.insert(random_text(rng), record);
    }
    for _ in 0..rng.below(6) {
        let record = BindRecord {
            doc: random_text(rng),
            anchor: random_text(rng),
            symbol: random_text(rng),
            sig: random_text(rng),
            body: random_text(rng),
            rules: random_rules(rng),
            src: (rng.below(2) == 0).then(|| random_text(rng)),
        };
        lock.binds
            .insert((record.doc.clone(), record.anchor.clone()), record);
    }
    for _ in 0..rng.below(6) {
        let record = FileRecord {
            doc: random_text(rng),
            anchor: random_text(rng),
            content: random_text(rng),
            rules: random_rules(rng),
        };
        lock.files
            .insert((record.doc.clone(), record.anchor.clone()), record);
    }
    lock
}

/// `ply ack` writes the lock and every later command reads it. A record that
/// reads back as something else, or not at all, makes Ply report drift on
/// code that nobody changed, or hide drift that it should report.
#[test]
fn every_lock_reads_back_as_written() {
    let mut rng = Rng::new(0x5eed_0005);
    for _ in 0..2_000 {
        let lock = random_lock(&mut rng);
        let text = lock.render().expect("renders");
        let read = parse_lock(&text).unwrap_or_else(|e| panic!("{e:#}: {text}"));
        assert_eq!(read, LockState::Loaded(lock), "{text}");
    }
}

// The helper sits in a `cfg(test)` module so that the workspace lint that bans
// `expect` in shipped code treats it as test code.
#[cfg(test)]
mod lock_line {
    use ply_core::lock::Lock;

    /// A lock line: the field that holds its hash, its doc ID, and its anchor,
    /// which a doc record has none of.
    pub struct LockLine {
        pub hash_field: &'static str,
        pub doc: String,
        pub anchor: Option<String>,
    }

    impl LockLine {
        pub fn read(line: &str) -> (Self, serde_json::Value) {
            let record: serde_json::Value = serde_json::from_str(line).expect("a record");
            let hash_field = ["text", "body", "content"]
                .into_iter()
                .find(|f| record.get(*f).is_some())
                .expect("a hash");
            let text = |name: &str| record.get(name).and_then(|v| v.as_str()).map(String::from);
            let (doc, anchor) = match text("doc") {
                Some(doc) => (doc, None),
                None => (text("bind").expect("a doc ID"), text("anchor")),
            };
            let line = Self {
                hash_field,
                doc,
                anchor,
            };
            (line, record)
        }

        /// `lock` without the record that this line holds.
        pub fn removed_from(&self, lock: &Lock) -> Lock {
            let mut lock = lock.clone();
            let key = (self.doc.clone(), self.anchor.clone().unwrap_or_default());
            match self.hash_field {
                "text" => drop(lock.docs.remove(&self.doc)),
                "body" => drop(lock.binds.remove(&key)),
                _ => drop(lock.files.remove(&key)),
            }
            lock
        }
    }
}

use lock_line::LockLine;

/// A lock holds one record for each binding doc and each anchor. Another
/// record for the same key, from a hand edit or a merge that kept both sides of
/// a conflict, is refused wherever it is and whatever it holds: reading either
/// one would let the order of the lines decide whether drift is reported. A
/// lock without one reads as before.
#[test]
fn a_second_record_for_a_key_is_refused_wherever_it_is() {
    let mut rng = Rng::new(0x5eed_0007);
    let mut refused = 0;
    for _ in 0..2_000 {
        let lock = random_lock(&mut rng);
        let text = lock.render().expect("renders");
        let (read, duplicates) = parse_lock_skipping_duplicates(&text).expect("reads");
        assert_eq!(read, LockState::Loaded(lock.clone()), "{text}");
        assert!(duplicates.is_empty(), "{text}");

        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        if lines.len() < 2 {
            continue;
        }
        // Line 0 is the header.
        let original = 1 + rng.below(lines.len() - 1);
        // The copy holds another hash, as a hand edit or the other side of a
        // merge would write it, or the same one.
        let (record, mut copy) = LockLine::read(&lines[original]);
        if rng.below(4) > 0 {
            let other = format!("{}0", copy[record.hash_field].as_str().expect("a string"));
            copy[record.hash_field] = other.into();
        }
        let copy = copy.to_string();
        let at = 1 + rng.below(lines.len());
        lines.insert(at, copy);
        let mut expected = if at <= original {
            vec![at + 1, original + 2]
        } else {
            vec![original + 1, at + 1]
        };
        expected.sort_unstable();
        let damaged = lines.join("\n");

        let err = parse_lock(&damaged).expect_err(&damaged);
        let message = format!("{err:#}");
        let doc = &record.doc;
        let named = match &record.anchor {
            Some(anchor) => format!("anchor `{anchor}` of doc `{doc}`"),
            None => format!("binding doc `{doc}`"),
        };
        let lines_named = format!(
            "lines {} and {} hold records for {named}",
            expected[0], expected[1]
        );
        assert!(message.starts_with(&lines_named), "{message}\n{damaged}");

        // Read leniently, the record is left out and everything else is as
        // written.
        let (read, duplicates) = parse_lock_skipping_duplicates(&damaged).expect("reads");
        assert_eq!(
            read,
            LockState::Loaded(record.removed_from(&lock)),
            "{damaged}"
        );
        assert_eq!(
            duplicates,
            vec![DuplicateRecord {
                doc: record.doc.clone(),
                anchor: record.anchor.clone(),
                lines: expected
            }],
            "{damaged}"
        );
        refused += 1;
    }
    assert!(refused > 1_000, "only {refused} locks had a record to copy");
}

/// A lock with a merge conflict or a bad hand edit is an error that names the
/// line, never a panic.
#[test]
fn a_damaged_lock_is_an_error_not_a_panic() {
    let mut rng = Rng::new(0x5eed_0006);
    for _ in 0..3_000 {
        let text = random_lock(&mut rng).render().expect("renders");
        let mut chars: Vec<char> = text.chars().collect();
        for _ in 0..=rng.below(4) {
            if chars.is_empty() {
                break;
            }
            let at = rng.below(chars.len());
            match rng.below(4) {
                0 => {
                    chars.remove(at);
                }
                1 => chars.insert(
                    at,
                    rng.pick(&["{", "}", "\"", "\n", ",", "<"])
                        .chars()
                        .next()
                        .unwrap_or('x'),
                ),
                2 => chars.truncate(at),
                _ => {
                    let other = rng.below(chars.len());
                    chars.swap(at, other);
                }
            }
        }
        let damaged: String = chars.into_iter().collect();
        let _ = parse_lock(&damaged);
    }
    for text in [
        "",
        "\n\n",
        "{}",
        "{\"ply_lock\":1}\n",
        "{\"ply_lock\":99}\n",
        "{\"ply_lock\":3}\n{\"doc\":1,\"text\":\"a\"}\n",
        "{\"ply_lock\":3}\n<<<<<<< HEAD\n",
        "{\"doc\":\"a\",\"text\":\"b\"}\n{\"ply_lock\":3}\n",
        "{\"version\":1,\"entries\":[]}",
        "{\"ply_lock\":18446744073709551616}\n",
    ] {
        let _ = parse_lock(text);
    }
}

/// Inputs built to make a parser do work that grows faster than the input.
fn adversarial_docs(n: usize) -> Vec<(&'static str, String)> {
    let mut region = String::new();
    for _ in 0..n / 64 {
        region.push_str("```ply-graph\nsymbols()\n```\n");
        region.push_str(BEGIN_MARKER);
        region.push_str("\n\nx\n\n");
        region.push_str(END_MARKER);
        region.push('\n');
    }
    let mut ticks = String::new();
    let mut k = 1;
    while ticks.len() < n {
        ticks.push_str(&"`".repeat(k));
        ticks.push('a');
        k += 1;
    }
    vec![
        ("many generated regions", region),
        ("backtick runs of every length on one line", ticks),
        ("`[[` with no `]]`", "[[".repeat(n / 2)),
        ("`[[` before one `]]`", format!("{}]]", "[[".repeat(n / 2))),
        (
            "unclosed frontmatter",
            format!("---\n{}", "a: b\n".repeat(n / 5)),
        ),
        ("nested YAML", format!("---\nid: {}\n---\n", "[".repeat(n))),
        ("unclosed fences", "```\n~~~~\n".repeat(n / 9)),
        ("headings", "# h [[sym:a]]\n".repeat(n / 14)),
        (
            "anchors between code spans",
            "`a` [[sym:a]] ".repeat(n / 14),
        ),
        ("anchors in raw HTML", "<b>[[sym:a]]</b> ".repeat(n / 17)),
        (
            "anchors in nested links",
            format!("{}a](b)", "[[sym:a]] [".repeat(n / 11)),
        ),
    ]
}

/// A doc four times as large must not take much more than four times as long.
/// The test compares two sizes in one run instead of checking a fixed time, so
/// a slow CI machine doesn't fail it, and a superlinear step does: n^1.5 work
/// takes 8 times as long and quadratic work 16 times. The bound of 6.5 leaves
/// room for timer noise.
///
/// On a busy machine, how long a parse takes depends on the moment: how many
/// processes compete for the cores, and, on a CPU with fast and slow cores,
/// which core runs the test. So each round times the two sizes back to back
/// and takes their ratio, which cancels what the two runs share. Each round
/// parses the small doc four times and the large doc once, equal work when
/// parsing is linear, so the two runs last about as long and meet the same
/// load. The median ratio over the rounds discards the rounds that load hit
/// unevenly. A shape passes once the median is under the bound after at least
/// seven rounds, and fails if it is still over the bound after 25.
#[test]
fn parse_time_grows_linearly_with_the_doc() {
    const SMALL: usize = 100_000;
    const BOUND: f64 = 6.5;
    const MIN_ROUNDS: usize = 7;
    const MAX_ROUNDS: usize = 25;
    // The shortest timed run, so the clock's resolution doesn't matter.
    const MIN_RUN: Duration = Duration::from_millis(1);

    let run = |raw: &str, parses: u32| {
        let start = Instant::now();
        for _ in 0..parses {
            let _ = parse_document_str(Path::new("docs/x.md"), raw);
        }
        start.elapsed().as_secs_f64()
    };
    let median = |ratios: &[f64]| {
        let mut sorted = ratios.to_vec();
        sorted.sort_by(f64::total_cmp);
        let mid = sorted.len() / 2;
        if sorted.len() % 2 == 1 {
            sorted[mid]
        } else {
            (sorted[mid - 1] + sorted[mid]) / 2.0
        }
    };
    let small = adversarial_docs(SMALL);
    let large = adversarial_docs(SMALL * 4);
    let mut report = BTreeMap::new();
    for ((name, s), (_, l)) in small.iter().zip(&large) {
        run(s, 1);
        // Parses of the large doc per round: one, unless one is shorter than
        // `MIN_RUN`.
        let n = ((MIN_RUN.as_secs_f64() / run(l, 1)).ceil() as u32).clamp(1, 1_000);
        let mut ratios = Vec::new();
        let ratio = loop {
            // Alternate which size goes first.
            let (ts, tl) = if ratios.len() % 2 == 0 {
                let ts = run(s, 4 * n);
                (ts, run(l, n))
            } else {
                let tl = run(l, n);
                (run(s, 4 * n), tl)
            };
            // `ts` timed four times as many parses as `tl`.
            ratios.push(4.0 * tl / ts);
            let ratio = median(&ratios);
            if ratios.len() >= MAX_ROUNDS || (ratios.len() >= MIN_ROUNDS && ratio < BOUND) {
                break ratio;
            }
        };
        let rounds: Vec<String> = ratios.iter().map(|r| format!("{r:.1}")).collect();
        report.insert(*name, (ratio, rounds.join(" ")));
    }
    for (name, (ratio, rounds)) in &report {
        assert!(
            *ratio < BOUND,
            "{name}: the doc of {} bytes took {ratio:.1} times as long as the doc of {SMALL}, the \
             median of rounds {rounds}. Linear work gives about 4, n^1.5 gives 8, and quadratic \
             work 16. All: {report:#?}",
            4 * SMALL
        );
    }
}

/// Reference recursive glob matcher used only on tiny inputs to prove the
/// two-pointer matcher in `ply_core::sources::glob_matches` agrees on every
/// case.
fn ref_glob_matches(pattern: &str, path: &str) -> bool {
    fn ref_seg(pat: &[char], seg: &[char]) -> bool {
        match pat.split_first() {
            None => seg.is_empty(),
            Some(('*', rest)) => (0..=seg.len()).any(|skip| ref_seg(rest, &seg[skip..])),
            Some(('?', rest)) => !seg.is_empty() && ref_seg(rest, &seg[1..]),
            Some((c, rest)) => seg.first() == Some(c) && ref_seg(rest, &seg[1..]),
        }
    }
    fn ref_segs(pat: &[&str], path: &[&str]) -> bool {
        match pat.split_first() {
            None => path.is_empty(),
            Some((&"**", rest)) => (0..=path.len()).any(|skip| ref_segs(rest, &path[skip..])),
            Some((first, rest)) => match path.split_first() {
                Some((seg, path_rest)) => {
                    let p: Vec<char> = first.chars().collect();
                    let s: Vec<char> = seg.chars().collect();
                    ref_seg(&p, &s) && ref_segs(rest, path_rest)
                }
                None => false,
            },
        }
    }
    let pat: Vec<&str> = pattern.split('/').collect();
    let segs: Vec<&str> = path.split('/').collect();
    ref_segs(&pat, &segs)
}

#[test]
fn glob_matches_agrees_with_reference_and_survives_pathological_wildcards() {
    let mut rng = Rng::new(0x5eed_0099);
    let pat_parts = ["a", "b", "*", "?", "**", "a*", "*a", "a?b", "*a*b*"];
    let path_parts = ["a", "b", "aa", "ab", "ba", "aba", "aab"];
    for _ in 0..3_000 {
        let plen = 1 + rng.below(5);
        let slen = 1 + rng.below(5);
        let pat = (0..plen)
            .map(|_| rng.pick(&pat_parts))
            .collect::<Vec<_>>()
            .join("/");
        let path = (0..slen)
            .map(|_| rng.pick(&path_parts))
            .collect::<Vec<_>>()
            .join("/");
        assert_eq!(
            glob_matches(&pat, &path),
            ref_glob_matches(&pat, &path),
            "mismatch for pat={pat:?} path={path:?}"
        );
    }

    // Pathological backtracking inputs that hung the old recursive matcher:
    // repeated `**` segments and repeated `*a` segments failing on the final
    // mismatch must still return immediately.
    let deep_pat = format!("{}/z", vec!["**"; 40].join("/"));
    let deep_path = vec!["a"; 40].join("/");
    let star_pat = format!("{}b", "*a".repeat(40));
    let star_path = format!("{}c", "a".repeat(200));

    let start = Instant::now();
    assert!(!glob_matches(&deep_pat, &deep_path));
    assert!(!glob_matches(&star_pat, &star_path));
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(1),
        "pathological glob match took {elapsed:?}"
    );
}
