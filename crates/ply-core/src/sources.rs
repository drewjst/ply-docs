//! Doc-source path rules: an ordered table in `ply.toml` that sets a doc's
//! kind, status, and locking from its path, for docs that carry no frontmatter.
//!
//! A tool such as OpenSpec says what a file is by the folder it sits in: a
//! living spec, an in-flight change, or an archived change. A rule maps such a
//! folder to the fields that frontmatter would set. Frontmatter still wins
//! field by field. No rule can make a doc binding (ADR-002, decision 6), and
//! none can unlock or retire a binding doc.
//!
//! A preset is the built-in rules for one tool. It applies only in a
//! repository that uses the tool, which Ply tells from the tool's folders.

use std::fs;
use std::path::Path;

use ply_ast::path_matches;
use serde::{Deserialize, Serialize};

use crate::config_diff::plain_root;
use crate::model::{Authority, DocKind, DocStatus};

/// The `[sources]` table of `ply.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcesConfig {
    /// Built-in rule sets, tested after `rules`, in this order. `ply init`
    /// leaves the default out of the `ply.toml` that it writes: a file that
    /// listed today's presets would turn off each one that a later version of
    /// Ply adds.
    #[serde(
        default = "default_presets",
        skip_serializing_if = "is_default_presets"
    )]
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
    vec![Preset::OpenSpec, Preset::SpecKit, Preset::Kiro]
}

fn is_default_presets(presets: &[Preset]) -> bool {
    presets == default_presets()
}

impl SourcesConfig {
    /// Every rule in match order: the repository's rules, then each preset's
    /// rules for the folders that `repo_root` has. A preset's rules are left
    /// out elsewhere, because a folder such as `specs/` can belong to a
    /// repository that doesn't use the preset's tool.
    pub fn doc_rules(&self, repo_root: &Path) -> DocRules {
        let mut rules = self.rules.clone();
        let mut preset_roots = Vec::new();
        for preset in &self.presets {
            let roots = preset.roots_in(repo_root);
            rules.extend(preset.rules().into_iter().filter(|rule| {
                roots
                    .iter()
                    .any(|root| path_matches(Path::new(&rule.path), root))
            }));
            preset_roots.extend(roots.into_iter().map(|root| (*preset, root)));
        }
        DocRules {
            rules,
            preset_roots,
        }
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
    /// GitHub Spec Kit: each folder in `specs/` holds one feature's `spec.md`,
    /// plan, and tasks, and `.specify/memory/` holds the constitution.
    SpecKit,
    /// Kiro: each folder in `.kiro/specs/` holds one spec, and
    /// `.kiro/steering/` holds guidance for the agent.
    Kiro,
}

impl Preset {
    /// The name that `presets` in `ply.toml` lists.
    pub fn name(self) -> &'static str {
        match self {
            Preset::OpenSpec => "openspec",
            Preset::SpecKit => "speckit",
            Preset::Kiro => "kiro",
        }
    }

    /// The preset's folders that `repo_root` has, each a doc root. The list is
    /// empty in a repository that doesn't use the tool.
    ///
    /// Only Spec Kit keeps docs in a folder whose name says nothing about the
    /// tool. `.specify/` shows that a repository uses Spec Kit, and not that
    /// its `specs/` is Spec Kit's, so one feature folder must hold a `spec.md`.
    pub fn roots_in(self, repo_root: &Path) -> Vec<&'static str> {
        let is_dir = |path: &&str| repo_root.join(path).is_dir();
        match self {
            Preset::OpenSpec => {
                let used = ["openspec/specs", "openspec/changes"].iter().any(is_dir);
                used.then_some("openspec").into_iter().collect()
            }
            Preset::SpecKit => {
                let features = repo_root.join(".specify").is_dir()
                    && holds_feature_specs(&repo_root.join("specs"));
                let mut roots: Vec<&'static str> =
                    features.then_some("specs").into_iter().collect();
                // Spec Kit's README once drew the feature folders in here.
                roots.extend(
                    [".specify/specs", ".specify/memory"]
                        .iter()
                        .filter(|p| is_dir(p)),
                );
                roots
            }
            Preset::Kiro => [".kiro/specs", ".kiro/steering"]
                .into_iter()
                .filter(|p| is_dir(p))
                .collect(),
        }
    }

    /// The preset's rules, in match order. Each path starts with one of the
    /// folders that [`Preset::roots_in`] returns.
    ///
    /// Spec Kit and Kiro record nowhere that a spec is finished, so their
    /// rules leave every spec active. The file that states what a feature must
    /// do is the spec, and every other file is a plain doc. Without that rule,
    /// the folder names would decide: each plan and task list in `specs/` would
    /// be a spec, and a file in `.kiro/steering/contracts/` would be a contract,
    /// which `ply context` gives an agent whatever file it edits.
    pub fn rules(self) -> Vec<DocRule> {
        let rule = |path: &str, kind, status, lock| DocRule {
            path: path.to_string(),
            kind,
            status,
            lock,
        };
        let doc = |path| rule(path, Some(DocKind::Doc), Some(DocStatus::Active), None);
        let spec = |path| rule(path, Some(DocKind::Spec), Some(DocStatus::Active), None);
        match self {
            // No rule names `proposal.md`, `design.md`, or `tasks.md`, because
            // an OpenSpec custom schema can rename them. Folder positions are
            // the same in every schema.
            Preset::OpenSpec => vec![
                rule(
                    "openspec/changes/archive/**",
                    None,
                    Some(DocStatus::Archived),
                    None,
                ),
                rule(
                    "openspec/changes/**",
                    None,
                    Some(DocStatus::Proposed),
                    Some(false),
                ),
                spec("openspec/specs/**/spec.md"),
            ],
            Preset::SpecKit => vec![
                spec("specs/**/spec.md"),
                doc("specs/**"),
                spec(".specify/specs/**/spec.md"),
                doc(".specify/specs/**"),
                doc(".specify/memory/**"),
            ],
            Preset::Kiro => vec![
                spec(".kiro/specs/**/requirements.md"),
                // A bugfix spec has this file in place of `requirements.md`.
                spec(".kiro/specs/**/bugfix.md"),
                doc(".kiro/specs/**"),
                doc(".kiro/steering/**"),
            ],
        }
    }
}

/// True when a folder directly in `specs` holds a `spec.md`.
fn holds_feature_specs(specs: &Path) -> bool {
    fs::read_dir(specs).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.path().join("spec.md").is_file())
    })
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
    /// Each folder that a preset reads in this repository.
    preset_roots: Vec<(Preset, &'static str)>,
}

impl DocRules {
    /// No rules: every doc parses as it did before rules existed.
    pub fn none() -> Self {
        Self::default()
    }

    /// The first rule that matches `rel_path`, a path relative to the
    /// repository root.
    pub fn matching(&self, rel_path: &Path) -> Option<&DocRule> {
        let path = plain_root(&rel_path.to_string_lossy());
        self.rules.iter().find(|r| glob_matches(&r.path, &path))
    }

    /// The preset whose folder holds `rel_path`, whether or not one of the
    /// repository's own rules matches the file first.
    pub fn preset_of(&self, rel_path: &Path) -> Option<Preset> {
        let path = plain_root(&rel_path.to_string_lossy());
        self.preset_roots
            .iter()
            .find(|(_, root)| path_matches(Path::new(&path), root))
            .map(|(preset, _)| *preset)
    }
}

/// Maximum byte length of a `[sources]` path glob in `ply.toml`.
const MAX_GLOB_LEN: usize = 512;

/// Rejects a glob that the matcher would read differently from its author:
/// absolute paths and `..` can never match a repository-relative path, and the
/// matcher has no character classes (`[`) or alternation (`{`).
pub(crate) fn validate_glob(pattern: &str) -> Result<(), String> {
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

    /// Only the default is left out of a written `ply.toml`. A list that a team
    /// chose, such as none, must survive being written and read again.
    #[test]
    fn a_chosen_presets_list_is_written_out() {
        for raw in ["presets = []\n", "presets = [\"kiro\"]\n"] {
            let cfg: SourcesConfig = toml::from_str(raw).unwrap();
            let written = toml::to_string(&cfg).unwrap();
            assert!(written.contains(raw.trim()), "{written}");
            assert_eq!(toml::from_str::<SourcesConfig>(&written).unwrap(), cfg);
        }
    }

    /// `ply check` tells a team to write a preset's name in `ply.toml`, so the
    /// name that it prints must be the one that loads.
    #[test]
    fn each_presets_name_is_the_one_that_ply_toml_reads() {
        let presets = default_presets();
        assert!(presets.len() >= 3, "{presets:?}");
        for preset in presets {
            let raw = format!("presets = [\"{}\"]\n", preset.name());
            let cfg: SourcesConfig = toml::from_str(&raw).unwrap();
            assert_eq!(cfg.presets, [preset]);
        }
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
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    use ply_ast::SymbolIndex;

    use crate::config::PlyConfig;
    use crate::graph::KnowledgeGraph;
    use crate::lock::{build_lock, build_scoped_lock, Lock, LockState};
    use crate::model::{Authority, DocKind, DocStatus, Document};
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

    /// The same config with every preset off, which is how Ply read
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

        let repo = Repo::new("archived");
        repo.write(&path.to_string_lossy(), raw);
        let rules = SourcesConfig::default().doc_rules(&repo.root);
        let doc = parse_document_str_with(path, raw, &rules).unwrap();
        assert_eq!(doc.status, DocStatus::Archived);
        assert!(doc.is_inactive());

        // The same through discovery, in a repository with no `ply.toml`.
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
        let repo = Repo::new("frontmatter");
        repo.write("openspec/specs/billing/spec.md", "# Billing\n");
        let rules = SourcesConfig::default().doc_rules(&repo.root);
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

    #[test]
    fn repository_rules_come_before_preset_rules() {
        let repo = Repo::new("rule-order");
        repo.write("openspec/specs/a/spec.md", "# A\n");
        let cfg: SourcesConfig =
            toml::from_str("[[rules]]\npath = \"openspec/changes/keep/**\"\nstatus = \"active\"\n")
                .unwrap();
        let rules = cfg.doc_rules(&repo.root);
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
            off.doc_rules(&repo.root)
                .matching(Path::new("openspec/changes/x/tasks.md")),
            None
        );
    }

    /// `inv/zero-ceremony`: a repository that uses none of the presets' tools
    /// must see no difference. Each decoy catches a preset that claims too
    /// much: `docs/changes/archive/` a rule that matches a folder name
    /// anywhere instead of from the root, `docs/.kiro/` the same for discovery,
    /// `specs/` at the root a Spec Kit preset that goes by the folder's name,
    /// and `#[[sym:...]]` and `#[[file:...]]` Kiro's syntax read everywhere.
    #[test]
    fn repo_that_uses_no_presets_tool_is_unchanged() {
        let repo = Repo::new("unchanged");
        repo.write("docs/guide.md", "# Guide\n\nPlain Markdown.\n");
        repo.write("docs/.kiro/specs/a/requirements.md", "# A\n");
        repo.write("docs/refs.md", "# Refs\n\n#[[file:src/lib.rs]]\n");
        repo.write("specs/001-login/spec.md", "# Login\n");
        repo.write("specs/001-login/plan.md", "# Plan\n");
        repo.write("specs/001-login/contracts/api.md", "# API\n");
        repo.write(
            "docs/changes/archive/old.md",
            "# Old change\n\nUses [[sym:charge]].\n",
        );
        repo.write(
            "docs/invariants/charge.md",
            "---\nid: inv/charge\nkind: invariant\n---\n# Charge\n\n[[sym:charge]] never goes negative.\n",
        );
        repo.write("docs/specs/refunds.md", "# Refunds\n");
        assert_eq!(repo.cfg().doc_roots(&repo.root), ["docs", "rfcs", "adrs"]);

        // With no `ply.toml`, and with one that lists the team's own `specs/`.
        for (ply_toml, docs) in [(None, 6), (Some("docs = [\"docs\", \"specs\"]"), 9)] {
            if let Some(line) = ply_toml {
                repo.write("ply.toml", &format!("[project]\n{line}\n"));
            }
            let cfg = repo.cfg();
            let off = without_rules(&cfg);
            assert_eq!(cfg.doc_roots(&repo.root), off.doc_roots(&repo.root));

            let as_json = |kg: &KnowledgeGraph| {
                kg.sorted_docs()
                    .iter()
                    .map(|d| serde_json::to_value(d).unwrap())
                    .collect::<Vec<_>>()
            };
            let (on_kg, off_kg) = (repo.graph(&cfg), repo.graph(&off));
            assert_eq!(as_json(&on_kg), as_json(&off_kg));
            assert_eq!(on_kg.docs.len(), docs);
            for doc in on_kg.docs.values() {
                assert!(doc.locked && doc.rule.is_none(), "{}", doc.id);
                assert!(!doc.is_inactive(), "{}", doc.id);
            }

            let lock = repo.lock(&cfg);
            assert_eq!(lock, repo.lock(&off));
            assert_eq!(lock.binds.len(), 2);
            assert_eq!(lock.files.len(), 1);
            assert_eq!(lock.docs.len(), 1);

            let state = LockState::Loaded(lock);
            let (on, off_report) = (repo.check(&cfg, &state), repo.check(&off, &state));
            assert_eq!(codes(&on), codes(&off_report));
            assert!(on.diagnostics.is_empty(), "{:?}", codes(&on));
            assert_eq!(on.verified_anchors, off_report.verified_anchors);
        }
    }

    /// What Ply must make of one file in a tool's folders.
    type Expected = (&'static str, DocKind);

    /// A repository of each tool, as the tool lays it out, with no `ply.toml`.
    /// Read by folder name alone, each task list would be a card on the spec
    /// board, and a file in `steering/contracts/` would be in every bundle.
    #[test]
    fn spec_kit_and_kiro_specs_are_read_with_no_ply_toml() {
        let spec_kit: &[Expected] = &[
            ("specs/001-refunds/spec.md", DocKind::Spec),
            ("specs/001-refunds/plan.md", DocKind::Doc),
            ("specs/001-refunds/tasks.md", DocKind::Doc),
            ("specs/001-refunds/contracts/api.md", DocKind::Doc),
            ("specs/001-refunds/checklists/requirements.md", DocKind::Doc),
            ("specs/billing/002-invoices/spec.md", DocKind::Spec),
            (".specify/specs/003-old/spec.md", DocKind::Spec),
            (".specify/specs/003-old/contracts/api.md", DocKind::Doc),
            (".specify/memory/constitution.md", DocKind::Doc),
            (".specify/memory/contracts/a.md", DocKind::Doc),
        ];
        let kiro: &[Expected] = &[
            (".kiro/specs/refunds/requirements.md", DocKind::Spec),
            (".kiro/specs/refunds/design.md", DocKind::Doc),
            (".kiro/specs/refunds/tasks.md", DocKind::Doc),
            (".kiro/specs/refunds/contracts/api.md", DocKind::Doc),
            (".kiro/specs/double-charge/bugfix.md", DocKind::Spec),
            (".kiro/steering/product.md", DocKind::Doc),
            (".kiro/steering/contracts/a.md", DocKind::Doc),
        ];
        // Templates and agent instructions aren't docs about the code.
        let unread = [
            ".specify/templates/spec-template.md",
            ".kiro/settings/templates/specs/requirements.md",
            ".kiro/skills/deploy/SKILL.md",
        ];
        for (name, files) in [("spec-kit", spec_kit), ("kiro", kiro)] {
            let repo = Repo::new(name);
            for (path, _) in files {
                repo.write(path, "# Title\n\n[[sym:charge]]\n");
            }
            for path in unread {
                // `.specify/` is in both, as in a repository that tried both.
                repo.write(path, "# [TITLE]\n\n[[sym:gone]]\n");
            }

            let cfg = repo.cfg();
            let kg = repo.graph(&cfg);
            let got: BTreeMap<String, DocKind> = kg
                .docs
                .values()
                .map(|d| (d.path.to_string_lossy().replace('\\', "/"), d.kind))
                .collect();
            let want: BTreeMap<String, DocKind> =
                files.iter().map(|(p, k)| ((*p).to_string(), *k)).collect();
            assert_eq!(got, want, "{name}");
            for doc in kg.docs.values() {
                assert_eq!(doc.status, DocStatus::Active, "{}", doc.id);
                assert_eq!(doc.authority, Authority::Advisory, "{}", doc.id);
                assert!(doc.locked, "{}", doc.id);
            }

            // Drift on an anchor that a team adds is reported.
            let lock = repo.lock(&cfg);
            let state = LockState::Loaded(lock);
            let clean = repo.check(&cfg, &state);
            assert!(clean.diagnostics.is_empty(), "{:?}", codes(&clean));
            repo.write(
                "src/lib.rs",
                "pub fn charge(amount: i64) -> i64 { amount }\n",
            );
            let drifted = repo.check(&cfg, &state);
            assert_eq!(drifted.diagnostics.len(), files.len(), "{name}");
            assert!(drifted.has("E_SIGNATURE_DRIFT"), "{:?}", codes(&drifted));

            // A change to a file that no doc names brings in none of them.
            repo.write("src/other.rs", "pub fn other() {}\n");
            let context = kg.compile_context(
                &repo.root,
                &["src/other.rs".to_string()],
                &repo.syms(&cfg),
                &cfg,
                None,
                None,
            );
            let given: Vec<&str> = context.slices.iter().map(|s| s.doc_id.as_str()).collect();
            assert!(given.is_empty(), "{name}: {given:?}");
        }
    }

    /// `specs/` is a common name. `.specify/` shows that a repository uses Spec
    /// Kit, and `21-DOT-DEV/swift-tor` has one next to a `specs/` folder of
    /// notes, so a feature folder has to show that `specs/` is Spec Kit's.
    #[test]
    fn specs_is_spec_kits_only_with_its_folder_and_a_feature() {
        let repo = Repo::new("specs-folder");
        let roots = || repo.cfg().doc_roots(&repo.root)[3..].to_vec();
        let kind = |id: &str| {
            let mut cfg = repo.cfg();
            cfg.project.docs = vec!["specs".to_string()];
            repo.graph(&cfg).docs[id].kind
        };

        repo.write("specs/relay/notes.md", "# Relay\n");
        repo.write("specs/spec.md", "# Everything\n");
        assert!(roots().is_empty());

        // The tool is there, and the folder isn't the tool's.
        repo.write(".specify/memory/constitution.md", "# Constitution\n");
        assert_eq!(roots(), [".specify/memory"]);
        // A team that lists the folder gets the kind from the folder's name,
        // as without the preset.
        assert_eq!(kind("specs/relay/notes"), DocKind::Spec);

        repo.write("specs/001-login/spec.md", "# Login\n");
        assert_eq!(roots(), ["specs", ".specify/memory"]);
        assert_eq!(kind("specs/relay/notes"), DocKind::Doc);

        // The feature is there, and the tool isn't.
        fs::remove_dir_all(repo.root.join(".specify")).unwrap();
        assert!(roots().is_empty());
        assert_eq!(kind("specs/relay/notes"), DocKind::Spec);
    }

    /// A repository with no `ply.toml` passed until Ply read the tool's folder,
    /// and one example file with `kind: Flow` then stopped every check. The
    /// frontmatter is the other tool's, so it can't be the team's mistake. If
    /// it declares a binding doc, it's Ply's, and reading past the mistake
    /// would make the doc advisory.
    #[test]
    fn another_tools_frontmatter_is_a_note_unless_it_declares_a_binding_doc() {
        let repo = Repo::new("foreign");
        repo.write(".kiro/specs/pay/requirements.md", "# Pay\n");
        let build = |path: &str, yaml: &str| {
            repo.write(path, &format!("---\n{yaml}\n---\n# T\n\n[[sym:charge]]\n"));
            let cfg = repo.cfg();
            let built = KnowledgeGraph::build_from_repo(&repo.root, &cfg);
            let report = built.map(|kg| {
                let lock = LockState::Loaded(build_lock(&repo.root, &kg, &repo.syms(&cfg)));
                let report = verify(&repo.root, &kg, &repo.syms(&cfg), &lock, &cfg);
                (kg, report)
            });
            fs::remove_file(repo.root.join(path)).unwrap();
            report
        };

        let steering = ".kiro/steering/pay.md";
        // More brackets than Ply gives to the YAML parser.
        let deep = format!("tags: {}", "[".repeat(1025));
        for yaml in [
            deep.as_str(),
            "kind: Flow",
            "status: completed",
            "tags: payments",
            "inclusion: fileMatch\nfileMatchPattern: **/*.ts",
            "description: what kind of contract: binding or not",
        ] {
            let (kg, report) = build(steering, yaml).unwrap();
            assert_eq!(codes(&report), ["N_FRONTMATTER_NOT_READ"], "{yaml}");
            assert_eq!(report.diagnostics[0].path, steering);
            // The file can be right for its own tool, so `--strict` passes.
            assert!(report.passes(true), "{yaml}");
            // The body is still read, and its line numbers are the file's.
            let doc = &kg.docs[".kiro/steering/pay"];
            assert_eq!(doc.kind, DocKind::Doc);
            let line = 6 + yaml.matches('\n').count();
            assert_eq!(doc.anchors[0].line, line, "{yaml}");
        }

        // Kiro's own frontmatter, and Ply's, parse, so there is no note.
        for yaml in ["inclusion: always", "kind: invariant"] {
            let (kg, report) = build(steering, yaml).unwrap();
            assert!(report.diagnostics.is_empty(), "{:?}", codes(&report));
            let binding = kg.docs[".kiro/steering/pay"].is_binding();
            assert_eq!(binding, yaml == "kind: invariant");
        }

        for yaml in [
            "kind: invariant\nstatus: completed",
            "kind: 'contract'\ntags: payments",
            "authority: binding\nkind: Flow",
            "{kind: invariant, status: completed}",
            "kind: invariant\nfileMatchPattern: **/*.ts",
            // The author meant a binding doc, and the value itself is what
            // Ply can't read.
            "kind: Invariant",
            "kind: CONTRACT",
            "kind: invariants",
            "kind: contracts",
            "authority: Binding",
            "title: Pay rules\nkind: Invariant",
        ] {
            let err = format!("{:#}", build(steering, yaml).err().expect(yaml));
            assert!(err.contains(steering), "{err}");
        }
        // Outside a preset's folder, every mistake is still an error.
        assert!(build("docs/pay.md", "kind: Flow").is_err());
        // The root of the repository decides, and not the folder's name.
        assert!(build("docs/.kiro/specs/pay.md", "kind: Flow").is_err());
    }

    /// An archived doc reports nothing else, so without the note, a binding doc
    /// whose `kind` is misspelled would leave the check without a word.
    #[test]
    fn unread_frontmatter_is_reported_in_an_archived_doc_too() {
        let repo = Repo::new("foreign-archived");
        let path = "openspec/changes/archive/2025-01-01-x/rule.md";
        repo.write(path, "---\nkind: invarient\n---\n# T\n\n[[sym:gone]]\n");
        let cfg = repo.cfg();
        let kg = KnowledgeGraph::build_from_repo(&repo.root, &cfg).unwrap();
        assert!(kg.docs.values().all(Document::is_inactive));

        let report = repo.check(&cfg, &LockState::Loaded(Lock::default()));
        assert_eq!(codes(&report), ["N_FRONTMATTER_NOT_READ"]);
        assert_eq!(report.diagnostics[0].path, path);
        assert!(report.diagnostics[0].message.contains("invarient"));
    }

    /// Kiro puts the file that `#[[file:...]]` names into the agent's prompt, so
    /// the doc can't fall behind it, and Kiro resolves the path by its own
    /// rules. Read as anchors, four such lines failed `ply check` in
    /// `sebsto/wispr`, which has no `ply.toml`. A binding doc differs: see
    /// [`a_binding_kiro_docs_file_references_are_anchors`].
    #[test]
    fn kiro_references_are_not_anchors_in_kiros_folders() {
        let body = "# Pay\n\nSee #[[file:../README.md]] and #[[folder:src]]. [[sym:charge]] and [[file:src/lib.rs]] hold. #[[sym:charge_twice]]\n";
        let repo = Repo::new("references");
        repo.write(".kiro/steering/pay.md", body);
        repo.write("docs/pay.md", body);
        repo.write(".specify/memory/constitution.md", body);
        // A team's own rule for the folder doesn't bring the references back.
        for ply_toml in [
            "",
            "[[sources.rules]]\npath = \".kiro/steering/**\"\nkind = \"runbook\"\n",
        ] {
            repo.write("ply.toml", ply_toml);
            let kg = repo.graph(&repo.cfg());
            let anchors = |id: &str| -> Vec<String> {
                kg.docs[id].anchors.iter().map(|a| a.raw.clone()).collect()
            };
            assert_eq!(
                anchors(".kiro/steering/pay"),
                ["sym:charge", "file:src/lib.rs", "sym:charge_twice"]
            );
            // In another folder, the same text is what it always was.
            assert_eq!(anchors("docs/pay").len(), 5);
            assert_eq!(anchors(".specify/memory/constitution").len(), 5);
        }
    }

    /// A team that declares a doc binding asks Ply to hold it to the code. Kiro
    /// shows its agent the file as it is, and can't tell that the rule next to
    /// it no longer fits. Read as text, the reference left the rule unchecked,
    /// and `ply check --strict` passed after the file changed.
    #[test]
    fn a_binding_kiro_docs_file_references_are_anchors() {
        let path = ".kiro/steering/limit.md";
        let write = |repo: &Repo, yaml: &str, refs: &str| {
            repo.write(path, &format!("---\n{yaml}\n---\n# Limit\n\nSee {refs}.\n"));
        };
        let ply_tomls = ["", "[project]\ndocs = [\".kiro/steering\"]\n"];

        for yaml in ["kind: invariant", "kind: contract", "authority: binding"] {
            for ply_toml in ply_tomls {
                let repo = Repo::new("binding-references");
                repo.write("ply.toml", ply_toml);
                let cfg = repo.cfg();
                // Ply has no anchor for a folder, so that reference stays text.
                write(&repo, yaml, "#[[file:src/lib.rs]] and #[[folder:src]]");
                let lock = repo.lock(&cfg);
                let locked: Vec<&str> = lock.files.values().map(|f| f.anchor.as_str()).collect();
                assert_eq!(locked, ["file:src/lib.rs"], "{yaml}, {ply_toml:?}");
                let state = LockState::Loaded(lock);
                assert_eq!(codes(&repo.check(&cfg, &state)), [""; 0], "{yaml}");

                repo.write("src/lib.rs", "pub fn charge(amount: i64) {}\n");
                let drifted = repo.check(&cfg, &state);
                assert_eq!(codes(&drifted), ["W_FILE_DRIFT"], "{yaml}, {ply_toml:?}");
                assert!(!drifted.passes(true), "{yaml}");

                write(&repo, yaml, "#[[file:src/gone.rs]]");
                let broken = repo.check(&cfg, &LockState::Loaded(repo.lock(&cfg)));
                assert_eq!(codes(&broken), ["E_BROKEN_ANCHOR"], "{yaml}, {ply_toml:?}");
            }
        }

        // What decides is the authority that the doc ends up with, and not a
        // word in its frontmatter or the name of its folder.
        let repo = Repo::new("advisory-references");
        let cfg = repo.cfg();
        write(
            &repo,
            "kind: invariant\nauthority: advisory",
            "#[[file:src/gone.rs]]",
        );
        repo.write(
            ".kiro/steering/contracts/api.md",
            "# API\n\nSee #[[file:src/gone.rs]].\n",
        );
        repo.write(
            ".kiro/steering/old.md",
            "---\nauthority: historical\n---\n# Old\n\nSee #[[file:src/gone.rs]].\n",
        );
        let kg = repo.graph(&cfg);
        assert_eq!(kg.docs.len(), 3);
        assert!(kg.docs.values().all(|doc| doc.anchors.is_empty()));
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
        assert_eq!(
            note.message,
            "`openspec` exists and `docs` doesn't list it, so Ply reads no docs in it"
        );
        let help = note.help.as_deref().unwrap();
        assert!(help.contains("add \"openspec\" to `docs`"), "{help}");

        // Turning off the preset that the note names keeps the others on.
        repo.write(".kiro/specs/pay/requirements.md", "# Pay\n");
        repo.write(".kiro/steering/tech.md", "# Tech\n");
        let (_, report) = found("[project]\ndocs = [\"docs\"]\n");
        let both = ["N_PRESET_ROOT_NOT_LISTED", "N_PRESET_ROOT_NOT_LISTED"];
        assert_eq!(codes(&report), both);
        let kiro = &report.diagnostics[1];
        assert_eq!(
            kiro.message,
            "`.kiro/specs` and `.kiro/steering` exist and `docs` doesn't list them, \
             so Ply reads no docs in them"
        );
        let help = kiro.help.as_deref().unwrap();
        let add = "add \".kiro/specs\" and \".kiro/steering\" to `docs`";
        assert!(help.contains(add), "{help}");
        let off = "presets = [\"openspec\", \"speckit\"]";
        assert!(help.contains(off), "{help}");
        let (_, report) = found(&format!("[project]\ndocs = [\"docs\"]\n[sources]\n{off}\n"));
        assert_eq!(codes(&report), ["N_PRESET_ROOT_NOT_LISTED"]);
        assert!(report.diagnostics[0].message.contains("`openspec`"));
        // A list that names one of a preset's folders chose to leave out the
        // others.
        let (_, report) = found("[project]\ndocs = [\"openspec\", \".kiro/specs\"]\n");
        assert!(
            !report.has("N_PRESET_ROOT_NOT_LISTED"),
            "{:?}",
            codes(&report)
        );
        fs::remove_dir_all(repo.root.join(".kiro")).unwrap();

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
