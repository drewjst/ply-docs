#!/bin/sh
set -e
perl -0pi -e '
  s/(    Graph \{\n        #\[arg\(long\)\]\n        json: bool,\n)/$1        #[arg(long)]\n        summary: bool,\n/ or die "variant";
  s/Commands::Graph \{ json \} => cmd_graph\(&root, json\)/Commands::Graph { json, summary } => cmd_graph(&root, json, summary)/ or die "arm";
  s/fn cmd_graph\(root: &Path, json_out: bool\) -> Result<ExitCode> \{\n    let cfg = PlyConfig::load_or_default\(root\)\?;\n    let kg = KnowledgeGraph::build_from_repo\(root, &cfg\)\?;\n/fn cmd_graph(root: &Path, json_out: bool, summary: bool) -> Result<ExitCode> {\n    let cfg = PlyConfig::load_or_default(root)?;\n    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;\n    if summary {\n        let anchors: usize = kg.docs.values().map(|d| d.anchors.len()).sum();\n        println!("docs={} anchors={anchors}", kg.docs.len());\n        return Ok(ExitCode::SUCCESS);\n    }\n/ or die "fn";
' crates/ply-cli/src/main.rs
