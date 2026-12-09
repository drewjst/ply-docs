#!/bin/sh
# `ply show` exits with 2 for an unknown ID, as ADR-004 says.
set -e
cat > "$TMPDIR/show.rs" <<'RS'
fn cmd_show(root: &Path, id: &str) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    match kg.docs.get(id) {
        Some(doc) => {
            print!("{}", fs::read_to_string(root.join(&doc.path))?);
            Ok(ExitCode::SUCCESS)
        }
        None => {
            eprintln!("error: no doc has the ID `{id}`");
            Ok(ExitCode::from(CODE))
        }
    }
}
RS
perl -pi -e "s/CODE/${SHOW_EXIT:-2}/" "$TMPDIR/show.rs"
sh "$CONTROLS/add-command.sh" '/// Print the Markdown of the doc with this ID.
    Show { id: String },' 'Commands::Show { id } => cmd_show(&root, &id),' "$TMPDIR/show.rs"
