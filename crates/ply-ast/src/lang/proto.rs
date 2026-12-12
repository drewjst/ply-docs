//! The Proto adapter, for `.proto` files in proto2, proto3, and editions
//! syntax.
//!
//! A symbol's name starts with the file's package, so `package billing.v1;`
//! names `message Invoice` as `billing::v1::Invoice`. A file without a
//! `package` statement starts with its path without the extension.
//!
//! The adapter indexes messages, nested messages and enums, the fields of a
//! message (including map fields and the fields of a `oneof`, which protobuf
//! names under the message), each `oneof`, enums and their values, and
//! services and their RPCs.
//!
//! Nothing in a `.proto` file runs, so a declaration is a contract: the
//! signature hash covers it, and the body hash covers what is nested in it.
//! A message's signature covers its own members, and not the messages and
//! enums nested in it, which are symbols of their own. A field, `oneof`,
//! enum value, or RPC has an empty body, so every change to it is a
//! signature change.

use std::path::Path;

use tree_sitter::Node;

use super::{named, Collector, Emitter, Item, Language, Manifests, Normalization, Structure};
use crate::SymbolRecord;

pub struct Proto;

/// True when a `[[proto:...]]` anchor can name `symbol`: any symbol that this
/// adapter indexed, and no symbol of another language with the same name.
pub fn is_proto_anchor_target(symbol: &SymbolRecord) -> bool {
    Proto.owns(&symbol.file)
}

static NORMALIZATION: Normalization = Normalization {
    comment_kinds: &["comment"],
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

impl Language for Proto {
    fn name(&self) -> &'static str {
        "Proto"
    }

    fn hash_rules(&self) -> u32 {
        1
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["proto"]
    }

    fn grammar(&self, _ext: &str) -> tree_sitter::Language {
        tree_sitter_proto::LANGUAGE.into()
    }

    fn normalization(&self) -> &'static Normalization {
        &NORMALIZATION
    }

    /// The file's path without its extension, for a file that has no
    /// `package` statement. `collect` replaces it with the package.
    fn module_scope(&self, rel: &Path, _manifests: Option<&mut Manifests<'_>>) -> Vec<String> {
        rel.with_extension("")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect()
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let saved = scope.clone();
        if let Some(package) = package(root, cx) {
            *scope = package;
        }
        for child in named_children(root) {
            match child.kind() {
                "message" => message(child, cx, scope),
                "enum" => enumeration(child, cx, scope),
                "service" => service(child, cx, scope),
                _ => {}
            }
        }
        *scope = saved;
    }
}

/// The segments of the file's `package` name, if it has one.
fn package(root: Node<'_>, cx: &Collector<'_>) -> Option<Vec<String>> {
    let statement = named_children(root).find(|c| c.kind() == "package")?;
    let ident = named_children(statement).find(|c| c.kind() == "full_ident")?;
    let segments: Vec<String> = named_children(ident)
        .filter(|c| c.kind() == "identifier")
        .map(|c| cx.text(c).to_string())
        .collect();
    (!segments.is_empty()).then_some(segments)
}

fn named_children<'t>(node: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    let mut cursor = node.walk();
    let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
    children.into_iter()
}

fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// The name of a declaration: the identifier in its `*_name` child, or else
/// its first direct identifier, which for a field follows the type.
fn declared_name(node: Node<'_>, cx: &Collector<'_>) -> Option<String> {
    let holder = named_children(node)
        .find(|c| c.kind().ends_with("_name"))
        .unwrap_or(node);
    named_children(holder)
        .find(|c| c.kind() == "identifier")
        .map(|c| cx.text(c).to_string())
}

fn emit_leaf(node: Node<'_>, kind: &'static str, cx: &mut Collector<'_>, scope: &[String]) {
    if let Some(item) = leaf(node, kind, cx, scope) {
        cx.emit(item);
    }
}

/// The item of a declaration with no body, such as a field.
fn leaf<'t>(
    node: Node<'t>,
    kind: &'static str,
    cx: &Collector<'_>,
    scope: &[String],
) -> Option<Item<'t>> {
    Some(Item {
        segments: named(scope, declared_name(node, cx)?),
        kind,
        is_test: false,
        node,
        declaration: vec![node],
        body: Vec::new(),
        context: Vec::new(),
    })
}

/// A message, its fields and `oneof`s, and the messages and enums nested in
/// it. Its signature leaves out the nested types, which drift on their own.
fn message(node: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
    let Some(name) = declared_name(node, cx) else {
        return;
    };
    let Some(body) = named_children(node).find(|c| c.kind() == "message_body") else {
        return;
    };
    let mut declaration: Vec<Node<'_>> = children(node)
        .into_iter()
        .filter(|c| c.id() != body.id())
        .collect();
    declaration.extend(
        children(body)
            .into_iter()
            .filter(|c| !matches!(c.kind(), "message" | "enum" | "extend")),
    );
    cx.emit(Item {
        segments: named(scope, name.clone()),
        kind: "message",
        is_test: false,
        node,
        declaration,
        body: vec![body],
        context: Vec::new(),
    });

    scope.push(name);
    for member in named_children(body) {
        match member.kind() {
            "field" | "map_field" => emit_leaf(member, "field", cx, scope),
            "oneof" => {
                emit_leaf(member, "oneof", cx, scope);
                let keyword = children(member).into_iter().find(|c| c.kind() == "oneof");
                for field in named_children(member).filter(|c| c.kind() == "oneof_field") {
                    match (leaf(field, "field", cx, scope), keyword) {
                        (Some(item), Some(keyword)) => cx.emit_inside(item, keyword),
                        (Some(item), None) => cx.emit(item),
                        (None, _) => {}
                    }
                }
            }
            "message" => message(member, cx, scope),
            "enum" => enumeration(member, cx, scope),
            _ => {}
        }
    }
    scope.pop();
}

/// An enum and each of its values.
fn enumeration(node: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
    let Some(name) = declared_name(node, cx) else {
        return;
    };
    let Some(body) = named_children(node).find(|c| c.kind() == "enum_body") else {
        return;
    };
    cx.emit(Item {
        segments: named(scope, name.clone()),
        kind: "enum",
        is_test: false,
        node,
        declaration: vec![node],
        body: vec![body],
        context: Vec::new(),
    });
    scope.push(name);
    for value in named_children(body).filter(|c| c.kind() == "enum_field") {
        emit_leaf(value, "enum_value", cx, scope);
    }
    scope.pop();
}

/// A service and each of its RPCs. A service has no body node of its own:
/// its options and RPCs are its children, between `{` and `}`.
fn service(node: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
    let Some(name) = declared_name(node, cx) else {
        return;
    };
    let body: Vec<Node<'_>> = named_children(node)
        .filter(|c| !matches!(c.kind(), "service_name" | "comment"))
        .collect();
    cx.emit(Item {
        segments: named(scope, name.clone()),
        kind: "service",
        is_test: false,
        node,
        declaration: vec![node],
        body,
        context: Vec::new(),
    });
    scope.push(name);
    for rpc in named_children(node).filter(|c| c.kind() == "rpc") {
        emit_leaf(rpc, "rpc", cx, scope);
    }
    scope.pop();
}

/// Rewrites the tokens that a formatter or an author can change without
/// changing what the declaration means.
fn rewrite(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    match node.kind() {
        // `message A {};` ends with an empty statement.
        "empty_statement" => true,
        // `'a'` and `"a"` are the same string, and so are `"it's"` and
        // `"it\'s"`. Adjacent strings, which clang-format writes when it
        // splits a long string, are one string node, so `"a" "b"` is `"ab"`.
        "string" => {
            if let Some(field) = field {
                e.field(field);
            }
            let mut value = String::new();
            for part in children(node) {
                match part.kind() {
                    "string_content" => value.push_str(e.text(part)),
                    "escape_sequence" => match e.text(part) {
                        "\\'" => value.push('\''),
                        "\\\"" => value.push('"'),
                        other => value.push_str(other),
                    },
                    _ => {}
                }
            }
            e.push(format!("\u{4}{value}"));
            true
        }
        // `reserved "a";` and `reserved 'a';` reserve the same name.
        "reserved_identifier" => {
            if let Some(field) = field {
                e.field(field);
            }
            let text = e.text(node);
            let name = text.trim_matches(|c| c == '"' || c == '\'');
            e.push(format!("\u{4}{name}"));
            true
        }
        // In a text format value, such as `{ post: "/v1" body: "*" }`, a `,`
        // or `;` between two fields is optional.
        "block_lit" => {
            if let Some(field) = field {
                e.field(field);
            }
            e.open("block_lit");
            for (idx, child) in children(node).into_iter().enumerate() {
                if matches!(child.kind(), "," | ";") {
                    continue;
                }
                let field = u32::try_from(idx)
                    .ok()
                    .and_then(|i| node.field_name_for_child(i));
                e.node_in_field(child, field);
            }
            e.close();
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::{Resolution, SymbolIndex, SymbolRecord};

    fn index(src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("proto/billing/v1/billing.proto", src)]).unwrap()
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
syntax = "proto3";
package billing.v1;
import "google/api/annotations.proto";
option go_package = "example.com/billing/v1;billingv1";

// message Commented { string a = 1; }
message Invoice {
  string id = 1;
  int64 amount_cents = 2 [deprecated = true];
  repeated LineItem items = 3;
  map<string, string> labels = 4;
  oneof payment {
    Card card = 5;
    string bank = 6;
  }
  reserved 7, 9 to 11;
  reserved "old";
  message LineItem { string sku = 1; }
  enum Status {
    STATUS_UNSPECIFIED = 0;
    STATUS_PAID = 1;
  }
  option (my.opt) = { note: "message Fake {}", level: 2 };
}

service BillingService {
  rpc Charge(ChargeRequest) returns (ChargeResponse) {
    option (google.api.http) = { post: "/v1/charges", body: "*" };
  }
  rpc Refund(RefundRequest) returns (RefundResponse);
}

enum Currency { USD = 0; EUR = 1; }
extend google.protobuf.FieldOptions { string unit = 50000; }
"#;

    /// Every declaration that makes up a protobuf API must be anchorable,
    /// under the name a reader of the `.proto` file would write. Text in a
    /// comment or a string is not a declaration, and nothing is a test.
    #[test]
    fn proto_declarations_are_named_by_package_and_message() {
        let idx = index(BASE);
        let fqns: Vec<(&str, &str)> = idx
            .symbols()
            .iter()
            .map(|s| (s.fqn.as_str(), s.kind.as_str()))
            .collect();
        assert_eq!(
            fqns,
            vec![
                ("billing::v1::Invoice", "message"),
                ("billing::v1::Invoice::id", "field"),
                ("billing::v1::Invoice::amount_cents", "field"),
                ("billing::v1::Invoice::items", "field"),
                ("billing::v1::Invoice::labels", "field"),
                ("billing::v1::Invoice::payment", "oneof"),
                ("billing::v1::Invoice::card", "field"),
                ("billing::v1::Invoice::bank", "field"),
                ("billing::v1::Invoice::LineItem", "message"),
                ("billing::v1::Invoice::LineItem::sku", "field"),
                ("billing::v1::Invoice::Status", "enum"),
                (
                    "billing::v1::Invoice::Status::STATUS_UNSPECIFIED",
                    "enum_value"
                ),
                ("billing::v1::Invoice::Status::STATUS_PAID", "enum_value"),
                ("billing::v1::BillingService", "service"),
                ("billing::v1::BillingService::Charge", "rpc"),
                ("billing::v1::BillingService::Refund", "rpc"),
                ("billing::v1::Currency", "enum"),
                ("billing::v1::Currency::USD", "enum_value"),
                ("billing::v1::Currency::EUR", "enum_value"),
            ]
        );
        assert!(idx.files_with_syntax_errors().is_empty());
        assert!(idx.symbols().iter().all(|s| !s.is_test));
        assert_eq!(idx.resolve_test("Invoice"), Resolution::Missing);

        // Without a package, the file's path names the symbols.
        let idx = SymbolIndex::from_sources(&[("api/legacy.proto", "message Ping {}")]).unwrap();
        assert_eq!(unique(&idx, "Ping").fqn, "api::legacy::Ping");
    }

    /// Two copies of one package declare the same names. Picking the first
    /// would make `check` depend on file order, so the anchor is reported
    /// and resolved by qualifying it with a file path.
    #[test]
    fn proto_ambiguous_names_are_reported_and_resolved_by_qualifying() {
        let src = "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice { string id = 1; }\n";
        let idx = SymbolIndex::from_sources(&[
            ("proto/billing.proto", src),
            ("third_party/billing.proto", src),
        ])
        .unwrap();
        assert!(matches!(idx.resolve("Invoice::id"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(
            unique(&idx, "proto/billing.proto::Invoice::id").file,
            std::path::PathBuf::from("proto/billing.proto")
        );
    }

    /// A `[[proto:...]]` anchor names a definition as a `.proto` file writes
    /// it, with dots, and only a definition from a `.proto` file: a Rust type
    /// with the same name matches a `sym` anchor, not a `proto` one. A file
    /// path before `::` still picks one of two copies of a package.
    #[test]
    fn proto_anchors_name_definitions_from_proto_files_only() {
        let idx = SymbolIndex::from_sources(&[
            ("proto/billing/v1/billing.proto", BASE),
            ("src/invoice.rs", "pub struct Invoice;\n"),
        ])
        .unwrap();
        let fqn = |target: &str| match idx.resolve_proto(target) {
            Resolution::Unique(s) => s.fqn.clone(),
            other => panic!("expected `{target}` to resolve uniquely, got {other:?}"),
        };
        assert_eq!(fqn("billing.v1.Invoice"), "billing::v1::Invoice");
        assert_eq!(fqn(".billing.v1.Invoice"), "billing::v1::Invoice");
        assert_eq!(
            fqn("billing.v1.Invoice.amount_cents"),
            "billing::v1::Invoice::amount_cents"
        );
        assert_eq!(
            fqn("billing.v1.BillingService.Charge"),
            "billing::v1::BillingService::Charge"
        );
        assert_eq!(
            fqn("billing.v1.Invoice.Status.STATUS_PAID"),
            "billing::v1::Invoice::Status::STATUS_PAID"
        );
        assert!(matches!(idx.resolve("Invoice"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(fqn("Invoice"), "billing::v1::Invoice");
        // Protobuf scopes an enum value next to its enum; the anchor names it
        // under the enum, as a `sym` anchor does.
        for missing in [
            "billing.v2.Invoice",
            "billing..Invoice",
            "billing.v1.Invoice.STATUS_PAID",
        ] {
            assert_eq!(idx.resolve_proto(missing), Resolution::Missing, "{missing}");
        }

        let src = "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice { string id = 1; }\n";
        let copies = SymbolIndex::from_sources(&[
            ("proto/billing.proto", src),
            ("third_party/billing.proto", src),
        ])
        .unwrap();
        assert!(matches!(
            copies.resolve_proto("billing.v1.Invoice"),
            Resolution::Ambiguous(v) if v.len() == 2
        ));
        let Resolution::Unique(qualified) =
            copies.resolve_proto("proto/billing.proto::billing.v1.Invoice")
        else {
            panic!("a file path must pick one copy");
        };
        assert_eq!(
            qualified.file,
            std::path::PathBuf::from("proto/billing.proto")
        );
    }

    /// A field's type, number, label, and options are its wire contract, so
    /// a change to any of them is signature drift on the field and on its
    /// message. A nested message drifts on its own: the message around it
    /// sees only body drift.
    #[test]
    fn proto_field_changes_are_signature_drift_on_the_field_and_its_message() {
        let base_field = hashes(BASE, "Invoice::amount_cents");
        let base_message = hashes(BASE, "billing::v1::Invoice");
        for (from, to) in [
            ("int64 amount_cents = 2", "int32 amount_cents = 2"),
            ("amount_cents = 2", "amount_cents = 12"),
            ("int64 amount_cents", "optional int64 amount_cents"),
            ("[deprecated = true]", "[deprecated = false]"),
        ] {
            let changed = BASE.replacen(from, to, 1);
            assert_ne!(
                base_field.0,
                hashes(&changed, "Invoice::amount_cents").0,
                "{to}"
            );
            assert_ne!(
                base_message.0,
                hashes(&changed, "billing::v1::Invoice").0,
                "{to}"
            );
        }
        // Reserving another number, or another oneof member, is a change to
        // the message's contract.
        let reserved = BASE.replace("reserved 7, 9 to 11;", "reserved 7, 8, 9 to 11;");
        assert_ne!(base_message.0, hashes(&reserved, "billing::v1::Invoice").0);
        let oneof = BASE.replace(
            "string bank = 6;",
            "string bank = 6;\n    string cash = 13;",
        );
        assert_ne!(base_message.0, hashes(&oneof, "billing::v1::Invoice").0);
        assert_ne!(
            hashes(BASE, "Invoice::payment").0,
            hashes(&oneof, "Invoice::payment").0
        );

        let nested = BASE.replace("string sku = 1;", "string sku = 1; int32 qty = 2;");
        assert_ne!(
            hashes(BASE, "Invoice::LineItem").0,
            hashes(&nested, "Invoice::LineItem").0
        );
        let outer = hashes(&nested, "billing::v1::Invoice");
        assert_eq!(base_message.0, outer.0);
        assert_ne!(base_message.1, outer.1);

        let value = BASE.replace("STATUS_PAID = 1;", "STATUS_PAID = 1;\n    STATUS_VOID = 2;");
        assert_ne!(
            hashes(BASE, "Invoice::Status").0,
            hashes(&value, "Invoice::Status").0
        );

        // An RPC's stream markers and route are its contract, and so are the
        // service's RPCs.
        for (from, to) in [
            (
                "returns (ChargeResponse)",
                "returns (stream ChargeResponse)",
            ),
            ("post: \"/v1/charges\"", "post: \"/v2/charges\""),
        ] {
            let changed = BASE.replacen(from, to, 1);
            assert_ne!(
                hashes(BASE, "BillingService::Charge").0,
                hashes(&changed, "BillingService::Charge").0,
                "{to}"
            );
            assert_ne!(
                hashes(BASE, "BillingService").0,
                hashes(&changed, "BillingService").0,
                "{to}"
            );
        }
    }

    /// clang-format and `buf format` rewrite whitespace and comments, and
    /// clang-format splits a long string into adjacent strings. A `;` after a
    /// closing brace, the quote character of a string, and the separators of
    /// a text format value carry no meaning either. If any of
    /// these registered as drift, every formatter run would demand a re-ack.
    #[test]
    fn proto_formatting_and_comments_do_not_change_hashes() {
        let reformatted = r#"
syntax = 'proto3';
package billing . v1;

/* The invoice. */
message Invoice {
    string id = 1; // the key
    int64 amount_cents = 2 [ deprecated = true ];
    repeated LineItem items = 3;
    map< string, string > labels = 4;
    oneof payment { Card card = 5; string bank = 6; }
    reserved 7, 9 to 11;
    reserved 'old';
    message LineItem {
        string sku = 1;
    };
    enum Status { STATUS_UNSPECIFIED = 0; STATUS_PAID = 1; };
    option (my.opt) = {
        note: 'message '
            "Fake {}"
        level: 2
    };
};

service BillingService {
    rpc Charge ( ChargeRequest ) returns ( ChargeResponse ) {
        option (google.api.http) = {post: '/v1/charges'; body: "*"};
    };
    rpc Refund(RefundRequest) returns (RefundResponse);
}
enum Currency {
    USD = 0;
    EUR = 1;
};
"#;
        assert!(index(reformatted).files_with_syntax_errors().is_empty());
        for target in [
            "billing::v1::Invoice",
            "Invoice::amount_cents",
            "Invoice::payment",
            "Invoice::LineItem",
            "Invoice::Status",
            "Invoice::Status::STATUS_PAID",
            "BillingService",
            "BillingService::Charge",
            "Currency",
        ] {
            assert_eq!(
                hashes(BASE, target),
                hashes(reformatted, target),
                "{target}"
            );
        }
    }

    /// Normalizing quotes and separators must not hide a change to a value,
    /// a reserved name, or the custom option that an option sets.
    #[test]
    fn proto_token_changes_are_drift() {
        let sig = |src: &str| hashes(src, "billing::v1::Invoice").0;
        let base = sig(BASE);
        for (from, to) in [
            ("note: \"message Fake {}\"", "note: \"message Real {}\""),
            ("level: 2", "level: 3"),
            ("level: 2", "depth: 2"),
            ("reserved \"old\";", "reserved \"older\";"),
            ("(my.opt)", "my.opt"),
            ("repeated LineItem", "repeated Item"),
            ("map<string, string>", "map<string, int64>"),
        ] {
            assert_ne!(base, sig(&BASE.replacen(from, to, 1)), "{from} -> {to}");
        }
    }
}
