//! The `schema`, `coverage`, and `drift` views (Step 2 of the spec).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ply_ast::{path_matches, Resolution, SymbolRecord};

use super::Query;
use super::{cell, code, file_key, render_query, table_header, table_row, Args, ViewContext};
use crate::lock::{resolve_anchor, resolved_evidence};
use crate::model::{AnchorKind, Evidence};
use crate::verify::STALE_REGION;

/// Container kinds in the schema view, with the member kind that each lists.
const SCHEMA_KINDS: &[(&str, &str)] = &[
    ("table", "column"),
    ("message", "field"),
    ("service", "rpc"),
];
const SCHEMA_EXTENSIONS: &[&str] = &["sql", "proto"];

fn in_paths(file: &Path, paths: &[&str]) -> bool {
    paths.is_empty() || paths.iter().any(|p| path_matches(file, p))
}

/// SQL tables with their columns, and Proto messages and services with their
/// fields and RPCs, one row per container.
pub(super) fn view_schema(query: &Query, cx: &ViewContext<'_>) -> Result<Vec<String>, String> {
    let args = Args::new(query, &["path"])?;
    let paths = args.strings("path")?;

    let schema_files = |s: &&SymbolRecord| {
        s.file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| SCHEMA_EXTENSIONS.contains(&e))
            && in_paths(&s.file, &paths)
    };
    let symbols: Vec<&SymbolRecord> = cx.syms.symbols().iter().filter(schema_files).collect();

    let mut containers: Vec<(&SymbolRecord, &str)> = symbols
        .iter()
        .filter_map(|s| {
            SCHEMA_KINDS
                .iter()
                .find(|(kind, _)| *kind == s.kind)
                .map(|(_, member)| (*s, *member))
        })
        .collect();
    if containers.is_empty() {
        return Err(format!(
            "`{}` matches no SQL table or Proto message or service",
            render_query(query)
        ));
    }
    containers.sort_by(|(a, _), (b, _)| {
        (file_key(&a.file), &a.fqn, &a.kind).cmp(&(file_key(&b.file), &b.fqn, &b.kind))
    });

    let mut out = table_header(&["Name", "Kind", "Members", "File"]);
    for (container, member_kind) in containers {
        let members: BTreeSet<&str> = symbols
            .iter()
            .filter(|s| {
                s.kind == member_kind
                    && s.file == container.file
                    && s.segments.len() == container.segments.len() + 1
                    && s.segments.starts_with(&container.segments)
            })
            .map(|s| s.short_name())
            .collect();
        let members = if members.is_empty() {
            "none".to_string()
        } else {
            members.into_iter().map(code).collect::<Vec<_>>().join(", ")
        };
        out.push(table_row(&[
            code(&container.fqn),
            cell(&container.kind),
            members,
            code(&file_key(&container.file)),
        ]));
    }
    Ok(out)
}

/// Each indexed source file under `path`, with the active docs that anchor it.
pub(super) fn view_coverage(query: &Query, cx: &ViewContext<'_>) -> Result<Vec<String>, String> {
    let args = Args::new(query, &["path"])?;
    let paths = args.strings("path")?;

    let mut files: BTreeMap<String, (usize, BTreeSet<&str>)> = BTreeMap::new();
    for s in cx.syms.symbols() {
        if in_paths(&s.file, &paths) {
            files.entry(file_key(&s.file)).or_default().0 += 1;
        }
    }
    if files.is_empty() {
        return Err(format!(
            "`{}` matches no indexed source file",
            render_query(query)
        ));
    }

    let inactive = cx.kg.effective_inactive_docs();
    for doc in cx.kg.sorted_docs() {
        if inactive.contains(doc.id.as_str()) {
            continue;
        }
        for anchor in &doc.anchors {
            match anchor.kind {
                AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table => {
                    if let Resolution::Unique(sym) = resolve_anchor(cx.syms, anchor) {
                        if let Some(entry) = files.get_mut(&file_key(&sym.file)) {
                            entry.1.insert(&doc.id);
                        }
                    }
                }
                AnchorKind::File => {
                    for (file, entry) in files.iter_mut() {
                        if path_matches(Path::new(file), &anchor.target) {
                            entry.1.insert(&doc.id);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let anchored = files.values().filter(|(_, docs)| !docs.is_empty()).count();
    let mut out = table_header(&["File", "Symbols", "Anchored by"]);
    for (file, (count, docs)) in &files {
        let docs = if docs.is_empty() {
            "none".to_string()
        } else {
            docs.iter().map(|d| code(d)).collect::<Vec<_>>().join(", ")
        };
        out.push(table_row(&[code(file), count.to_string(), docs]));
    }
    out.push(String::new());
    out.push(format!(
        "{anchored} of {} files have a doc that anchors them.",
        files.len()
    ));
    Ok(out)
}

/// Each doc under `path`, with its evidence tier and the diagnostics that
/// `ply check` attaches to it.
pub(super) fn view_drift(query: &Query, cx: &ViewContext<'_>) -> Result<Vec<String>, String> {
    let args = Args::new(query, &["path", "kind"])?;
    let paths = args.strings("path")?;
    let kinds = args.strings("kind")?;

    let docs: Vec<_> = cx
        .kg
        .sorted_docs()
        .into_iter()
        .filter(|d| in_paths(&d.path, &paths))
        .filter(|d| kinds.is_empty() || kinds.contains(&d.kind.as_str()))
        .collect();
    if docs.is_empty() {
        return Err(format!("`{}` matches no doc", render_query(query)));
    }

    let report = cx.report();
    let mut out = table_header(&["Doc", "Kind", "Authority", "Evidence", "Diagnostics"]);
    for doc in docs {
        let mut codes: BTreeMap<&str, usize> = BTreeMap::new();
        for diag in &report.diagnostics {
            // Left out, or a drift view that covers its own doc would list
            // its own staleness and never settle.
            if diag.doc.as_deref() == Some(doc.id.as_str()) && diag.code != STALE_REGION {
                *codes.entry(diag.code).or_default() += 1;
            }
        }
        let codes = if codes.is_empty() {
            "none".to_string()
        } else {
            codes
                .iter()
                .map(|(c, n)| {
                    if *n == 1 {
                        code(c)
                    } else {
                        format!("{} ({n})", code(c))
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let evidence = match resolved_evidence(cx.root, doc, cx.syms) {
            Evidence::Prose => "prose",
            Evidence::Anchored => "anchored",
            Evidence::Tested => "tested",
        };
        let authority = format!("{:?}", doc.authority).to_lowercase();
        out.push(table_row(&[
            code(&doc.id),
            cell(doc.kind.as_str()),
            cell(&authority),
            cell(evidence),
            codes,
        ]));
    }
    Ok(out)
}
