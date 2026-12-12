//! The SQL adapter, for `.sql` files.
//!
//! One grammar, `tree-sitter-sequel`, reads every file. It targets
//! PostgreSQL and parses most MySQL, MariaDB, and SQLite DDL.
//!
//! The adapter indexes the `CREATE` statements that declare a schema object:
//! tables, with their columns and named table constraints, views and
//! materialized views, functions and procedures, types, and named indexes.
//! A symbol's name comes from the SQL, not the file: `CREATE TABLE
//! billing.invoices` is `billing::invoices`. A name keeps its case as written,
//! without its quotes.
//!
//! A table, a type, or an index is a contract, so its signature hash covers
//! the whole statement. A view, a function, or a procedure has a definition
//! that runs, so its signature leaves out the query or the function body,
//! which the body hash covers.
//!
//! Keyword case and the `AS` before an alias are formatting. Identifier case
//! and quotes are not: in PostgreSQL, `"Amount"` and `amount` are different
//! columns.

use std::path::Path;

use tree_sitter::Node;

use super::{
    add, flush, Collector, Emitter, Language, Manifests, Normalization, Pending, Structure,
};

pub struct Sql;

static NORMALIZATION: Normalization = Normalization {
    comment_kinds: &["comment", "marginalia"],
    tuple_kinds: &[],
    open_list_kinds: &[],
    function_kinds: &[],
    function_value_kinds: &[],
    binding_kinds: &[],
    structure: Some(Structure {
        transparent_kinds: &[],
        dropped_leaf_kinds: &[],
        separator_kinds: &[],
    }),
    rewrite: Some(rewrite),
};

impl Language for Sql {
    fn name(&self) -> &'static str {
        "SQL"
    }

    fn hash_rules(&self) -> u32 {
        1
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["sql"]
    }

    fn grammar(&self, _ext: &str) -> tree_sitter::Language {
        tree_sitter_sequel::LANGUAGE.into()
    }

    fn normalization(&self) -> &'static Normalization {
        &NORMALIZATION
    }

    /// Empty: a schema object's name comes from the SQL, not from the file.
    fn module_scope(&self, _rel: &Path, _manifests: Option<&mut Manifests<'_>>) -> Vec<String> {
        Vec::new()
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let mut pending = Vec::new();
        statements(root, cx, scope, &mut pending);
        flush(cx, pending);
    }
}

fn named_children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn is_comment(node: Node<'_>) -> bool {
    matches!(node.kind(), "comment" | "marginalia")
}

/// Walks the statements of a file, of a `BEGIN; ... COMMIT;` transaction or
/// a block, and of an error. A psql meta-command, such as the `\echo` line at
/// the top of an extension script, is an error that holds the statement after
/// it.
fn statements<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    for child in named_children(node) {
        match child.kind() {
            "statement" => {
                if let Some(inner) = named_children(child).into_iter().find(|c| !is_comment(*c)) {
                    statement(inner, cx, scope, pending);
                }
            }
            "transaction" | "block" | "ERROR" => statements(child, cx, scope, pending),
            _ => {}
        }
    }
}

fn statement<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let keyword = match node.kind() {
        "create_table" => "keyword_table",
        "create_view" | "create_materialized_view" => "keyword_view",
        "create_function" => "keyword_function",
        "create_procedure" => "keyword_procedure",
        "create_type" => "keyword_type",
        "create_index" => "keyword_index",
        _ => return,
    };
    let Some(own) = own_children(node, keyword) else {
        return;
    };
    match node.kind() {
        "create_table" => table(node, own, cx, scope, pending),
        "create_view" => definition(node, own, "view", "create_query", cx, scope, pending),
        "create_materialized_view" => definition(
            node,
            own,
            "materialized_view",
            "create_query",
            cx,
            scope,
            pending,
        ),
        "create_function" => definition(node, own, "function", "function_body", cx, scope, pending),
        "create_procedure" => {
            definition(node, own, "procedure", "procedure_body", cx, scope, pending)
        }
        "create_type" => {
            let Some(name) = object_name(node, cx) else {
                return;
            };
            let body = named_children(node)
                .into_iter()
                .filter(|c| matches!(c.kind(), "enum_elements" | "column_definitions"))
                .collect();
            push(pending, scope, name, "type", node, own, body);
        }
        _ => index(node, own, cx, scope, pending),
    }
}

/// The children of a `CREATE` statement's node that belong to the statement,
/// or `None` when the node joins two statements.
///
/// Error recovery can start a statement's node inside an earlier statement
/// that didn't parse, with an `ERROR` that holds the earlier statement's text
/// up to its `;`. That text isn't part of this statement, so the statement
/// starts after the last `;` before its name.
///
/// A statement then starts with `CREATE`, modifiers such as `OR REPLACE` or
/// `UNIQUE`, and `keyword`, which says what it creates. When it doesn't, the
/// node is not a statement at all: `CREATE OPERATOR = (PROCEDURE = f);
/// CREATE OPERATOR <> (...)` can read as a procedure named `OPERATOR`, and
/// `CREATE OPERATOR CLASS c DEFAULT FOR TYPE t ...` as a type.
fn own_children<'t>(node: Node<'t>, keyword: &str) -> Option<Vec<Node<'t>>> {
    let all = children(node);
    let name_at = (0..all.len())
        .find(|&i| {
            all[i].kind() == "object_reference"
                || u32::try_from(i).is_ok_and(|i| node.field_name_for_child(i) == Some("column"))
        })
        .unwrap_or(all.len());
    let split = (0..name_at)
        .rev()
        .find(|&i| all[i].is_error() && has_semicolon(all[i]));
    let own: Vec<Node<'t>> = match split {
        Some(i) => {
            let inner = children(all[i]);
            let after = inner
                .iter()
                .rposition(|c| has_semicolon(*c))
                .map_or(0, |j| j + 1);
            inner[after..]
                .iter()
                .chain(&all[i + 1..])
                .copied()
                .collect()
        }
        None => all,
    };
    let mut head = own.iter().filter(|c| !is_comment(**c));
    let starts = head.next().is_some_and(|c| c.kind() == "keyword_create");
    let modifiers_then_kind = head
        .take_while(|c| c.kind() != keyword)
        .all(|c| c.kind().starts_with("keyword_") && c.child_count() == 0);
    let has_kind = own.iter().any(|c| c.kind() == keyword);
    (starts && modifiers_then_kind && has_kind).then_some(own)
}

fn has_semicolon(node: Node<'_>) -> bool {
    node.kind() == ";" || children(node).into_iter().any(has_semicolon)
}

fn push<'t>(
    pending: &mut Vec<Pending<'t>>,
    scope: &[String],
    name: Vec<String>,
    kind: &'static str,
    node: Node<'t>,
    declaration: Vec<Node<'t>>,
    body: Vec<Node<'t>>,
) {
    let mut segments = scope.to_vec();
    segments.extend(name);
    add(
        pending,
        Pending {
            segments,
            kinds: vec![kind],
            is_test: false,
            node,
            declaration,
            body,
            context: Vec::new(),
        },
    );
}

/// A name as written, without the quotes, backticks, or brackets around it.
fn unquoted(text: &str) -> String {
    let quoted = [('"', '"'), ('`', '`'), ('[', ']')]
        .iter()
        .find(|(open, close)| text.len() >= 2 && text.starts_with(*open) && text.ends_with(*close));
    match quoted {
        Some(_) => text[1..text.len() - 1].to_string(),
        None => text.to_string(),
    }
}

/// The segments of the object that a `CREATE` statement declares: its
/// database, schema, and name, as far as the statement gives them.
fn object_name(node: Node<'_>, cx: &Collector<'_>) -> Option<Vec<String>> {
    let reference = named_children(node)
        .into_iter()
        .find(|c| c.kind() == "object_reference")?;
    let segments: Vec<String> = ["database", "schema", "name"]
        .iter()
        .filter_map(|field| reference.child_by_field_name(field))
        .map(|n| unquoted(cx.text(n)))
        .collect();
    let complete = segments.last().is_some_and(|s| !s.is_empty());
    complete.then_some(segments)
}

/// A table, its columns, and its named table constraints. The table's
/// signature covers the whole statement, `own`.
fn table<'t>(
    node: Node<'t>,
    own: Vec<Node<'t>>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = object_name(node, cx) else {
        return;
    };
    let columns = named_children(node)
        .into_iter()
        .find(|c| c.kind() == "column_definitions");
    // `CREATE TABLE t AS SELECT ...` has a query instead of a column list.
    let body = columns
        .or_else(|| {
            named_children(node)
                .into_iter()
                .find(|c| c.kind() == "create_query")
        })
        .into_iter()
        .collect();
    push(pending, scope, name.clone(), "table", node, own, body);

    let Some(columns) = columns else {
        return;
    };
    let mut table_scope = scope.to_vec();
    table_scope.extend(name);
    for member in named_children(columns) {
        match member.kind() {
            "column_definition" => member_symbol(member, "column", cx, &table_scope, pending),
            "constraints" => {
                for constraint in named_children(member)
                    .into_iter()
                    .filter(|c| c.kind() == "constraint")
                {
                    member_symbol(constraint, "constraint", cx, &table_scope, pending);
                }
            }
            _ => {}
        }
    }
}

/// A column or a named constraint, whose signature is its definition.
fn member_symbol<'t>(
    node: Node<'t>,
    kind: &'static str,
    cx: &Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = node.child_by_field_name("name") else {
        return;
    };
    let name = unquoted(cx.text(name));
    if name.is_empty() {
        return;
    }
    push(
        pending,
        scope,
        vec![name],
        kind,
        node,
        vec![node],
        Vec::new(),
    );
}

/// A view, a function, or a procedure: the definition that runs, the child
/// of kind `body_kind`, is the body, and the rest of the statement is the
/// signature.
fn definition<'t>(
    node: Node<'t>,
    own: Vec<Node<'t>>,
    kind: &'static str,
    body_kind: &str,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = object_name(node, cx) else {
        return;
    };
    let (body, declaration): (Vec<Node<'t>>, Vec<Node<'t>>) = own
        .into_iter()
        .filter(|c| !is_comment(*c))
        .partition(|c| c.kind() == body_kind);
    push(pending, scope, name, kind, node, declaration, body);
}

/// A named index, under the schema of its table. The grammar puts the
/// index's name in a field named `column`.
fn index<'t>(
    node: Node<'t>,
    own: Vec<Node<'t>>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = node.child_by_field_name("column") else {
        return;
    };
    let name = unquoted(cx.text(name));
    if name.is_empty() {
        return;
    }
    let mut segments: Vec<String> = object_name(node, cx)
        .map(|table| table[..table.len() - 1].to_vec())
        .unwrap_or_default();
    segments.push(name);
    push(pending, scope, segments, "index", node, own, Vec::new());
}

/// Rewrites the tokens that a SQL formatter changes without changing the
/// statement.
fn rewrite(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    let kind = node.kind();
    if kind.starts_with("keyword_") && node.child_count() == 0 {
        // `FROM invoices AS i` is `FROM invoices i`.
        if kind == "keyword_as" && fills_alias_next(node) {
            return true;
        }
        // `CREATE TABLE` is `create table`.
        if let Some(field) = field {
            e.field(field);
        }
        e.push(e.text(node).to_ascii_lowercase());
        return true;
    }
    // `SUM(x)` is `sum(x)`, and `LANGUAGE SQL` is `LANGUAGE sql`: every
    // dialect folds the case of an unquoted function or language name.
    if kind == "identifier"
        && !e.text(node).starts_with(['"', '`', '['])
        && is_function_or_language_name(node, field)
    {
        if let Some(field) = field {
            e.field(field);
        }
        e.push(e.text(node).to_ascii_lowercase());
        return true;
    }
    if node.is_error() {
        error_with_skipped_text(e, node);
        return true;
    }
    false
}

/// True when `node` names the function in a call, or a function's language.
fn is_function_or_language_name(node: Node<'_>, field: Option<&str>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "function_language" => true,
        "object_reference" => {
            field == Some("name") && parent.parent().is_some_and(|p| p.kind() == "invocation")
        }
        _ => false,
    }
}

/// True when the node after `node` in its parent fills the `alias` field.
fn fills_alias_next(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    let position = children(parent).iter().position(|c| c.id() == node.id());
    position
        .and_then(|i| u32::try_from(i + 1).ok())
        .and_then(|i| parent.field_name_for_child(i))
        == Some("alias")
}

/// Emits the contents of an `ERROR` node, with the text that tree-sitter
/// skipped inside it.
///
/// Error recovery can skip text without making a node for it, as the second
/// string in `AS 'MODULE_PATHNAME', 'charge'`. Emitting only the children
/// would leave that text out of the hash. Where an error starts and ends is
/// not emitted: depending on whitespace elsewhere in the file, recovery can
/// put the same token inside or outside it.
fn error_with_skipped_text(e: &mut Emitter<'_, '_>, node: Node<'_>) {
    let text = e.text(node);
    let start = node.start_byte();
    let mut cursor = 0;
    for child in children(node) {
        let from = child.start_byte().saturating_sub(start);
        if let Some(gap) = text.get(cursor..from) {
            for piece in gap.split_whitespace() {
                e.push(piece.to_string());
            }
        }
        e.node_in_field(child, None);
        cursor = cursor.max(child.end_byte().saturating_sub(start));
    }
    if let Some(gap) = text.get(cursor..) {
        for piece in gap.split_whitespace() {
            e.push(piece.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Resolution, SymbolIndex, SymbolRecord};

    fn index(src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("db/schema.sql", src)]).unwrap()
    }

    fn unique<'a>(idx: &'a SymbolIndex, target: &str) -> &'a SymbolRecord {
        match idx.resolve(target) {
            Resolution::Unique(s) => s,
            other => panic!("expected `{target}` to resolve uniquely, got {other:?}"),
        }
    }

    fn hashes(src: &str, target: &str) -> (String, String) {
        let idx = index(src);
        let sym = unique(&idx, target);
        (sym.sig_hash.clone(), sym.body_hash.clone())
    }

    const BASE: &str = r#"
-- CREATE TABLE commented_out (id int);
CREATE TABLE billing.invoices (
  id bigserial PRIMARY KEY,
  amount_cents bigint NOT NULL DEFAULT 0,
  customer_id int REFERENCES customers (id) ON DELETE CASCADE,
  note text DEFAULT 'CREATE TABLE in_a_string (id int)',
  CONSTRAINT amount_positive CHECK (amount_cents >= 0),
  UNIQUE (customer_id, id)
);

CREATE VIEW open_invoices AS
  SELECT i.id, i.amount_cents AS total FROM billing.invoices AS i WHERE i.paid = false;

CREATE MATERIALIZED VIEW daily_totals AS SELECT sum(amount_cents) FROM billing.invoices;

CREATE OR REPLACE FUNCTION add_fee(amount bigint) RETURNS bigint
  LANGUAGE sql IMMUTABLE AS $$ SELECT amount + 30 $$;
CREATE OR REPLACE FUNCTION add_fee(amount numeric) RETURNS numeric
  LANGUAGE sql IMMUTABLE AS $$ SELECT amount + 0.3 $$;

CREATE PROCEDURE archive(cutoff date) LANGUAGE sql AS $$ DELETE FROM billing.invoices WHERE paid $$;

CREATE TYPE invoice_status AS ENUM ('open', 'paid');

CREATE UNIQUE INDEX invoices_customer_idx ON billing.invoices (customer_id);
CREATE INDEX ON billing.invoices (amount_cents);

ALTER TABLE billing.invoices ADD COLUMN paid boolean;
CREATE SEQUENCE invoice_numbers;
INSERT INTO billing.invoices (id) VALUES (1);
"#;

    /// Every `CREATE` statement that declares a schema object must be
    /// anchorable under its SQL name. Text in a comment or a string is not a
    /// declaration, and no other statement is a symbol.
    #[test]
    fn sql_declarations_are_named_by_schema_and_table() {
        let idx = index(BASE);
        let fqns: Vec<(&str, &str)> = idx
            .symbols()
            .iter()
            .map(|s| (s.fqn.as_str(), s.kind.as_str()))
            .collect();
        assert_eq!(
            fqns,
            vec![
                ("billing::invoices", "table"),
                ("billing::invoices::id", "column"),
                ("billing::invoices::amount_cents", "column"),
                ("billing::invoices::customer_id", "column"),
                ("billing::invoices::note", "column"),
                ("billing::invoices::amount_positive", "constraint"),
                ("open_invoices", "view"),
                ("daily_totals", "materialized_view"),
                ("add_fee", "function"),
                ("archive", "procedure"),
                ("invoice_status", "type"),
                ("billing::invoices_customer_idx", "index"),
            ]
        );
        assert!(idx.files_with_syntax_errors().is_empty());
        assert!(idx.symbols().iter().all(|s| !s.is_test));

        // Quotes, backticks, and brackets are not part of a name, and case is.
        let idx = index(
            "CREATE TABLE \"Billing\".\"Invoices\" (\"Amount\" int);\nCREATE TABLE `shop`.`orders` (`id` INT) ENGINE=InnoDB;\n",
        );
        assert_eq!(unique(&idx, "Billing::Invoices::Amount").kind, "column");
        assert_eq!(unique(&idx, "shop::orders::id").kind, "column");
        assert_eq!(idx.resolve("invoices"), Resolution::Missing);
    }

    /// A schema dump next to the migrations declares each table twice.
    /// Picking the first would make `check` depend on file order.
    #[test]
    fn sql_ambiguous_names_are_reported_and_resolved_by_qualifying() {
        let src = "CREATE TABLE invoices (id int);\n";
        let idx = SymbolIndex::from_sources(&[
            ("db/schema.sql", src),
            ("db/migrations/0001_init.sql", src),
        ])
        .unwrap();
        assert!(matches!(idx.resolve("invoices"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(
            unique(&idx, "db/schema.sql::invoices").file,
            std::path::PathBuf::from("db/schema.sql")
        );
    }

    /// A `[[table:...]]` anchor names a table, a view, or a table's column or
    /// constraint as SQL writes it, with dots. A function, a procedure, a
    /// type, or an index is not a table, and neither is a symbol of another
    /// language with the same name.
    #[test]
    fn table_anchors_name_tables_views_columns_and_constraints_only() {
        let idx = SymbolIndex::from_sources(&[
            ("db/schema.sql", BASE),
            (
                "src/billing.rs",
                "pub struct invoices;\npub fn add_fee() {}\n",
            ),
        ])
        .unwrap();
        let kind = |target: &str| match idx.resolve_table(target) {
            Resolution::Unique(s) => s.kind.clone(),
            other => panic!("expected `{target}` to resolve uniquely, got {other:?}"),
        };
        assert_eq!(kind("billing.invoices"), "table");
        assert_eq!(kind("billing.invoices.amount_cents"), "column");
        assert_eq!(kind("billing.invoices.amount_positive"), "constraint");
        assert_eq!(kind("open_invoices"), "view");
        assert_eq!(kind("daily_totals"), "materialized_view");
        assert_eq!(kind("db/schema.sql::billing.invoices"), "table");
        assert!(matches!(idx.resolve("invoices"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(kind("invoices"), "table");

        for other in [
            "add_fee",
            "archive",
            "invoice_status",
            "billing.invoices_customer_idx",
        ] {
            assert_eq!(idx.resolve_table(other), Resolution::Missing, "{other}");
            assert_ne!(
                idx.resolve(&crate::dotted_name(other)),
                Resolution::Missing,
                "{other}"
            );
        }
        // Case is part of a SQL name.
        assert_eq!(idx.resolve_table("billing.Invoices"), Resolution::Missing);

        // PostgreSQL lets a table and a function share a name. They are one
        // symbol, which a `table` anchor names because one of its
        // declarations is a table.
        let shared = SymbolIndex::from_sources(&[(
            "db/schema.sql",
            "CREATE TABLE billing.charges (id bigint);\nCREATE FUNCTION billing.charges(x bigint) RETURNS bigint LANGUAGE sql AS $$ SELECT x $$;\n",
        )])
        .unwrap();
        match shared.resolve_table("billing.charges") {
            Resolution::Unique(s) => {
                assert_eq!(s.kind, "merged");
                assert_eq!(s.kinds, ["table", "function"]);
            }
            other => panic!("expected one symbol, got {other:?}"),
        }
        assert_eq!(
            unique(&idx, "db/schema.sql::billing::invoices").kinds,
            ["table"]
        );
    }

    /// A column's type, default, and constraints are its contract, so a
    /// change to any of them is signature drift on the column and on its
    /// table. So is a change to a named constraint or an index.
    #[test]
    fn sql_column_changes_are_signature_drift_on_the_column_and_its_table() {
        let column = hashes(BASE, "invoices::amount_cents");
        let table = hashes(BASE, "billing::invoices");
        for (from, to) in [
            ("amount_cents bigint", "amount_cents int"),
            ("NOT NULL DEFAULT 0", "DEFAULT 0"),
            ("DEFAULT 0,", "DEFAULT 1,"),
        ] {
            let changed = BASE.replacen(from, to, 1);
            assert_ne!(
                column.0,
                hashes(&changed, "invoices::amount_cents").0,
                "{to}"
            );
            assert_ne!(table.0, hashes(&changed, "billing::invoices").0, "{to}");
        }
        let check = BASE.replace("amount_cents >= 0", "amount_cents > 0");
        assert_ne!(
            hashes(BASE, "invoices::amount_positive").0,
            hashes(&check, "invoices::amount_positive").0
        );
        assert_ne!(table.0, hashes(&check, "billing::invoices").0);
        let not_unique = BASE.replace("CREATE UNIQUE INDEX", "CREATE INDEX");
        assert_ne!(
            hashes(BASE, "invoices_customer_idx").0,
            hashes(&not_unique, "invoices_customer_idx").0
        );
        // A later `ALTER TABLE` is not part of the table.
        let altered = BASE.replace("ADD COLUMN paid boolean", "ADD COLUMN paid text");
        assert_eq!(table, hashes(&altered, "billing::invoices"));
    }

    /// A view's query and a function's body run, as a function in code does,
    /// so a change to them is body drift. A change to a parameter, the
    /// return type, or an attribute is signature drift.
    #[test]
    fn sql_function_and_view_definitions_are_bodies() {
        let view = hashes(BASE, "open_invoices");
        let query = BASE.replace("i.paid = false", "i.paid = true");
        let changed = hashes(&query, "open_invoices");
        assert_eq!(view.0, changed.0);
        assert_ne!(view.1, changed.1);

        let function = hashes(BASE, "add_fee");
        let body = hashes(&BASE.replace("amount + 30", "amount + 31"), "add_fee");
        assert_eq!(function.0, body.0);
        assert_ne!(function.1, body.1);
        for (from, to) in [
            ("add_fee(amount bigint)", "add_fee(amount int)"),
            ("RETURNS bigint", "RETURNS int"),
            (
                "LANGUAGE sql IMMUTABLE AS $$ SELECT amount + 30",
                "LANGUAGE sql STABLE AS $$ SELECT amount + 30",
            ),
        ] {
            assert_ne!(
                function.0,
                hashes(&BASE.replacen(from, to, 1), "add_fee").0,
                "{to}"
            );
        }
        // Each overload is part of the symbol.
        let overload = BASE.replace("amount + 0.3", "amount + 0.4");
        assert_ne!(function.1, hashes(&overload, "add_fee").1);
    }

    /// SQL formatters change keyword case, whitespace, comments, and the
    /// `AS` before an alias. If any of these registered as drift, every
    /// formatter run would demand a re-ack.
    #[test]
    fn sql_formatting_and_comments_do_not_change_hashes() {
        let reformatted = r#"
/* The invoices. */
create table billing.invoices
(
    id           BIGSERIAL primary key,
    amount_cents BIGINT    not null default 0, -- in cents
    customer_id  INT       references customers (id) on delete cascade,
    note         TEXT      default 'CREATE TABLE in_a_string (id int)',
    constraint amount_positive check (amount_cents >= 0),
    unique (customer_id, id)
);

create view open_invoices as
select i.id,
       i.amount_cents total
  from billing.invoices i
 where i.paid = FALSE;

create materialized view daily_totals as
select SUM(amount_cents) from billing.invoices;

create or replace function add_fee(amount BIGINT) returns BIGINT
    language SQL immutable
as $$
    select amount + 30
$$;
create or replace function add_fee(amount NUMERIC) returns NUMERIC language SQL immutable as $$ select amount + 0.3 $$;
"#;
        assert!(index(reformatted).files_with_syntax_errors().is_empty());
        for target in [
            "billing::invoices",
            "invoices::amount_cents",
            "invoices::amount_positive",
            "open_invoices",
            "daily_totals",
            "add_fee",
        ] {
            assert_eq!(
                hashes(BASE, target),
                hashes(reformatted, target),
                "{target}"
            );
        }
    }

    /// Normalizing keyword case and aliases must not hide a change to an
    /// identifier, a literal, an operator, or an alias name.
    #[test]
    fn sql_token_changes_are_drift() {
        let view = |src: &str| hashes(src, "open_invoices").1;
        let base = view(BASE);
        for (from, to) in [
            ("AS total", "AS sum_total"),
            ("i.paid = false", "i.paid <> false"),
            ("i.amount_cents AS total", "i.\"Amount_cents\" AS total"),
            ("i.amount_cents AS total", "i.AMOUNT_CENTS AS total"),
            (
                "billing.invoices AS i WHERE i.paid",
                "billing.invoices AS j WHERE i.paid",
            ),
        ] {
            assert_ne!(base, view(&BASE.replacen(from, to, 1)), "{from} -> {to}");
        }
        // An unquoted function name folds to lowercase in every dialect, and
        // a quoted one doesn't.
        let call =
            |name: &str| hashes(&format!("CREATE VIEW v AS SELECT {name}(x) FROM t;"), "v").1;
        assert_eq!(call("lower"), call("LOWER"));
        assert_ne!(call("\"Lower\""), call("\"LOWER\""));
        assert_ne!(call("lower"), call("upper"));
        let table = |src: &str| hashes(src, "billing::invoices").0;
        assert_ne!(
            table(BASE),
            table(&BASE.replace(
                "'CREATE TABLE in_a_string (id int)'",
                "'create table in_a_string (id int)'"
            ))
        );
    }

    /// The `\echo ... \quit` line at the top of a PostgreSQL extension
    /// script, and the `\restrict` line at the top of a recent pg_dump, are
    /// psql meta-commands, not SQL. Their syntax error holds the statement
    /// after them, which must still be indexed.
    #[test]
    fn sql_statements_after_a_psql_meta_command_are_indexed() {
        let src = "\\echo Use \"CREATE EXTENSION money\" to load this file. \\quit\n\nCREATE FUNCTION earth() RETURNS float8\nLANGUAGE SQL IMMUTABLE PARALLEL SAFE\nRETURN '6378168'::float8;\n\nCREATE FUNCTION moon() RETURNS float8 LANGUAGE SQL RETURN 1737.4;\n";
        let idx = index(src);
        assert!(!idx.files_with_syntax_errors().is_empty());
        assert_eq!(unique(&idx, "earth").kind, "function");
        assert_eq!(unique(&idx, "moon").kind, "function");
        let changed = src.replace("'6378168'", "'6371000'");
        assert_ne!(hashes(src, "earth").1, hashes(&changed, "earth").1);
    }

    /// True when tree-sitter reads `src` with a node of `kind` that holds an
    /// `ERROR` with a `;`: one node across two statements.
    fn joins_statements(src: &str, kind: &str) -> bool {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_sequel::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            let mut cursor = node.walk();
            let kids: Vec<_> = node.children(&mut cursor).collect();
            if node.kind() == kind
                && kids
                    .iter()
                    .any(|c| c.is_error() && super::has_semicolon(*c))
            {
                return true;
            }
            stack.extend(kids);
        }
        false
    }

    /// Error recovery can start a statement's node inside an earlier
    /// statement that didn't parse. The earlier statement's text must not
    /// reach the symbol's hashes, or an edit to one statement, or a
    /// formatter run, drifts the next. And a node that takes what it creates
    /// from one statement and its name from the next is not a symbol.
    #[test]
    fn sql_statements_joined_by_error_recovery_are_split_at_the_semicolon() {
        let function = "CREATE FUNCTION money_same(money_key, money_key, internal)\nRETURNS internal\nAS 'MODULE_PATHNAME'\nLANGUAGE C IMMUTABLE STRICT;\n";
        let class = |storage: &str| {
            format!("CREATE OPERATOR CLASS money_ops\nDEFAULT FOR TYPE money_t USING gist\nAS\n\tOPERATOR\t1\t<  ,\n\tOPERATOR\t3\t=  ,\n\tFUNCTION\t1\tmoney_consistent (internal, money_t, int2, oid, internal),\n\tFUNCTION\t2\tmoney_union (internal, internal),\n\tSTORAGE\t\t\t{storage};\n\n{function}")
        };
        let alone = hashes(function, "money_same");
        for storage in ["money_key", "money_key_v2"] {
            let joined = class(storage);
            assert!(joins_statements(&joined, "create_function"), "{storage}");
            assert_eq!(alone, hashes(&joined, "money_same"), "{storage}");
        }

        let operators = "CREATE OPERATOR !~~ (\n    PROCEDURE = money_not_like,\n    LEFTARG   = money_t,\n    RIGHTARG  = text,\n    NEGATOR   = ~~,\n    RESTRICT  = nlikesel,\n    JOIN      = nlikejoinsel\n);\n\nCREATE OPERATOR !~~* (\n    PROCEDURE = money_not_like,\n    LEFTARG   = money_t,\n    RIGHTARG  = text,\n    NEGATOR   = ~~*,\n    RESTRICT  = nlikesel,\n    JOIN      = nlikejoinsel\n);\n\nCREATE FUNCTION first_word(money_t, text, int) RETURNS text AS $$\n    SELECT (regexp_split_to_array($1::text, $2))[$3];\n$$ LANGUAGE sql IMMUTABLE STRICT;\n";
        assert!(joins_statements(operators, "create_procedure"));
        let idx = index(operators);
        assert_eq!(idx.resolve("OPERATOR"), Resolution::Missing);
    }

    /// For each token of `src`, in order, whether it is inside an `ERROR`.
    fn tokens_in_errors(src: &str) -> Vec<bool> {
        fn walk(node: tree_sitter::Node<'_>, in_error: bool, out: &mut Vec<bool>) {
            let in_error = in_error || node.is_error();
            if node.child_count() == 0 {
                out.push(in_error);
            }
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                walk(child, in_error, out);
            }
        }
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_sequel::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        let mut out = Vec::new();
        walk(tree.root_node(), false, &mut out);
        out
    }

    /// Depending on whitespace, error recovery can put the same token inside
    /// or outside an error. If where the error starts and ends reached the
    /// hash, reformatting a file with a syntax error would drift its symbols.
    #[test]
    fn sql_error_boundaries_that_move_with_whitespace_are_not_hashed() {
        let aligned = "CREATE TYPE money_key (\n\tINTERNALLENGTH = 4,\n\tINPUT  = money_key_in,\n\tOUTPUT = money_key_out\n);\n";
        let one_line = "CREATE TYPE money_key ( INTERNALLENGTH = 4, INPUT = money_key_in, OUTPUT = money_key_out );\n";
        assert!(!index(aligned).files_with_syntax_errors().is_empty());
        assert_ne!(tokens_in_errors(aligned), tokens_in_errors(one_line));
        assert_eq!(hashes(aligned, "money_key"), hashes(one_line, "money_key"));
        let changed = one_line.replace("= 4", "= 8");
        assert_ne!(hashes(aligned, "money_key"), hashes(&changed, "money_key"));
    }

    /// Tree-sitter can skip text inside a syntax error without making a node
    /// for it. In a C function, that text is the linked symbol's name, so it
    /// must still reach the hash.
    #[test]
    fn sql_text_skipped_inside_a_syntax_error_is_hashed() {
        let c = |symbol: &str| {
            format!("CREATE FUNCTION charge(int) RETURNS int AS 'MODULE_PATHNAME', '{symbol}' LANGUAGE C STRICT;\n")
        };
        let idx = index(&c("charge"));
        assert!(!idx.files_with_syntax_errors().is_empty());
        let (a, b) = (
            hashes(&c("charge"), "charge"),
            hashes(&c("charge_v2"), "charge"),
        );
        assert_ne!(a, b);
        // Whitespace inside the skipped text is still formatting.
        let spaced = c("charge").replace("', '", "',   '");
        assert_eq!(a, hashes(&spaced, "charge"));

        // A PL/pgSQL body is a syntax error, and its function is still a
        // symbol whose body hash covers every token.
        let plpgsql = |v: &str| {
            format!("CREATE FUNCTION touch() RETURNS trigger AS $$\nBEGIN\n  NEW.updated_at := {v};\n  RETURN NEW;\nEND;\n$$ LANGUAGE plpgsql;\n")
        };
        let (a, b) = (
            hashes(&plpgsql("now()"), "touch"),
            hashes(&plpgsql("clock_timestamp()"), "touch"),
        );
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }
}
