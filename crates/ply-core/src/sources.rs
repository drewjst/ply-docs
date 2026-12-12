//! Doc-source path rules: an ordered table in `ply.toml` that sets a doc's
//! kind, status, and locking from its path, for docs that carry no frontmatter.
//!
//! A tool such as OpenSpec says what a file is by the folder it sits in: a
//! living spec, an in-flight change, or an archived change. A rule maps such a
//! folder to the fields that frontmatter would set. Frontmatter still wins
//! field by field. No rule can make a doc binding (ADR-002, decision 6), and
//! none can unlock or retire a binding doc.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::{Authority, DocKind, DocStatus};

/// The `[sources]` table of `ply.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcesConfig {
    /// Built-in rule sets, tested after `rules`, in this order.
    #[serde(default = "default_presets")]
    pub presets: Vec<Preset>,
    /// The repository's own rules, tested first, in file order.
    #[serde(default)]
    pub rules: Vec<DocRule>,
}

impl Default for SourcesConfig {
    fn default() -> Self {
        Self {
            presets: default_presets(),
            rules: Vec::new(),
        }
    }
}

fn default_presets() -> Vec<Preset> {
    vec![Preset::OpenSpec]
}

impl SourcesConfig {
    /// Every rule in match order: the repository's rules, then each preset's.
    pub fn doc_rules(&self) -> DocRules {
        let mut rules = self.rules.clone();
        for preset in &self.presets {
            rules.extend(preset.rules());
        }
        DocRules { rules }
    }
}

/// A built-in rule set for another tool's doc layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    /// OpenSpec: `openspec/specs/` holds living specs, `openspec/changes/`
    /// holds in-flight changes, and `openspec/changes/archive/` holds changes
    /// that shipped.
    OpenSpec,
}

impl Preset {
    /// The doc root that this preset's rules match under.
    pub fn root(self) -> &'static str {
        match self {
            Preset::OpenSpec => "openspec",
        }
    }

    /// Folders whose presence adds [`Preset::root`] to the doc roots.
    pub fn markers(self) -> &'static [&'static str] {
        match self {
            Preset::OpenSpec => &["openspec/specs", "openspec/changes"],
        }
    }

    /// The preset's rules, in match order. No rule names `proposal.md`,
    /// `design.md`, or `tasks.md`, because an OpenSpec custom schema can
    /// rename them. Folder positions are the same in every schema.
    pub fn rules(self) -> Vec<DocRule> {
        match self {
            Preset::OpenSpec => vec![
                DocRule {
                    path: "openspec/changes/archive/**".to_string(),
                    kind: None,
                    status: Some(DocStatus::Archived),
                    lock: None,
                },
                DocRule {
                    path: "openspec/changes/**".to_string(),
                    kind: None,
                    status: Some(DocStatus::Proposed),
                    lock: Some(false),
                },
                DocRule {
                    path: "openspec/specs/**/spec.md".to_string(),
                    kind: Some(DocKind::Spec),
                    status: Some(DocStatus::Active),
                    lock: None,
                },
            ],
        }
    }
}

/// One validated rule. Build one from `ply.toml`, where validation rejects a
/// rule that sets `authority` or a binding kind, or whose glob the matcher
/// can't honor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawDocRule")]
pub struct DocRule {
    /// A glob over the repository-relative path, with `/` separators.
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<DocKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<DocStatus>,
    /// `Some(false)` leaves the anchors of every matching doc out of the lock.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock: Option<bool>,
}

/// A rule as written. `authority` is read only so that a rule that sets it
/// fails with an error that explains why, instead of serde's generic
/// "unknown field".
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDocRule {
    path: String,
    kind: Option<DocKind>,
    status: Option<DocStatus>,
    lock: Option<bool>,
    authority: Option<Authority>,
}

impl TryFrom<RawDocRule> for DocRule {
    type Error = String;

    fn try_from(raw: RawDocRule) -> Result<Self, Self::Error> {
        let path = raw.path;
        if let Some(authority) = raw.authority {
            let value = format!("{authority:?}").to_lowercase();
            return Err(format!(
                "rule `{path}` sets `authority = \"{value}\"`, and a rule cannot set authority: \
                 binding authority is declared in a doc's own frontmatter (ADR-002, decision 6), \
                 and every other authority follows from the doc's kind"
            ));
        }
        if let Some(kind) = raw.kind {
            if kind.default_authority() == Authority::Binding {
                let kind = kind.as_str();
                return Err(format!(
                    "rule `{path}` sets kind `{kind}`, which is binding by default, and a rule \
                     cannot make a doc binding (ADR-002, decision 6); declare `kind: {kind}` in \
                     the doc's frontmatter instead"
                ));
            }
        }
        validate_glob(&path).map_err(|why| format!("rule `{path}`: {why}"))?;
        Ok(DocRule {
            path,
            kind: raw.kind,
            status: raw.status,
            lock: raw.lock,
        })
    }
}

/// The rules in match order. The first rule whose glob matches a doc decides
/// every field that it sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocRules {
    rules: Vec<DocRule>,
}

impl DocRules {
    /// No rules: every doc parses as it did before rules existed.
    pub fn none() -> Self {
        Self::default()
    }

    /// The first rule that matches `rel_path`, a path relative to the
    /// repository root.
    pub fn matching(&self, rel_path: &Path) -> Option<&DocRule> {
        let path = rel_path.to_string_lossy().replace('\\', "/");
        let mut path = path.as_str();
        while let Some(rest) = path.strip_prefix("./") {
            path = rest;
        }
        self.rules.iter().find(|r| glob_matches(&r.path, path))
    }
}

/// Maximum byte length of a `[sources]` path glob in `ply.toml`.
const MAX_GLOB_LEN: usize = 512;

/// Rejects a glob that the matcher would read differently from its author:
/// absolute paths and `..` can never match a repository-relative path, and the
/// matcher has no character classes (`[`) or alternation (`{`).
fn validate_glob(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() {
        return Err("the path glob is empty".to_string());
    }
    if pattern.len() > MAX_GLOB_LEN {
        return Err(format!("the path glob is longer than {MAX_GLOB_LEN} bytes"));
    }
    if pattern.starts_with('/') || pattern.contains('\\') || pattern.contains(':') {
        return Err(
            "the path glob must be relative to the repository root and use `/` separators"
                .to_string(),
        );
    }
    if let Some(ch) = pattern.chars().find(|c| matches!(c, '[' | ']' | '{' | '}')) {
        return Err(format!(
            "`{ch}` is not supported; a path glob may use `*`, `?`, and `**` only"
        ));
    }
    for segment in pattern.split('/') {
        match segment {
            "" => return Err("the path glob has an empty segment".to_string()),
            "." | ".." => {
                return Err(format!(
                    "the path glob contains `{segment}`; write the path from the repository root"
                ))
            }
            _ => {}
        }
    }
    Ok(())
}

/// Matches a `/`-separated path against a glob. `*` matches any run of
/// characters inside one segment, `?` matches one character, and `**` as a
/// whole segment matches zero or more segments.
///
/// Runs in worst-case polynomial time with no recursive backtracking, so
/// patterns with many `*` or `**` wildcards cannot stall config evaluation.
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let pat: Vec<&str> = pattern.split('/').collect();
    let segs: Vec<&str> = path.split('/').collect();
    match_segments(&pat, &segs)
}

fn match_segments(pat: &[&str], path: &[&str]) -> bool {
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_si: usize = 0;

    while si < path.len() {
        if pi < pat.len() && pat[pi] == "**" {
            while pi < pat.len() && pat[pi] == "**" {
                star_pi = Some(pi);
                pi += 1;
            }
            star_si = si;
        } else if pi < pat.len() && segment_matches(pat[pi], path[si]) {
            pi += 1;
            si += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == "**" {
        pi += 1;
    }
    pi == pat.len()
}

fn segment_matches(pat: &str, seg: &str) -> bool {
    let pat: Vec<char> = pat.chars().collect();
    let seg: Vec<char> = seg.chars().collect();
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_si: usize = 0;

    while si < seg.len() {
        if pi < pat.len() && pat[pi] == '*' {
            while pi < pat.len() && pat[pi] == '*' {
                star_pi = Some(pi);
                pi += 1;
            }
            star_si = si;
        } else if pi < pat.len() && (pat[pi] == '?' || pat[pi] == seg[si]) {
            pi += 1;
            si += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A glob that leaked across `/`, or a `**` that needed at least one
    /// segment, would put a living spec under the in-flight rule or miss
    /// `openspec/specs/auth/spec.md` entirely.
    #[test]
    fn glob_matches_whole_segments() {
        assert!(glob_matches(
            "openspec/changes/**",
            "openspec/changes/a/proposal.md"
        ));
        assert!(glob_matches(
            "openspec/specs/**/spec.md",
            "openspec/specs/auth/spec.md"
        ));
        assert!(glob_matches(
            "openspec/specs/**/spec.md",
            "openspec/specs/billing/invoices/spec.md"
        ));
        assert!(glob_matches("**/spec.md", "spec.md"));
        assert!(glob_matches("notes/*.md", "notes/a.md"));
        assert!(glob_matches("notes/?.md", "notes/a.md"));
        assert!(!glob_matches("notes/?.md", "notes/ab.md"));
        assert!(!glob_matches("notes/*.md", "notes/sub/a.md"));
        assert!(!glob_matches(
            "openspec/specs/**/spec.md",
            "openspec/specs/auth/design.md"
        ));
        assert!(!glob_matches(
            "openspec/changes/**",
            "docs/openspec/changes/a.md"
        ));
        assert!(!glob_matches(
            "openspec/changes/**",
            "openspec/changesets/a.md"
        ));
        assert!(!glob_matches(
            "Openspec/changes/**",
            "openspec/changes/a.md"
        ));

        for bad in [
            "",
            "/abs/**",
            "../up/**",
            "a/./b",
            "a//b",
            "a/[ab].md",
            "a/{x,y}.md",
        ] {
            assert!(validate_glob(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(validate_glob("openspec/changes/archive/**").is_ok());
        assert!(validate_glob(&"a".repeat(MAX_GLOB_LEN)).is_ok());
        assert!(validate_glob(&"a".repeat(MAX_GLOB_LEN + 1)).is_err());

        // Consecutive wildcards collapse cleanly without backtracking blowups.
        assert!(glob_matches("**/**/a/**/**/b", "x/a/y/z/b"));
        assert!(!glob_matches("**/**/a/**/**/b", "x/a/y/z/c"));
        assert!(glob_matches("a***b**c", "axxxbyyyc"));
        assert!(!glob_matches("a***b**c", "axxxbyyyd"));
    }

    #[test]
    fn repository_rules_come_before_preset_rules() {
        let cfg: SourcesConfig =
            toml::from_str("[[rules]]\npath = \"openspec/changes/keep/**\"\nstatus = \"active\"\n")
                .unwrap();
        let rules = cfg.doc_rules();
        let rule = |p: &str| rules.matching(Path::new(p)).map(|r| r.path.as_str());
        assert_eq!(
            rule("openspec/changes/keep/proposal.md"),
            Some("openspec/changes/keep/**")
        );
        assert_eq!(
            rule("openspec/changes/archive/2025-01-01-x/proposal.md"),
            Some("openspec/changes/archive/**")
        );
        assert_eq!(
            rule("openspec/changes/x/tasks.md"),
            Some("openspec/changes/**")
        );
        assert_eq!(
            rule("./openspec/specs/a/spec.md"),
            Some("openspec/specs/**/spec.md")
        );
        assert_eq!(rule("docs/guide.md"), None);

        let off: SourcesConfig = toml::from_str("presets = []\n").unwrap();
        assert_eq!(
            off.doc_rules()
                .matching(Path::new("openspec/changes/x/tasks.md")),
            None
        );
    }

    #[test]
    fn unknown_keys_and_presets_fail_to_load() {
        let typo =
            toml::from_str::<SourcesConfig>("[[rules]]\npath = \"a/**\"\nstauts = \"archived\"\n")
                .unwrap_err()
                .to_string();
        assert!(typo.contains("stauts"), "{typo}");

        let preset = toml::from_str::<SourcesConfig>("presets = [\"nope\"]\n")
            .unwrap_err()
            .to_string();
        assert!(preset.contains("openspec"), "{preset}");
    }
}

/// End-to-end tests on small repositories: `ply.toml`, discovery, parsing,
/// the lock, and the check, as `ply check` and `ply ack` run them.
#[cfg(test)]
mod repo_tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use ply_ast::SymbolIndex;

    use crate::config::PlyConfig;
    use crate::graph::KnowledgeGraph;
    use crate::lock::{build_lock, build_scoped_lock, Lock, LockState};
    use crate::model::{Authority, DocKind, DocStatus};
    use crate::parser::{parse_document_str, parse_document_str_with};
    use crate::verify::{verify, Report};

    use super::SourcesConfig;

    const CODE: &str = "pub fn charge(amount: u64) -> u64 { amount }\n";

    struct Repo {
        root: PathBuf,
    }

    impl Repo {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("ply-sources-{name}-{}", std::process::id()));
            if root.exists() {
                fs::remove_dir_all(&root).unwrap();
            }
            fs::create_dir_all(&root).unwrap();
            let repo = Repo { root };
            repo.write("src/lib.rs", CODE);
            repo
        }

        fn write(&self, rel: &str, text: &str) {
            let path = self.root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn rename(&self, from: &str, to: &str) {
            let to = self.root.join(to);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::rename(self.root.join(from), to).unwrap();
        }

        fn cfg(&self) -> PlyConfig {
            PlyConfig::load_or_default(&self.root).unwrap()
        }

        fn graph(&self, cfg: &PlyConfig) -> KnowledgeGraph {
            KnowledgeGraph::build_from_repo(&self.root, cfg).unwrap()
        }

        fn syms(&self, cfg: &PlyConfig) -> SymbolIndex {
            SymbolIndex::build_from_repo(&self.root, &cfg.project.code).unwrap()
        }

        fn lock(&self, cfg: &PlyConfig) -> Lock {
            build_lock(&self.root, &self.graph(cfg), &self.syms(cfg))
        }

        fn check(&self, cfg: &PlyConfig, lock: &LockState) -> Report {
            verify(&self.root, &self.graph(cfg), &self.syms(cfg), lock, cfg)
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// The same config with the OpenSpec preset off, which is how Ply read
    /// every doc before path rules existed.
    fn without_rules(cfg: &PlyConfig) -> PlyConfig {
        let mut off = cfg.clone();
        off.sources.presets.clear();
        off
    }

    fn codes(report: &Report) -> Vec<&'static str> {
        report.diagnostics.iter().map(|d| d.code).collect()
    }

    /// An archived change is history. Read as active, it reaches agents as
    /// current guidance and its anchors are locked as if it still held.
    #[test]
    fn archived_openspec_change_parses_as_inactive() {
        let path = Path::new("openspec/changes/archive/2025-01-01-add-refunds/proposal.md");
        let raw = "# Add refunds\n\n## Why\n\nCustomers ask for refunds.\n";

        let before = parse_document_str(path, raw).unwrap();
        assert_eq!(before.status, DocStatus::Active);
        assert!(!before.is_inactive());

        let rules = SourcesConfig::default().doc_rules();
        let doc = parse_document_str_with(path, raw, &rules).unwrap();
        assert_eq!(doc.status, DocStatus::Archived);
        assert!(doc.is_inactive());

        // The same through discovery, in a repository with no `ply.toml`.
        let repo = Repo::new("archived");
        repo.write(&path.to_string_lossy(), raw);
        let cfg = repo.cfg();
        let kg = repo.graph(&cfg);
        let doc = &kg.docs["openspec/changes/archive/2025-01-01-add-refunds/proposal"];
        assert_eq!(doc.status, DocStatus::Archived);
        let ctx = kg.compile_context(
            &repo.root,
            &["src".to_string()],
            &repo.syms(&cfg),
            &cfg,
            None,
        );
        assert_eq!(ctx.pruned_inactive_docs, 1);
    }

    /// The lock keys records by doc ID, and a doc's ID is its path. If an
    /// in-flight change's anchors were locked, archiving the change would move
    /// its files and leave records under the old IDs, which every later check
    /// reports as stale until someone runs `ply ack`.
    #[test]
    fn in_flight_change_anchors_get_no_lock_record_before_or_after_archiving() {
        let repo = Repo::new("in-flight");
        repo.write(
            "openspec/changes/add-refunds/design.md",
            "# Design\n\nRefunds reuse [[sym:charge]] with a negative amount.\n",
        );
        let cfg = repo.cfg();

        let lock = repo.lock(&cfg);
        assert!(lock.binds.is_empty() && lock.files.is_empty(), "{lock:?}");
        let before = repo.check(&cfg, &LockState::Loaded(lock.clone()));
        assert_eq!(codes(&before), ["N_UNLOCKED_DOC"]);
        assert!(before.passes(true));

        // Control: without the rule, the same steps leave a stale record.
        let mut off = without_rules(&cfg);
        off.project.docs.push("openspec".to_string());
        let unruled = repo.lock(&off);
        assert_eq!(unruled.binds.len(), 1);

        repo.rename(
            "openspec/changes/add-refunds",
            "openspec/changes/archive/2025-01-01-add-refunds",
        );

        let after = repo.check(&cfg, &LockState::Loaded(lock));
        assert!(after.diagnostics.is_empty(), "{:?}", after.diagnostics);
        assert!(repo.lock(&cfg).binds.is_empty());

        let control = repo.check(&off, &LockState::Loaded(unruled));
        assert!(control.has("W_STALE_LOCK_ENTRY"), "{:?}", codes(&control));
    }

    /// A path is inference. If a rule could make a doc binding, a file that
    /// lands in the wrong folder could bind agents with no human declaring it.
    #[test]
    fn a_rule_cannot_set_binding_authority() {
        let repo = Repo::new("binding-rule");
        let load_error = |toml: &str| {
            repo.write("ply.toml", toml);
            format!("{:#}", PlyConfig::load_or_default(&repo.root).unwrap_err())
        };

        let err = load_error(
            "[[sources.rules]]\npath = \"openspec/specs/**\"\nauthority = \"binding\"\n",
        );
        assert!(err.contains("rule `openspec/specs/**`"), "{err}");
        assert!(err.contains("cannot set authority"), "{err}");
        assert!(err.contains("ADR-002"), "{err}");

        let err =
            load_error("[[sources.rules]]\npath = \"openspec/specs/**\"\nkind = \"invariant\"\n");
        assert!(err.contains("kind `invariant`"), "{err}");
        assert!(err.contains("ADR-002"), "{err}");

        let err =
            load_error("[[sources.rules]]\npath = \"openspec/specs/**\"\nkind = \"contract\"\n");
        assert!(err.contains("kind `contract`"), "{err}");

        // An advisory authority is refused too: authority follows from kind.
        let err = load_error(
            "[[sources.rules]]\npath = \"openspec/specs/**\"\nauthority = \"advisory\"\n",
        );
        assert!(err.contains("cannot set authority"), "{err}");

        repo.write(
            "ply.toml",
            "[[sources.rules]]\npath = \"openspec/specs/**\"\nkind = \"spec\"\n",
        );
        assert!(PlyConfig::load_or_default(&repo.root).is_ok());
    }

    /// A team that wrote frontmatter said what the doc is. A rule only fills
    /// in what the file leaves unsaid.
    #[test]
    fn frontmatter_overrides_the_matching_rule() {
        let rules = SourcesConfig::default().doc_rules();
        let parse =
            |path: &str, raw: &str| parse_document_str_with(Path::new(path), raw, &rules).unwrap();

        let both = parse(
            "openspec/changes/add-refunds/design.md",
            "---\nkind: runbook\nstatus: accepted\n---\n# Design\n",
        );
        assert_eq!(both.kind, DocKind::Runbook);
        assert_eq!(both.status, DocStatus::Accepted);
        // Frontmatter has no `lock` key, so the rule's flag stands.
        assert!(!both.locked);

        let kind_only = parse(
            "openspec/specs/billing/spec.md",
            "---\nkind: runbook\n---\n# Billing\n",
        );
        assert_eq!(kind_only.kind, DocKind::Runbook);
        assert_eq!(kind_only.status, DocStatus::Active);

        let status_only = parse(
            "openspec/changes/archive/2025-01-01-x/proposal.md",
            "---\nstatus: implemented\n---\n# X\n",
        );
        assert_eq!(status_only.status, DocStatus::Implemented);
        assert!(!status_only.is_inactive());

        // A binding doc stays locked under a `lock = false` rule.
        let binding = parse(
            "openspec/changes/add-refunds/rule.md",
            "---\nkind: invariant\n---\n# Rule\n",
        );
        assert_eq!(binding.authority, Authority::Binding);
        assert!(binding.locked);
        // A status that keeps it in force still comes from the rule.
        assert_eq!(binding.status, DocStatus::Proposed);
    }

    /// `inv/zero-ceremony`: a repository that never heard of path rules must
    /// see no difference. The decoy folder `docs/changes/archive/` catches a
    /// rule that matches a folder name anywhere instead of from the root.
    #[test]
    fn repo_without_ply_toml_or_openspec_is_unchanged() {
        let repo = Repo::new("unchanged");
        repo.write("docs/guide.md", "# Guide\n\nPlain Markdown.\n");
        repo.write(
            "docs/changes/archive/old.md",
            "# Old change\n\nUses [[sym:charge]].\n",
        );
        repo.write(
            "docs/invariants/charge.md",
            "---\nid: inv/charge\nkind: invariant\n---\n# Charge\n\n[[sym:charge]] never goes negative.\n",
        );
        repo.write("docs/specs/refunds.md", "# Refunds\n");
        let cfg = repo.cfg();
        let off = without_rules(&cfg);

        assert_eq!(cfg.doc_roots(&repo.root), ["docs", "rfcs", "adrs"]);
        assert_eq!(cfg.doc_roots(&repo.root), off.doc_roots(&repo.root));

        let as_json = |kg: &KnowledgeGraph| {
            kg.sorted_docs()
                .iter()
                .map(|d| serde_json::to_value(d).unwrap())
                .collect::<Vec<_>>()
        };
        let (on_kg, off_kg) = (repo.graph(&cfg), repo.graph(&off));
        assert_eq!(as_json(&on_kg), as_json(&off_kg));
        assert_eq!(on_kg.docs.len(), 4);
        for doc in on_kg.docs.values() {
            assert!(doc.locked && doc.rule.is_none(), "{}", doc.id);
            assert!(!doc.is_inactive(), "{}", doc.id);
        }

        let lock = repo.lock(&cfg);
        assert_eq!(lock, repo.lock(&off));
        assert_eq!(lock.binds.len(), 2);
        assert_eq!(lock.docs.len(), 1);

        let state = LockState::Loaded(lock);
        let (on, off_report) = (repo.check(&cfg, &state), repo.check(&off, &state));
        assert_eq!(codes(&on), codes(&off_report));
        assert!(on.diagnostics.is_empty(), "{:?}", codes(&on));
        assert_eq!(on.verified_anchors, off_report.verified_anchors);
    }

    /// Discovery walks `openspec/` only when it holds OpenSpec's folders, so a
    /// repository with an unrelated `openspec` folder gains no docs.
    #[test]
    fn openspec_root_is_added_only_when_its_folders_exist() {
        let repo = Repo::new("discovery");
        let roots = |cfg: &PlyConfig| cfg.doc_roots(&repo.root);
        let defaults = ["docs", "rfcs", "adrs"];

        assert_eq!(roots(&repo.cfg()), defaults);
        repo.write("openspec/project.md", "# Project\n");
        assert_eq!(roots(&repo.cfg()), defaults);

        repo.write("openspec/changes/add-x/proposal.md", "# X\n");
        assert_eq!(roots(&repo.cfg()), ["docs", "rfcs", "adrs", "openspec"]);
        assert_eq!(roots(&without_rules(&repo.cfg())), defaults);

        repo.write("ply.toml", "[project]\ndocs = [\".\"]\n");
        assert_eq!(roots(&repo.cfg()), ["."]);
        repo.write("ply.toml", "[project]\ndocs = [\"openspec\"]\n");
        assert_eq!(roots(&repo.cfg()), ["openspec"]);
        // A `ply.toml` that doesn't list `docs` keeps the default discovery.
        repo.write("ply.toml", "[project]\nname = \"fixture\"\n");
        assert_eq!(roots(&repo.cfg()), ["docs", "rfcs", "adrs", "openspec"]);

        // A preset that is listed twice adds its root once. Twice would make
        // every doc in it a duplicate ID, which is an error.
        repo.write(
            "ply.toml",
            "[sources]\npresets = [\"openspec\", \"openspec\"]\n",
        );
        assert_eq!(roots(&repo.cfg()), ["docs", "rfcs", "adrs", "openspec"]);
        repo.write("ply.toml", "");

        fs::remove_dir_all(repo.root.join("openspec/changes")).unwrap();
        repo.write("openspec/specs/billing/spec.md", "# Billing\n");
        assert_eq!(roots(&repo.cfg()), ["docs", "rfcs", "adrs", "openspec"]);
    }

    /// A team that lists its doc roots decides what Ply checks, so a preset
    /// must not fail its build over a folder that the list leaves out. The
    /// team still has to learn that Ply isn't reading its OpenSpec docs.
    #[test]
    fn a_listed_docs_is_exact_and_check_names_the_openspec_folder_it_leaves_out() {
        let repo = Repo::new("listed");
        repo.write("docs/guide.md", "# Guide\n");
        repo.write(
            "openspec/specs/billing/spec.md",
            "# Billing\n\n[[sym:gone]] [[Payment Flow]]\n",
        );
        let found = |ply_toml: &str| {
            repo.write("ply.toml", ply_toml);
            let cfg = repo.cfg();
            let report = repo.check(&cfg, &LockState::Loaded(Lock::default()));
            (cfg.doc_roots(&repo.root), report)
        };

        let (roots, report) = found("[project]\ndocs = [\"docs\"]\n");
        assert_eq!(roots, ["docs"]);
        assert_eq!(codes(&report), ["N_PRESET_ROOT_NOT_LISTED"]);
        assert!(report.passes(true));
        let note = &report.diagnostics[0];
        assert!(note.message.contains("`openspec`"), "{}", note.message);
        let help = note.help.as_deref().unwrap();
        assert!(help.contains("add \"openspec\" to `docs`"), "{help}");

        // Each way to settle the note settles it. A list that names part of
        // the folder is a choice too, and so is the default list.
        for (ply_toml, reads_spec) in [
            ("[project]\ndocs = [\"docs\", \"openspec\"]\n", true),
            ("[project]\ndocs = [\"docs\", \"./openspec/\"]\n", true),
            ("[project]\ndocs = [\".\"]\n", true),
            ("[project]\ndocs = [\"./openspec/specs\"]\n", true),
            ("[project]\nname = \"fixture\"\n", true),
            (
                "[project]\ndocs = [\"docs\"]\n[sources]\npresets = []\n",
                false,
            ),
        ] {
            let (_, report) = found(ply_toml);
            let codes = codes(&report);
            assert!(!codes.contains(&"N_PRESET_ROOT_NOT_LISTED"), "{ply_toml}");
            let broken = codes.contains(&"E_BROKEN_ANCHOR");
            assert_eq!(broken, reads_spec, "{ply_toml}: {codes:?}");
        }
    }

    /// One line in `ply.toml` must not switch off a binding doc. Inactive, the
    /// doc leaves the lock, the check, and agent context, and nothing names it
    /// again, so the next change breaks the rule without a finding.
    #[test]
    fn a_rule_cannot_retire_a_binding_doc() {
        let repo = Repo::new("retire");
        repo.write(
            "docs/invariants/charge.md",
            "---\nid: inv/charge\nkind: invariant\n---\n# Charge\n\n[[sym:charge]] never goes negative.\n",
        );
        repo.write(
            "docs/notes.md",
            "---\nid: doc/note\n---\n# Note\n\n[[sym:charge]]\n",
        );
        for status in ["archived", "deprecated", "superseded"] {
            repo.write("src/lib.rs", CODE);
            repo.write("ply.toml", "");
            let before = LockState::Loaded(repo.lock(&repo.cfg()));
            let rule = format!("[[sources.rules]]\npath = \"docs/**\"\nstatus = \"{status}\"\n");
            repo.write("ply.toml", &rule);
            let cfg = repo.cfg();
            let kg = repo.graph(&cfg);
            assert!(!kg.docs["inv/charge"].is_inactive(), "{status}");
            assert!(kg.docs["doc/note"].is_inactive(), "{status}");

            // The rule changes nothing that the lock holds for the doc.
            let lock = repo.lock(&cfg);
            assert!(lock.docs.contains_key("inv/charge"), "{status}");
            let clean = repo.check(&cfg, &before);
            assert!(!clean.has("W_INTENT_CHANGED"), "{:?}", codes(&clean));
            let note = clean
                .diagnostics
                .iter()
                .find(|d| d.code == "N_RULE_STATUS_NOT_APPLIED")
                .unwrap();
            assert_eq!(note.doc.as_deref(), Some("inv/charge"));
            for part in ["`docs/**`", status] {
                assert!(note.message.contains(part), "{}", note.message);
            }

            let context = kg.compile_context(
                &repo.root,
                &["src".to_string()],
                &repo.syms(&cfg),
                &cfg,
                None,
            );
            let given: Vec<&str> = context.slices.iter().map(|s| s.doc_id.as_str()).collect();
            assert_eq!(given, ["inv/charge"], "{status}");

            // Later changes under the doc are still findings.
            repo.write(
                "src/lib.rs",
                "pub fn charge(amount: i64) -> i64 { amount }\n",
            );
            let drifted = repo.check(&cfg, &LockState::Loaded(lock));
            assert!(drifted.has("E_SIGNATURE_DRIFT"), "{:?}", codes(&drifted));
        }
    }

    /// The doc's own frontmatter still decides. An author who retires a
    /// binding doc there gets what they wrote, and one who states an active
    /// status has nothing to be told about the rule.
    #[test]
    fn frontmatter_retires_a_binding_doc_and_a_stated_status_needs_no_note() {
        let repo = Repo::new("retire-own");
        repo.write(
            "ply.toml",
            "[[sources.rules]]\npath = \"docs/**\"\nstatus = \"archived\"\n",
        );
        let doc = |status: &str| {
            let text = format!("---\nid: inv/a\nkind: invariant\n{status}---\n# A\n");
            repo.write("docs/a.md", &text);
            let cfg = repo.cfg();
            let state = LockState::Loaded(repo.lock(&cfg));
            let noted = repo.check(&cfg, &state).has("N_RULE_STATUS_NOT_APPLIED");
            (repo.graph(&cfg).docs["inv/a"].is_inactive(), noted)
        };
        assert_eq!(doc(""), (false, true));
        assert_eq!(doc("status: archived\n"), (true, false));
        assert_eq!(doc("status: active\n"), (false, false));
        assert_eq!(doc("superseded_by: inv/b\n"), (true, false));
    }

    /// An in-flight change describes code that might not exist yet. Failing
    /// the check on it would make teams delete anchors from proposals, and
    /// staying silent would hide that its drift isn't tracked.
    #[test]
    fn unlocked_doc_anchors_are_notes_not_errors() {
        let repo = Repo::new("unlocked");
        let design = "openspec/changes/add-refunds/design.md";
        repo.write(
            design,
            "# Design\n\n[[sym:charge]] stays. [[sym:refund]] is new. See [[file:docs/refunds.txt]].\n",
        );
        let cfg = repo.cfg();
        let id = "openspec/changes/add-refunds/design";

        let report = repo.check(&cfg, &LockState::Missing);
        let mut found = codes(&report);
        found.sort_unstable();
        assert_eq!(
            found,
            [
                "N_UNLOCKED_DOC",
                "N_UNRESOLVED_UNLOCKED_ANCHOR",
                "N_UNRESOLVED_UNLOCKED_ANCHOR"
            ]
        );
        assert_eq!(report.verified_anchors, 1);
        assert!(report.passes(true));
        let note = report
            .diagnostics
            .iter()
            .find(|d| d.code == "N_UNLOCKED_DOC")
            .unwrap();
        assert!(
            note.message.contains("openspec/changes/**"),
            "{}",
            note.message
        );
        assert!(
            note.message.contains("3 code and file anchors"),
            "{}",
            note.message
        );

        // A record from before the doc was unlocked is stale, and a scoped
        // ack of the doc removes it and writes nothing in its place.
        let mut off = without_rules(&cfg);
        off.project.docs.push("openspec".to_string());
        let old = LockState::Loaded(repo.lock(&off));
        let stale = repo.check(&cfg, &old);
        assert!(stale.has("W_STALE_LOCK_ENTRY"), "{:?}", codes(&stale));

        let scoped = build_scoped_lock(
            &repo.root,
            &repo.graph(&cfg),
            &repo.syms(&cfg),
            &old,
            &[id.to_string()],
        )
        .unwrap();
        assert!(scoped.binds.is_empty() && scoped.files.is_empty());
    }
}
