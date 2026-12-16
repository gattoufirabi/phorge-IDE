//! Offline rename of local variables: every `$name` in the enclosing
//! function scope. Used when no language server is available.

use std::ops::Range;

use tree_sitter::{Node, Tree};

/// Nodes that open a new variable scope in PHP.
const SCOPES: &[&str] = &["function_definition", "method_declaration"];
/// Closures and arrow functions are *not* scopes here: they share names
/// with their parent through `use (...)` and auto-capture.
const TYPES: &[&str] = &[
    "class_declaration",
    "interface_declaration",
    "trait_declaration",
    "enum_declaration",
];

pub(crate) fn local_variable_ranges(
    tree: &Tree,
    text: &str,
    byte: usize,
) -> Option<(String, Vec<Range<usize>>)> {
    let var = variable_at(tree, byte)
        .or_else(|| byte.checked_sub(1).and_then(|b| variable_at(tree, b)))?;
    let name = text[var.byte_range()].to_owned();
    if name == "$this" {
        return None;
    }
    let mut scope = var;
    while let Some(parent) = scope.parent() {
        scope = parent;
        if SCOPES.contains(&scope.kind()) {
            break;
        }
    }
    let mut out = Vec::new();
    collect(scope, scope, text, &name, &mut out);
    out.sort_by_key(|r| r.start);
    Some((name, out))
}

fn variable_at(tree: &Tree, byte: usize) -> Option<Node<'_>> {
    let mut node = tree.root_node().descendant_for_byte_range(byte, byte)?;
    loop {
        if node.kind() == "variable_name" {
            return Some(node);
        }
        node = node.parent()?;
    }
}

fn collect(node: Node<'_>, scope: Node<'_>, text: &str, name: &str, out: &mut Vec<Range<usize>>) {
    if node.kind() == "variable_name" {
        if &text[node.byte_range()] == name {
            out.push(node.byte_range());
        }
        return;
    }
    // Nested named functions, methods and classes have their own variables.
    if node != scope && (SCOPES.contains(&node.kind()) || TYPES.contains(&node.kind())) {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect(child, scope, text, name, out);
    }
}
