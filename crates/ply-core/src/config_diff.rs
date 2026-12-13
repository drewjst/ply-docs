//! What a change to `ply.toml` stops checking.
//!
//! `ply check` reads the settings that the branch holds, so a branch that
//! lowers a `[drift]` severity or drops a root from `[project]` passes the
//! check that it weakened. `ply diff` compares those settings with the ones at
//! the base and reports each one that checks less. `ply ack` writes only the
//! lock, so it never clears one of these: a person decides.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use ply_ast::{count_source_files, path_matches};

use crate::config::{DriftConfig, PlyConfig};
use crate::graph::doc_files;
use crate::model::DocStatus;
use crate::parser::parse_document_str_with;
use crate::verify::{configured, Diagnostic, Severity};

/// A `[drift]` setting reports less than it does at the base.
pub const SETTING_WEAKENED: &str = "W_DRIFT_SETTING_WEAKENED";
/// A doc or code root at the base is no longer read.
pub const ROOT_REMOVED: &str = "W_ROOT_REMOVED";
/// A `[sources]` path rule makes docs unlocked or inactive compared to the base.
pub const SOURCE_RULE_WEAKENED: &str = "W_SOURCE_RULE_WEAKENED";
/// The `ply.toml` at the base can't be read or doesn't parse, so nothing was
/// compared.
pub const CONFIG_NOT_COMPARED: &str = "W_CONFIG_NOT_COMPARED";

const CONFIG_PATH: &str = "ply.toml";
const HELP: &str =
    "confirm that checking less is intended, or restore the setting; `ply ack` doesn't clear this";

/// True for the codes that this module reports. They are about what Ply
/// checks and not about one doc, so no `ply ack` clears them, and the
/// `binding` gate fails on each.
pub fn is_config_code(code: &str) -> bool {
    matches!(
        code,
        SETTING_WEAKENED | ROOT_REMOVED | SOURCE_RULE_WEAKENED | CONFIG_NOT_COMPARED
    )
}

fn warning(code: &'static str, message: String, help: &str) -> Diagnostic {
    Diagnostic {
        severity: Severity::Warning,
        code,
        message,
        path: CONFIG_PATH.to_string(),
        line: 0,
        help: Some(help.to_string()),
        doc: None,
        anchor: None,
    }
}

/// Reports that the `ply.toml` at the base can't be compared, and why.
pub fn config_not_compared(reason: &str) -> Diagnostic {
    warning(
        CONFIG_NOT_COMPARED,
        format!("Ply can't tell whether this change weakens `ply.toml`: {reason}"),
        "compare the two versions of `ply.toml` by hand; `ply ack` doesn't clear this",
    )
}

/// Every setting of `head` that checks less than the same setting of `base`:
/// each lower `[drift]` severity, then each doc and code root that `head` no
/// longer reads. Both are compared by what they do, so a key that moves
/// between its default and the same value spelled out isn't a change.
///
/// `added` says whether the branch adds the doc at a repository-relative path.
/// The base checked nothing in such a doc, so no path rule weakens it.
pub fn weakened_settings(
    repo_root: &Path,
    base: &PlyConfig,
    head: &PlyConfig,
    added: &dyn Fn(&Path) -> bool,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();

    // No `..`: a new `[drift]` key doesn't compile until it's compared here.
    let DriftConfig {
        broken_anchor,
        signature_drift,
        body_drift,
        advisory_body_drift,
        file_drift,
    } = &base.drift;
    for (key, before, after) in [
        ("broken_anchor", broken_anchor, &head.drift.broken_anchor),
        (
            "signature_drift",
            signature_drift,
            &head.drift.signature_drift,
        ),
        ("body_drift", body_drift, &head.drift.body_drift),
        (
            "advisory_body_drift",
            advisory_body_drift,
            &head.drift.advisory_body_drift,
        ),
        ("file_drift", file_drift, &head.drift.file_drift),
    ] {
        let (before, after) = (configured(before), configured(after));
        if strength(after) < strength(before) {
            out.push(warning(
                SETTING_WEAKENED,
                format!(
                    "`{key}` in `[drift]` is `{}`, and it was `{}` at the base",
                    level_name(after),
                    level_name(before)
                ),
                HELP,
            ));
        }
    }

    // An error leaves the count unknown, which never equals a known one, so the
    // root is reported.
    let docs = |roots: &[String]| {
        let files = doc_files(repo_root, roots).ok()?;
        Some(files.into_iter().collect::<BTreeSet<_>>().len())
    };
    let (before, after) = (base.doc_roots(repo_root), head.doc_roots(repo_root));
    for root in dropped_roots(&before, &after, docs) {
        out.push(warning(
            ROOT_REMOVED,
            format!("doc root `{root}` is no longer read, so `ply check` skips docs in it"),
            HELP,
        ));
    }
    let code = |roots: &[String]| Some(count_source_files(repo_root, roots));
    for root in dropped_roots(&base.project.code, &head.project.code, code) {
        out.push(warning(
            ROOT_REMOVED,
            format!("code root `{root}` is no longer read, so `ply check` doesn't index all of the code in it"),
            HELP,
        ));
    }

    let base_rules = base.sources.doc_rules(repo_root);
    let head_rules = head.sources.doc_rules(repo_root);
    if base_rules != head_rules {
        out.extend(weakened_source_rules(
            repo_root,
            &after,
            &base_rules,
            &head_rules,
            added,
        ));
    }

    out
}

/// Reports `[sources]` rule changes that make active docs inactive or make
/// locked active docs unlocked under `head`'s doc roots. Skips docs that the
/// branch adds, which were neither active nor locked at the base. Fails closed when doc
/// folders or files cannot be read so an unreadable change cannot pass quietly.
fn weakened_source_rules(
    repo_root: &Path,
    head_doc_roots: &[String],
    base_rules: &crate::sources::DocRules,
    head_rules: &crate::sources::DocRules,
    added: &dyn Fn(&Path) -> bool,
) -> Vec<Diagnostic> {
    let Ok(files) = doc_files(repo_root, head_doc_roots) else {
        return vec![warning(
            SOURCE_RULE_WEAKENED,
            "`[sources]` rules changed, and Ply couldn't read the doc folders to check whether any doc became unlocked or inactive".to_string(),
            HELP,
        )];
    };

    let unique: BTreeSet<_> = files.into_iter().collect();
    // Map rule glob -> (newly inactivated docs, newly unlocked docs).
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();

    for abs_path in unique {
        let rel_path = abs_path.strip_prefix(repo_root).unwrap_or(&abs_path);
        let before_rule = base_rules.matching(rel_path);
        let after_rule = head_rules.matching(rel_path);
        if before_rule == after_rule || added(rel_path) {
            continue;
        }
        let parsed = fs::read_to_string(&abs_path).ok().and_then(|raw| {
            let b = parse_document_str_with(rel_path, &raw, base_rules).ok()?;
            let h = parse_document_str_with(rel_path, &raw, head_rules).ok()?;
            Some((b, h))
        });

        match parsed {
            Some((base_doc, head_doc)) => {
                let rule_name = head_doc.rule.as_deref().unwrap_or("[sources]").to_string();
                if !base_doc.is_inactive() && head_doc.is_inactive() {
                    counts.entry(rule_name).or_default().0 += 1;
                } else if !base_doc.is_inactive() && base_doc.locked && !head_doc.locked {
                    counts.entry(rule_name).or_default().1 += 1;
                }
            }
            None => {
                // Fail closed when the file itself can't be read or parsed:
                // inspect the rule flags directly so a broken file under a
                // weakening rule doesn't hide the rule change.
                let rule_name = after_rule
                    .map_or("[sources]", |r| r.path.as_str())
                    .to_string();
                let base_inactive = before_rule
                    .and_then(|r| r.status)
                    .is_some_and(DocStatus::is_inactive);
                let head_inactive = after_rule
                    .and_then(|r| r.status)
                    .is_some_and(DocStatus::is_inactive);
                let base_locked = before_rule.and_then(|r| r.lock).unwrap_or(true);
                let head_locked = after_rule.and_then(|r| r.lock).unwrap_or(true);
                if !base_inactive && head_inactive {
                    counts.entry(rule_name).or_default().0 += 1;
                } else if !base_inactive && base_locked && !head_locked {
                    counts.entry(rule_name).or_default().1 += 1;
                }
            }
        }
    }

    let plural = |n: usize| {
        if n == 1 {
            "1 doc".to_string()
        } else {
            format!("{n} docs")
        }
    };
    let mut out = Vec::new();
    for (rule, (inactivated, unlocked)) in counts {
        if inactivated > 0 {
            out.push(warning(
                SOURCE_RULE_WEAKENED,
                format!(
                    "path rule `{rule}` marks {} inactive, so `ply check` skips {} anchors",
                    plural(inactivated),
                    if inactivated == 1 { "its" } else { "their" }
                ),
                HELP,
            ));
        }
        if unlocked > 0 {
            out.push(warning(
                SOURCE_RULE_WEAKENED,
                format!(
                    "path rule `{rule}` sets `lock = false` on {}, so `ply check` no longer tracks drift on {}",
                    plural(unlocked),
                    if unlocked == 1 { "it" } else { "them" }
                ),
                HELP,
            ));
        }
    }
    out
}

/// How much a severity reports; `None` is a setting that is `off`.
fn strength(severity: Option<Severity>) -> u8 {
    match severity {
        Some(Severity::Error) => 3,
        Some(Severity::Warning) => 2,
        Some(Severity::Note) => 1,
        None => 0,
    }
}

fn level_name(severity: Option<Severity>) -> &'static str {
    match severity {
        Some(Severity::Error) => "error",
        Some(Severity::Warning) => "warn",
        Some(Severity::Note) => "note",
        None => "off",
    }
}

/// The roots of `before` that `after` no longer reads, each once. `count` is
/// how many files Ply reads under a list of roots.
///
/// A root that holds no file was never checked: the default roots are a guess,
/// so a first `ply.toml` that leaves one out isn't weaker. A root that another
/// root contains can still go unread, because Ply skips folders such as
/// `vendor`, nested checkouts, and linked folders unless a root names them.
fn dropped_roots(
    before: &[String],
    after: &[String],
    count: impl Fn(&[String]) -> Option<usize>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for root in before.iter().map(|r| plain_root(r)) {
        let contained = after
            .iter()
            .any(|a| path_matches(Path::new(&root), &plain_root(a)));
        let unread = if contained {
            let with_root = [after, std::slice::from_ref(&root)].concat();
            count(&with_root) != count(after)
        } else {
            count(std::slice::from_ref(&root)) != Some(0)
        };
        if unread && !out.contains(&root) {
            out.push(root);
        }
    }
    out
}

/// `root` without the spellings that name the same folder: `./docs/` is
/// `docs`, and an empty root is the repository, `.`.
pub(crate) fn plain_root(root: &str) -> String {
    let root = root.replace('\\', "/");
    let mut root = root.trim_end_matches('/');
    while let Some(rest) = root.strip_prefix("./") {
        root = rest;
    }
    if root.is_empty() { "." } else { root }.to_string()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn cfg(raw: &str) -> PlyConfig {
        PlyConfig::parse(raw).unwrap()
    }

    fn repo(name: &str, files: &[&str]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("ply-config-diff-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for file in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        root
    }

    fn messages(root: &Path, base: &str, head: &str) -> Vec<String> {
        weakened_settings(root, &cfg(base), &cfg(head), &|_| false)
            .into_iter()
            .map(|d| d.message)
            .collect()
    }

    /// Each `[drift]` key is a separate way to silence a check, so lowering
    /// any one of them must be reported, down to `off`. Raising one, or
    /// spelling the same level another way, checks no less and must not add
    /// an item that nobody can clear.
    #[test]
    fn every_lowered_drift_setting_is_reported_and_no_other_change_is() {
        let root = repo("levels", &[]);
        for (key, default) in [
            ("broken_anchor", "error"),
            ("signature_drift", "error"),
            ("body_drift", "warn"),
            ("advisory_body_drift", "note"),
            ("file_drift", "warn"),
        ] {
            let set = |level: &str| format!("[drift]\n{key} = \"{level}\"\n");
            // An absent key is its default, so silencing it is still a change.
            assert_eq!(
                messages(&root, "", &set("off")),
                [format!(
                    "`{key}` in `[drift]` is `off`, and it was `{default}` at the base"
                )]
            );
            let levels = ["off", "note", "warn", "error"];
            for (b, before) in levels.iter().enumerate() {
                for (a, after) in levels.iter().enumerate() {
                    let found = messages(&root, &set(before), &set(after));
                    assert_eq!(
                        found.len(),
                        usize::from(a < b),
                        "{key}: {before} -> {after}"
                    );
                }
            }
            assert!(messages(&root, &set("ignore"), &set("none")).is_empty());
            assert!(messages(&root, "", &set(default)).is_empty());
        }
    }

    /// Nothing under a dropped root is checked, so a branch could move a rule
    /// out of reach by editing one list. A root that another root contains is
    /// still read, and a folder with nothing to read never was.
    #[test]
    fn a_dropped_root_is_reported_only_when_it_leaves_something_unread() {
        let root = repo(
            "roots",
            &[
                "docs/a.md",
                "design/b.md",
                "src/lib.rs",
                "tools/run.py",
                "packages/README.md",
            ],
        );
        let project =
            |docs: &str, code: &str| format!("[project]\ndocs = [{docs}]\ncode = [{code}]\n");
        let both = project("\"docs\", \"design\"", "\"src\", \"tools\"");

        let found = messages(&root, &both, &project("\"docs\"", "\"src\""));
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("doc root `design`"), "{found:?}");
        assert!(found[1].contains("code root `tools`"), "{found:?}");
        // A narrower root leaves the rest of the wider one unread.
        let found = messages(&root, &project("\".\"", "\".\""), &both);
        assert_eq!(found.len(), 2, "{found:?}");

        for head in [
            project("\".\"", "\".\""),
            project("\"./docs/\", \"design/\"", "\"./src\", \"tools/\""),
        ] {
            assert!(messages(&root, &both, &head).is_empty(), "{head}");
        }
        // Adopting a `ply.toml`: the defaults name `rfcs` and `crates`, which
        // don't exist, and `packages`, which holds no source file.
        let first = project("\"docs\"", "\"src\"");
        assert!(messages(&root, "", &first).is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Ply skips some folders unless a root names them, and a root that it
    /// can't walk reads nothing. A remaining root whose path contains the
    /// dropped one therefore doesn't show that the files are still read.
    #[test]
    fn a_root_that_only_looks_contained_is_reported_when_its_files_go_unread() {
        let root = repo(
            "skipped",
            &[
                "docs/a.md",
                "docs/target/rule.md",
                "docs/sub/b.md",
                "src/lib.rs",
                "src/sub/c.rs",
                "src/vendor/dep.rs",
                "src/nested/.git",
                "src/nested/d.rs",
                "tools/run.py",
                "assets/logo.txt",
            ],
        );
        let docs = |roots: &str| format!("[project]\ndocs = [{roots}]\ncode = [\"src\"]\n");
        let code = |roots: &str| format!("[project]\ndocs = [\"docs\"]\ncode = [{roots}]\n");
        for (base, head, dropped) in [
            (code("'src', 'src/vendor'"), code("'src'"), "src/vendor"),
            (code("'src', 'src/nested'"), code("'src'"), "src/nested"),
            (docs("'docs', 'docs/target'"), docs("'docs'"), "docs/target"),
            // Neither is a folder inside the repository, so neither reads it.
            (code("'src', 'tools'"), code("'src', '/'"), "tools"),
            (code("'src', 'tools'"), code(r"'src', '\\'"), "tools"),
        ] {
            let found = messages(&root, &base, &head);
            assert_eq!(found.len(), 1, "{head}: {found:?}");
            assert!(found[0].contains(&format!("`{dropped}`")), "{found:?}");
        }
        for (base, head) in [
            (code("'src', 'src/sub'"), code("'src'")),
            (docs("'docs', 'docs/sub'"), docs("'docs'")),
            // It holds no doc, so dropping it leaves nothing unread.
            (docs("'docs', 'assets'"), docs("'docs'")),
        ] {
            let found = messages(&root, &base, &head);
            assert!(found.is_empty(), "{head}: {found:?}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    /// A `[sources]` preset adds a doc root that `docs` doesn't list, so
    /// turning the preset off takes those docs out of the check too.
    #[test]
    fn turning_off_a_preset_is_reported_when_its_docs_go_unread() {
        let root = repo("preset", &["docs/a.md", "openspec/specs/pay/spec.md"]);
        let off = "[sources]\npresets = []\n";
        let found = messages(&root, "", off);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("doc root `openspec`"), "{found:?}");
        assert!(messages(&root, off, "").is_empty());

        // A `docs` list is exact, so a first one that leaves the folder out
        // does the same.
        let listed = "[project]\ndocs = [\"docs\"]\n";
        let found = messages(&root, "", listed);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("doc root `openspec`"), "{found:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    /// A preset's rules count only for the folders that the repository has. Read
    /// without them, a branch that turns a preset on would archive docs with no
    /// finding, and one that writes the same rule out would get a false one.
    #[test]
    fn a_presets_rules_are_compared_as_the_repository_has_them() {
        let root = repo("preset-rules", &["openspec/changes/archive/x/proposal.md"]);
        let on = "[project]\ndocs = [\"openspec\"]\n";
        let off = format!("{on}[sources]\npresets = []\n");
        let found = messages(&root, &off, on);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("`openspec/changes/archive/**` marks 1 doc inactive"),
            "{found:?}"
        );

        let written_out =
            format!("{off}[[sources.rules]]\npath = \"openspec/**\"\nstatus = \"archived\"\n");
        let found = messages(&root, on, &written_out);
        fs::remove_dir_all(&root).unwrap();
        assert!(found.is_empty(), "{found:?}");
    }

    /// Ply can't count the docs under a root that it refuses to read. Taking
    /// that for an empty root would let the change through without a word.
    #[cfg(unix)]
    #[test]
    fn a_dropped_doc_root_that_cannot_be_read_is_reported() {
        let root = repo("unreadable", &["docs/a.md"]);
        let outside = repo("unreadable-target", &["b.md"]);
        std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
        let both = "[project]\ndocs = [\"docs\", \"linked\"]\n";
        let found = messages(&root, both, "[project]\ndocs = [\"docs\"]\n");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&outside).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("doc root `linked`"), "{found:?}");
    }

    /// Adding a `[[sources.rules]]` entry that unlocks or retires advisory docs
    /// weakens what `ply check` checks, so `ply diff` must report it as a
    /// non-ackable config warning. Rules that leave docs active and locked, or
    /// that match only binding docs (which refuse path-rule retirement and
    /// unlocking), must not produce noise.
    #[test]
    fn weakening_source_rules_are_reported_and_strengthening_ones_are_not() {
        let root = repo("source-rules", &[]);
        fs::create_dir_all(root.join("docs/specs")).unwrap();
        fs::create_dir_all(root.join("docs/invariants")).unwrap();
        fs::write(root.join("docs/specs/pay.md"), "# Pay\n\n[[sym:charge]]\n").unwrap();
        fs::write(
            root.join("docs/specs/explicit.md"),
            "---\nstatus: active\n---\n# Explicit\n",
        )
        .unwrap();
        fs::write(
            root.join("docs/invariants/rule.md"),
            "---\nid: inv/rule\nkind: invariant\n---\n# Rule\n",
        )
        .unwrap();

        let unlock_all = "[[sources.rules]]\npath = \"docs/**\"\nlock = false\n";
        let found = weakened_settings(&root, &cfg(""), &cfg(unlock_all), &|_| false);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, SOURCE_RULE_WEAKENED);
        assert!(
            found[0].message.contains("`docs/**`"),
            "{}",
            found[0].message
        );
        assert!(found[0].message.contains("2 docs"), "{}", found[0].message);

        // A doc that the branch adds was never locked, and the rule still
        // weakens the one that the base has.
        let added = |path: &Path| path.ends_with("pay.md");
        let found = weakened_settings(&root, &cfg(""), &cfg(unlock_all), &added);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("1 doc,"), "{}", found[0].message);

        // Removing the unlock rule strengthens checking, so no warning.
        assert!(weakened_settings(&root, &cfg(unlock_all), &cfg(""), &|_| false).is_empty());

        let archive_specs = "[[sources.rules]]\npath = \"docs/specs/**\"\nstatus = \"archived\"\n";
        let found = weakened_settings(&root, &cfg(""), &cfg(archive_specs), &|_| false);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, SOURCE_RULE_WEAKENED);
        // `explicit.md` sets `status: active` in frontmatter, so only `pay.md` becomes inactive.
        assert!(found[0].message.contains("1 doc"), "{}", found[0].message);

        // A rule targeting only binding docs cannot unlock or retire them, so
        // nothing became weaker.
        let hit_binding =
            "[[sources.rules]]\npath = \"docs/invariants/**\"\nstatus = \"archived\"\nlock = false\n";
        assert!(weakened_settings(&root, &cfg(""), &cfg(hit_binding), &|_| false).is_empty());

        // A rule that matches no docs leaves nothing unchecked.
        let no_match = "[[sources.rules]]\npath = \"notes/**\"\nlock = false\n";
        assert!(weakened_settings(&root, &cfg(""), &cfg(no_match), &|_| false).is_empty());

        // Changing kind without unlocking or retiring does not weaken checking.
        let kind_only = "[[sources.rules]]\npath = \"docs/specs/**\"\nkind = \"runbook\"\n";
        assert!(weakened_settings(&root, &cfg(""), &cfg(kind_only), &|_| false).is_empty());

        fs::remove_dir_all(&root).unwrap();
    }
}
