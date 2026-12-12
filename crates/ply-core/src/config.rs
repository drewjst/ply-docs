use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use ply_ast::path_matches;
use serde::{Deserialize, Serialize};

use crate::config_diff::plain_root;
use crate::sources::{Preset, SourcesConfig};

// Every section rejects keys it doesn't know. A misspelled key such as
// `doc = ["design"]` would otherwise be ignored, the default doc roots would
// apply, and the docs it meant to list would never be checked.

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlyConfig {
    #[serde(default)]
    pub project: ProjectConfig,
    #[serde(default)]
    pub drift: DriftConfig,
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub federation: FederationConfig,
    /// Path rules that set a doc's kind, status, and locking from its path.
    #[serde(default)]
    pub sources: SourcesConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "RawProjectConfig")]
pub struct ProjectConfig {
    pub name: String,
    pub docs: Vec<String>,
    /// Whether `ply.toml` lists `docs` itself. A listed `docs` is exact, so a
    /// preset adds its root only to the default roots.
    #[serde(skip_serializing)]
    pub docs_is_explicit: bool,
    pub code: Vec<String>,
    /// Whether `ply.toml` lists `code` itself. When it doesn't, `code` holds
    /// the default roots, which are a guess about the layout, so `ply check`
    /// doesn't report a default root that doesn't exist.
    #[serde(skip_serializing)]
    pub code_is_explicit: bool,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            name: default_project_name(),
            docs: default_doc_roots(),
            docs_is_explicit: false,
            code: default_code_roots(),
            code_is_explicit: false,
        }
    }
}

/// `[project]` as `ply.toml` spells it. `docs` and `code` stay optional here
/// so that [`ProjectConfig::docs_is_explicit`] and
/// [`ProjectConfig::code_is_explicit`] can tell a listed value from the
/// default one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProjectConfig {
    #[serde(default = "default_project_name")]
    name: String,
    docs: Option<Vec<String>>,
    code: Option<Vec<String>>,
}

impl From<RawProjectConfig> for ProjectConfig {
    fn from(raw: RawProjectConfig) -> Self {
        Self {
            name: raw.name,
            docs_is_explicit: raw.docs.is_some(),
            docs: raw.docs.unwrap_or_else(default_doc_roots),
            code_is_explicit: raw.code.is_some(),
            code: raw.code.unwrap_or_else(default_code_roots),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriftConfig {
    #[serde(default = "default_error")]
    pub broken_anchor: String,
    #[serde(default = "default_error")]
    pub signature_drift: String,
    #[serde(default = "default_warn")]
    pub body_drift: String,
    /// Severity of body drift on non-binding docs (advisory, historical, ephemeral).
    #[serde(default = "default_note")]
    pub advisory_body_drift: String,
    /// Severity of a content change in a file that a `[[file:...]]` anchor names.
    #[serde(default = "default_warn")]
    pub file_drift: String,
}

impl Default for DriftConfig {
    fn default() -> Self {
        Self {
            broken_anchor: default_error(),
            signature_drift: default_error(),
            body_drift: default_warn(),
            advisory_body_drift: default_note(),
            file_drift: default_warn(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    #[serde(default = "default_budget")]
    pub default_token_budget: usize,
    #[serde(default = "default_exclude_kinds")]
    pub exclude_kinds: Vec<String>,
    #[serde(default = "default_always_kinds")]
    pub always_include_kinds: Vec<String>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            default_token_budget: default_budget(),
            exclude_kinds: default_exclude_kinds(),
            always_include_kinds: default_always_kinds(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FederationConfig {
    pub registry: Option<String>,
    pub publish_on_branch: Option<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, FederationDependency>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FederationDependency {
    pub package: String,
    pub version: String,
}

fn default_project_name() -> String {
    "unnamed-repo".to_string()
}

fn default_doc_roots() -> Vec<String> {
    vec!["docs".to_string(), "rfcs".to_string(), "adrs".to_string()]
}

fn default_code_roots() -> Vec<String> {
    vec![
        "src".to_string(),
        "crates".to_string(),
        "packages".to_string(),
    ]
}

fn default_error() -> String {
    "error".to_string()
}

fn default_warn() -> String {
    "warn".to_string()
}

fn default_note() -> String {
    "note".to_string()
}

fn default_budget() -> usize {
    6000
}

fn default_exclude_kinds() -> Vec<String> {
    vec!["scratch".to_string()]
}

fn default_always_kinds() -> Vec<String> {
    vec!["invariant".to_string(), "contract".to_string()]
}

impl PlyConfig {
    /// Loads `ply.toml` if present, or falls back to zero-ceremony defaults.
    pub fn load_or_default(repo_root: &Path) -> Result<Self> {
        let path = repo_root.join("ply.toml");
        if !path.exists() {
            let mut cfg = Self::default();
            if let Some(name) = repo_root
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .or_else(|| {
                    repo_root
                        .canonicalize()
                        .ok()
                        .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
                })
            {
                cfg.project.name = name;
            }
            return Ok(cfg);
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let cfg: Self =
            toml::from_str(&raw).with_context(|| format!("failed to parse {}", path.display()))?;
        Ok(cfg)
    }

    /// Parses the text of a `ply.toml`, such as the one at another commit.
    pub fn parse(raw: &str) -> Result<Self> {
        Ok(toml::from_str(raw)?)
    }
}

impl PlyConfig {
    /// The doc roots to walk. A `docs` that `ply.toml` lists is exact. The
    /// default roots also get the folders of each enabled preset whose tool the
    /// repository uses, so a repository that uses none gets exactly the
    /// defaults.
    pub fn doc_roots(&self, repo_root: &Path) -> Vec<String> {
        let mut roots = self.project.docs.clone();
        if !self.project.docs_is_explicit {
            roots.extend(self.unlisted_preset_roots(repo_root));
        }
        roots
    }

    /// The folders of [`PlyConfig::unlisted_presets`], in one list.
    pub fn unlisted_preset_roots(&self, repo_root: &Path) -> Vec<String> {
        self.unlisted_presets(repo_root)
            .into_iter()
            .flat_map(|(_, roots)| roots)
            .map(str::to_string)
            .collect()
    }

    /// Each enabled preset that `docs` leaves out, with its folders that exist.
    /// An entry of `docs` that covers one of a preset's folders, or names a
    /// folder inside one, such as `openspec/specs`, means that the author chose
    /// which part to read.
    pub fn unlisted_presets(&self, repo_root: &Path) -> Vec<(Preset, Vec<&'static str>)> {
        let listed = |root: &&str| {
            self.project.docs.iter().any(|r| {
                let listed = plain_root(r);
                path_matches(Path::new(root), &listed) || path_matches(Path::new(&listed), root)
            })
        };
        let mut unlisted: Vec<(Preset, Vec<&'static str>)> = Vec::new();
        for preset in &self.sources.presets {
            let roots = preset.roots_in(repo_root);
            let seen = unlisted.iter().any(|(p, _)| p == preset);
            if !roots.is_empty() && !seen && !roots.iter().any(listed) {
                unlisted.push((*preset, roots));
            }
        }
        unlisted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guarantee 1 of `inv/zero-ceremony`: a repo with no `ply.toml` works,
    /// with defaults that find the conventional doc and code directories.
    #[test]
    fn loads_defaults_when_ply_toml_is_absent() {
        let dir = std::env::temp_dir().join(format!("ply-cfg-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = PlyConfig::load_or_default(&dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();

        assert!(cfg.project.docs.contains(&"docs".to_string()));
        assert!(cfg.project.code.contains(&"src".to_string()));
        assert_eq!(cfg.drift.signature_drift, "error");
        assert_eq!(cfg.agent.exclude_kinds, vec!["scratch"]);
    }

    /// A misspelled key was ignored. `doc` instead of `docs` left the
    /// default doc roots in place, so the docs it named were never checked
    /// and a binding contract among them could never fail. Each misspelling
    /// must stop the run and name the key and the file.
    #[test]
    fn a_misspelled_key_in_ply_toml_is_an_error() {
        let dir = std::env::temp_dir().join(format!("ply-cfg-typo-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (raw, key) in [
            ("[project]\ndoc = [\"design\"]\n", "doc"),
            ("[drift]\nbody-drift = \"off\"\n", "body-drift"),
            (
                "[agent]\nalways_include_kind = [\"spec\"]\n",
                "always_include_kind",
            ),
            ("[project]\ndocs = [\"docs\"]\n[drfit]\n", "drfit"),
            (
                "[federation.dependencies]\nbilling = { package = \"b\", verison = \"1\" }\n",
                "verison",
            ),
        ] {
            fs::write(dir.join("ply.toml"), raw).unwrap();
            let err = format!("{:#}", PlyConfig::load_or_default(&dir).unwrap_err());
            assert!(err.contains("ply.toml"), "{err}");
            assert!(err.contains(&format!("unknown field `{key}`")), "{err}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `ply check` names a code root that doesn't exist only when `ply.toml`
    /// lists it, so the config must tell a listed `code` from the defaults,
    /// even when the list equals them. The flag is never written: `ply init`
    /// serializes the config, and an unknown key would fail the next load.
    #[test]
    fn docs_is_explicit_only_when_ply_toml_lists_docs() {
        let parsed = |raw: &str| PlyConfig::parse(raw).unwrap();
        assert!(!PlyConfig::default().project.docs_is_explicit);
        for raw in ["", "[project]\n", "[project]\ncode = [\"src\"]\n"] {
            let cfg = parsed(raw);
            assert!(!cfg.project.docs_is_explicit, "{raw:?}");
            assert_eq!(cfg.project.docs, default_doc_roots(), "{raw:?}");
        }
        let listed = parsed("[project]\ndocs = [\"docs\", \"rfcs\", \"adrs\"]\n");
        assert!(listed.project.docs_is_explicit);

        // `ply init` writes the config out, and what it writes must load.
        let written = toml::to_string_pretty(&PlyConfig::default()).unwrap();
        assert!(!written.contains("docs_is_explicit"), "{written}");
        assert!(parsed(&written).project.docs_is_explicit);
    }

    #[test]
    fn code_is_explicit_only_when_ply_toml_lists_code() {
        let parsed = |raw: &str| -> PlyConfig { toml::from_str(raw).unwrap() };
        let defaults = PlyConfig::default().project.code;

        assert!(!PlyConfig::default().project.code_is_explicit);
        for raw in [
            "",
            "[project]\nname = \"x\"\n",
            "[drift]\nbody_drift = \"off\"\n",
        ] {
            let cfg = parsed(raw);
            assert!(!cfg.project.code_is_explicit, "{raw:?}");
            assert_eq!(cfg.project.code, defaults, "{raw:?}");
        }
        for (raw, code) in [
            ("[project]\ncode = [\".\"]\n", vec!["."]),
            ("[project]\ncode = []\n", vec![]),
            (
                "[project]\ncode = [\"src\", \"crates\", \"packages\"]\n",
                vec!["src", "crates", "packages"],
            ),
        ] {
            let cfg = parsed(raw);
            assert!(cfg.project.code_is_explicit, "{raw:?}");
            assert_eq!(cfg.project.code, code, "{raw:?}");
        }

        let written = toml::to_string_pretty(&parsed("[project]\ncode = [\".\"]\n")).unwrap();
        assert!(!written.contains("code_is_explicit"), "{written}");
        assert!(parsed(&written).project.code_is_explicit);
    }

    #[test]
    fn loads_repo_name_from_canonical_dot_path_when_ply_toml_is_absent() {
        let dir = std::env::temp_dir().join(format!("ply-cfg-dot-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dot = dir.join(".");
        let cfg = PlyConfig::load_or_default(&dot).unwrap();
        let expected = dir.file_name().unwrap().to_str().unwrap().to_string();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(cfg.project.name, expected);
    }
}
