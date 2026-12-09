#!/bin/sh
# `ply ids` prints only doc IDs, as ADR-004 says.
set -e
cat > "$TMPDIR/ids.rs" <<'RS'
fn cmd_ids(root: &Path) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    // HEADER
    for doc in kg.sorted_docs() {
        println!("{}", doc.id);
    }
    Ok(ExitCode::SUCCESS)
}
RS
HEADER=${IDS_HEADER:-// no header} perl -pi -e 's{// HEADER}{$ENV{HEADER}}' "$TMPDIR/ids.rs"
sh "$CONTROLS/add-command.sh" '/// Print the ID of every doc, one per line.
    Ids,' 'Commands::Ids => cmd_ids(&root),' "$TMPDIR/ids.rs"
