//! Holds every adapter to the hash rules version that it declares.
//!
//! Each lock record names the rules that wrote its hashes, for example
//! `rust-1`. That name is worth something only if two builds that both say
//! `rust-1` compute the same names and hashes. `tests/hash_rules/` holds one
//! source file for each language, and `hashes.txt` records what the declared
//! version makes of it.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context, Result};
use ply_ast::lang::by_name;
use ply_ast::{supported_languages, SymbolIndex, SymbolRecord};

/// The path that each fixture is indexed at, by language. The path decides
/// the adapter and the module scope.
const PATHS: &[(&str, &str)] = &[
    ("rust", "src/billing.rs"),
    ("typescript", "src/billing.ts"),
    ("javascript", "src/cart.jsx"),
    ("python", "src/test_billing.py"),
    ("ruby", "lib/billing_test.rb"),
    ("go", "billing/charge_test.go"),
    ("proto", "proto/billing.proto"),
    ("sql", "db/schema.sql"),
];

fn fixture_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/hash_rules"))
}

/// One line for each symbol of each fixture: the rules, the name, the kind,
/// and the hashes of the signature, the body, and the source text.
fn current_hashes() -> Result<String> {
    let mut out = String::new();
    for (name, path) in PATHS {
        let language = by_name(name).context("no adapter")?;
        let src = fs::read_to_string(fixture_dir().join(format!("{name}.txt")))?;
        let index = SymbolIndex::index_single_source(fixture_dir(), Path::new(path), &src)?;
        assert!(
            index.files_with_syntax_errors().is_empty(),
            "{name}: the fixture doesn't parse"
        );
        assert!(
            index.total_symbols() > 5,
            "{name}: the fixture has too few symbols"
        );
        for symbol in index.symbols() {
            let _ = writeln!(
                out,
                "{name}-{}\t{}\t{}\t{}\t{}\t{}",
                language.hash_rules(),
                symbol.fqn,
                symbol.kind,
                symbol.sig_hash,
                symbol.body_hash,
                symbol.text_hash
            );
        }
    }
    Ok(out)
}

/// If a change to an adapter or a grammar gives unchanged code another hash
/// under the same rules version, every repository that upgrades Ply gets
/// `E_SIGNATURE_DRIFT` on code that nobody touched. If it gives that code
/// another text hash, the next change to the rules reports the code as
/// `W_UNCLASSIFIED_DRIFT`, because a text hash is compared only then.
#[test]
fn hash_rules_version_rises_when_a_hash_changes() {
    let path = fixture_dir().join("hashes.txt");
    let current = current_hashes().unwrap();
    if std::env::var_os("PLY_RECORD_HASHES").is_some() {
        fs::write(&path, &current).unwrap();
    }
    let recorded = fs::read_to_string(&path).unwrap();
    let only_in = |a: &str, b: &str| -> Vec<String> {
        let other: Vec<&str> = b.lines().collect();
        a.lines()
            .filter(|line| !other.contains(line))
            .map(str::to_string)
            .collect()
    };
    assert!(
        recorded == current,
        "the names or hashes of unchanged code differ from `tests/hash_rules/hashes.txt`.\n\
         If you meant to change them, raise `hash_rules()` for each language listed, then record \
         the new hashes with `PLY_RECORD_HASHES=1 cargo test -p ply-ast --test hash_rules`.\n\
         recorded: {:#?}\ncurrent: {:#?}",
        only_in(&recorded, &current),
        only_in(&current, &recorded)
    );
}

/// A language without a fixture could change its hashes unnoticed.
#[test]
fn every_language_has_a_hash_fixture() {
    let mut languages: Vec<String> = supported_languages()
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let mut covered: Vec<String> = PATHS.iter().map(|(name, _)| name.to_string()).collect();
    languages.sort();
    covered.sort();
    assert_eq!(languages, covered);
    for (name, path) in PATHS {
        assert!(by_name(name).unwrap().owns(Path::new(path)), "{path}");
    }
}

/// The fixture for each language, with its name and the path to index it at.
fn fixtures() -> Result<Vec<(&'static str, &'static Path, String)>> {
    PATHS
        .iter()
        .map(|(name, path)| {
            let src = fs::read_to_string(fixture_dir().join(format!("{name}.txt")))?;
            Ok((*name, Path::new(*path), src))
        })
        .collect()
}

/// The byte ranges of the words in `src`: names, keywords, and numbers.
fn words(src: &str) -> Vec<Range<usize>> {
    let in_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut words = Vec::new();
    let mut start = None;
    for (at, c) in src.char_indices() {
        match (in_word(c), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                words.push(from..at);
                start = None;
            }
            _ => {}
        }
    }
    words
}

/// The byte ranges of the first and the last line of each block in braces that
/// spans lines. Deleting both leaves the code that was in the block.
fn blocks(src: &str) -> Vec<[Range<usize>; 2]> {
    let (mut blocks, mut open) = (Vec::new(), Vec::new());
    let mut start = 0;
    for line in src.split_inclusive('\n') {
        let end = start + line.len();
        if line.trim_end().ends_with('{') {
            open.push(start..end);
        } else if line.trim() == "}" {
            blocks.extend(open.pop().map(|header| [header, start..end]));
        }
        start = end;
    }
    blocks
}

/// Every version of `src` with one line deleted, one word changed or deleted,
/// or one block unwrapped, with the 1-based number of the edited line.
fn single_edits(src: &str) -> Vec<(usize, String)> {
    let mut edits = Vec::new();
    let mut start = 0;
    for (idx, line) in src.split_inclusive('\n').enumerate() {
        let end = start + line.len();
        edits.push((idx + 1, format!("{}{}", &src[..start], &src[end..])));
        start = end;
    }
    for word in words(src) {
        let line = src[..word.start].matches('\n').count() + 1;
        edits.push((line, format!("{}x{}", &src[..word.end], &src[word.end..])));
        edits.push((line, format!("{}{}", &src[..word.start], &src[word.end..])));
    }
    for [open, close] in blocks(src) {
        let line = src[..open.start].matches('\n').count() + 1;
        let inside = &src[open.end..close.start];
        let edited = format!("{}{inside}{}", &src[..open.start], &src[close.end..]);
        edits.push((line, edited));
    }
    edits
}

/// The symbols whose name is used once, by name.
fn by_unique_name(index: &SymbolIndex) -> HashMap<&str, &SymbolRecord> {
    let mut seen: HashMap<&str, Vec<&SymbolRecord>> = HashMap::new();
    for symbol in index.symbols() {
        seen.entry(&symbol.fqn).or_default().push(symbol);
    }
    seen.into_iter()
        .filter_map(|(name, symbols)| match symbols.as_slice() {
            [one] => Some((name, *one)),
            _ => None,
        })
        .collect()
}

/// After an upgrade that changes the hash rules, equal text hashes are the
/// only evidence that code didn't change, and `ply check` passes on them. An
/// edit that changes a symbol's hash and not its text hash would pass unseen.
/// A member's signature also depends on the header of its `impl` or class, and
/// a protobuf field's on the `oneof` around it. Both are outside the symbol's
/// own lines, so the test counts those edits.
#[test]
fn the_text_hash_changes_whenever_a_symbol_hash_does() {
    for (name, path, src) in fixtures().unwrap() {
        let index = |src: &str| SymbolIndex::index_single_source(fixture_dir(), path, src).unwrap();
        let base = index(&src);
        let before = by_unique_name(&base);
        let (mut changes, mut from_a_header) = (0, 0);
        for (line, edited) in single_edits(&src) {
            let edited_index = index(&edited);
            // Error recovery can read unchanged text in another way, which is
            // a question about the parser and not about the edit.
            if !edited_index.files_with_syntax_errors().is_empty() {
                continue;
            }
            for (fqn, after) in by_unique_name(&edited_index) {
                let Some(before) = before.get(fqn) else {
                    continue;
                };
                if (&before.sig_hash, &before.body_hash) == (&after.sig_hash, &after.body_hash) {
                    continue;
                }
                assert_ne!(
                    before.text_hash, after.text_hash,
                    "{name}: an edit on line {line} changes a hash of `{fqn}` and not its text hash"
                );
                changes += 1;
                if !(before.start_line..=before.end_line).contains(&line) {
                    from_a_header += 1;
                }
            }
        }
        assert!(changes > 20, "{name}: only {changes} edits changed a hash");
        let has_headers = !matches!(name, "go" | "sql");
        assert_eq!(
            from_a_header > 0,
            has_headers,
            "{name}: {from_a_header} edits outside a symbol's lines changed its hash"
        );
    }
}

/// Git rewrites line endings on checkout when `core.autocrlf` is set. If that
/// changed a text hash, one commit would pass on one machine and not on
/// another.
#[test]
fn the_text_hash_reads_crlf_as_lf() {
    for (name, path, src) in fixtures().unwrap() {
        let texts = |src: &str| -> Vec<(String, String)> {
            SymbolIndex::index_single_source(fixture_dir(), path, src)
                .unwrap()
                .symbols()
                .iter()
                .map(|s| (s.fqn.clone(), s.text_hash.clone()))
                .collect()
        };
        assert_eq!(texts(&src), texts(&src.replace('\n', "\r\n")), "{name}");
    }
}

/// The text hash is compared between builds whose rules about formatting
/// differ, so it can't leave anything out as formatting.
#[test]
fn the_text_hash_covers_comments_and_formatting() {
    let text = |src: &str| {
        let index =
            SymbolIndex::index_single_source(fixture_dir(), Path::new("src/a.rs"), src).unwrap();
        let symbol = &index.symbols()[0];
        (symbol.body_hash.clone(), symbol.text_hash.clone())
    };
    let base = text("fn f() { g(1) }");
    for formatted in ["fn f() { g( 1 ) }", "fn f() { /* why */ g(1) }"] {
        let edited = text(formatted);
        assert_eq!(base.0, edited.0, "{formatted}");
        assert_ne!(base.1, edited.1, "{formatted}");
    }
    assert_eq!(base, text("// Outside.\nfn f() { g(1) }\nfn h() {}"));
}
