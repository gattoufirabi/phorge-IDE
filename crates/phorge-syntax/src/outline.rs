use tree_sitter::{Node, Tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutlineKind {
    Namespace,
    Class,
    Interface,
    Trait,
    Enum,
    Function,
    Method,
    Property,
    Constant,
}

impl OutlineKind {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Namespace => "N",
            Self::Class => "C",
            Self::Interface => "I",
            Self::Trait => "T",
            Self::Enum => "E",
            Self::Function => "ƒ",
            Self::Method => "m",
            Self::Property => "p",
            Self::Constant => "k",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OutlineItem {
    pub kind: OutlineKind,
    pub name: String,
    /// Byte offset of the symbol's name (for navigation).
    pub name_byte: usize,
    pub children: Vec<OutlineItem>,
}

pub(crate) fn compute(tree: &Tree, text: &str) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    collect(tree.root_node(), text, &mut out);
    out
}

fn collect(node: Node<'_>, text: &str, out: &mut Vec<OutlineItem>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let kind = match child.kind() {
            "namespace_definition" => Some(OutlineKind::Namespace),
            "class_declaration" => Some(OutlineKind::Class),
            "interface_declaration" => Some(OutlineKind::Interface),
            "trait_declaration" => Some(OutlineKind::Trait),
            "enum_declaration" => Some(OutlineKind::Enum),
            "function_definition" => Some(OutlineKind::Function),
            "method_declaration" => Some(OutlineKind::Method),
            "property_declaration" => {
                push_named_descendants(child, "property_element", OutlineKind::Property, text, out);
                None
            }
            "const_declaration" => {
                push_named_descendants(child, "const_element", OutlineKind::Constant, text, out);
                None
            }
            _ => None,
        };
        match kind {
            Some(kind) => {
                let name_node = child.child_by_field_name("name");
                let name = name_node.map_or_else(
                    || "(anonymous)".to_owned(),
                    |n| text[n.byte_range()].to_owned(),
                );
                let mut item = OutlineItem {
                    kind,
                    name,
                    name_byte: name_node.unwrap_or(child).start_byte(),
                    children: Vec::new(),
                };
                if let Some(body) = child.child_by_field_name("body") {
                    collect(body, text, &mut item.children);
                }
                out.push(item);
            }
            // Recurse through wrappers (e.g. `program`, conditionals).
            None if !matches!(child.kind(), "property_declaration" | "const_declaration") => {
                collect(child, text, out);
            }
            None => {}
        }
    }
}

fn push_named_descendants(
    node: Node<'_>,
    kind: &str,
    out_kind: OutlineKind,
    text: &str,
    out: &mut Vec<OutlineItem>,
) {
    let mut cursor = node.walk();
    for el in node
        .named_children(&mut cursor)
        .filter(|c| c.kind() == kind)
    {
        // property_element -> variable_name; const_element -> name
        let target = el.named_child(0).unwrap_or(el);
        out.push(OutlineItem {
            kind: out_kind,
            name: text[target.byte_range()].to_owned(),
            name_byte: target.start_byte(),
            children: Vec::new(),
        });
    }
}
