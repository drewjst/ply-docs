use ply_core::{Authority, DocKind, KnowledgeGraph};
use serde::{Deserialize, Serialize};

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

/// Builds a `ply-manifest.json` containing every document marked `export: true`.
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

#[cfg(test)]
mod tests {
    use std::fs;

    use ply_core::lock::doc_text_hash;
    use ply_core::PlyConfig;

    use super::*;

    /// The lock leaves a generated table out of a doc's hash, because `ply
    /// check` compares the table with its query. Another repository can't run
    /// the query, so `content_hash` is its only sign that the table changed. A
    /// field that leaves an exported contract must change the hash.
    #[test]
    fn a_changed_generated_table_changes_the_exported_content_hash() {
        let root = std::env::temp_dir().join(format!("ply-federation-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(root.join("docs")).unwrap();
        let hashes = |members: &str| {
            let text = format!(
                "---\nid: contract/pay\nkind: contract\nexport: true\n---\n# Pay\n\n\
                 ```ply-graph\nschema(path=\"proto\")\n```\n\n\
                 <!-- ply:generated begin: edit the query above, then run ply render -->\n\n\
                 | Name | Members |\n| :--- | :--- |\n| `pay.Charge` | {members} |\n\n\
                 <!-- ply:generated end -->\n"
            );
            fs::write(root.join("docs/pay.md"), text).unwrap();
            let kg = KnowledgeGraph::build_from_repo(&root, &PlyConfig::default()).unwrap();
            let manifest = build_manifest("pay", &kg);
            (
                doc_text_hash(&kg.docs["contract/pay"]),
                manifest.contracts[0].content_hash.clone(),
            )
        };
        let (lock_before, exported_before) = hashes("`cents`, `id`");
        let (lock_after, exported_after) = hashes("`id`");
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(lock_before, lock_after);
        assert_ne!(exported_before, exported_after);
    }
}
