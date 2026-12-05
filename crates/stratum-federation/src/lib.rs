use serde::{Deserialize, Serialize};
use stratum_core::{Authority, DocKind, KnowledgeGraph};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContractManifest {
    pub schema_version: u32,
    pub package: String,
    pub contracts: Vec<ExportedContract>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedContract {
    pub id: String,
    pub title: String,
    pub kind: DocKind,
    pub authority: Authority,
    pub version: String,
    pub content_hash: String,
    pub anchors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FederationLock {
    #[serde(default)]
    pub package: Vec<LockedPackage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    pub manifest_digest: String,
    pub contracts: Vec<String>,
}

/// Builds a `stratum-manifest.json` containing every document marked `export: true`.
pub fn build_manifest(package_name: &str, kg: &KnowledgeGraph) -> ContractManifest {
    let mut contracts: Vec<ExportedContract> = kg
        .docs
        .values()
        .filter(|d| d.export)
        .map(|d| ExportedContract {
            id: d.id.clone(),
            title: d.title.clone(),
            kind: d.kind,
            authority: d.authority,
            version: d.version.clone().unwrap_or_else(|| "0.1.0".to_string()),
            content_hash: d.content_hash.clone(),
            anchors: d.anchors.iter().map(|a| a.raw.clone()).collect(),
        })
        .collect();

    contracts.sort_by(|a, b| a.id.cmp(&b.id));

    ContractManifest {
        schema_version: 1,
        package: package_name.to_string(),
        contracts,
    }
}
