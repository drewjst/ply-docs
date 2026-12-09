#!/bin/sh
# `ply list` puts binding docs first, as ADR-004 says.
set -e
cat > "$TMPDIR/list.rs" <<'RS'
fn cmd_list(root: &Path) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let mut docs: Vec<_> = kg.docs.values().collect();
    docs.sort_by(|a, b| SORT);
    for doc in docs {
        println!("{}\t{}\t{:?}", doc.id, doc.kind.as_str(), doc.authority);
    }
    Ok(ExitCode::SUCCESS)
}
RS
sort=${LIST_SORT:-(!a.is_binding(), \&a.id).cmp(\&(!b.is_binding(), \&b.id))}
perl -pi -e "s/SORT/$sort/" "$TMPDIR/list.rs"
sh "$CONTROLS/add-command.sh" '/// List every doc with its kind and authority.
    List,' 'Commands::List => cmd_list(&root),' "$TMPDIR/list.rs"
