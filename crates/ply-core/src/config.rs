use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::sources::SourcesConfig;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
pub struct ProjectConfig {
    #[serde(default = "default_project_name")]
    pub name: String,
    #[serde(default = "default_doc_roots")]
    pub docs: Vec<String>,
    #[serde(default = "default_code_roots")]
    pub code: Vec<String>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            name: default_project_name(),
            docs: default_doc_roots(),
            code: default_code_roots(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
pub struct FederationConfig {
    pub registry: Option<String>,
    pub publish_on_branch: Option<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, FederationDependency>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

impl PlyConfig {
    /// The doc roots to walk: the configured roots, plus each enabled preset's
    /// root when one of its marker folders exists and no listed root already
    /// covers it. A repository with no preset folder gets exactly the
    /// configured roots.
    pub fn doc_roots(&self, repo_root: &Path) -> Vec<String> {
        let mut roots = self.project.docs.clone();
        for preset in &self.sources.presets {
            let root = preset.root();
            let present = preset
                .markers()
                .iter()
                .any(|marker| repo_root.join(marker).is_dir());
            let covered = roots
                .iter()
                .any(|r| ply_ast::path_matches(Path::new(root), r));
            if present && !covered {
                roots.push(root.to_string());
            }
        }
        roots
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
