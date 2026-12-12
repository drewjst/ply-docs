//! Holds every adapter to the hash rules version that it declares.
//!
//! Each lock record names the rules that wrote its hashes, for example
//! `rust-1`. That name is worth something only if two builds that both say
//! `rust-1` compute the same names and hashes. `tests/hash_rules/` holds one
//! source file for each language, and `hashes.txt` records what the declared
//! version makes of it.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use ply_ast::lang::by_name;
use ply_ast::{supported_languages, SymbolIndex};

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
/// and both hashes.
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
                "{name}-{}\t{}\t{}\t{}\t{}",
                language.hash_rules(),
                symbol.fqn,
                symbol.kind,
                symbol.sig_hash,
                symbol.body_hash
            );
        }
    }
    Ok(out)
}

/// If a change to an adapter or a grammar gives unchanged code another hash
/// under the same rules version, every repository that upgrades Ply gets
/// `E_SIGNATURE_DRIFT` on code that nobody touched.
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
