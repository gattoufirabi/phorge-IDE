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
    /// A Markdown heading.
    Heading,
    /// A TOML / INI table.
    Section,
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
            Self::Heading => "#",
            Self::Section => "§",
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

/// Outline of JavaScript / TypeScript: classes, functions, methods,
/// interfaces, types, enums, and `const X = () => …` (React components).
pub(crate) fn compute_script(tree: &Tree, text: &str) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    collect_script(tree.root_node(), text, &mut out, true);
    out
}

fn collect_script(node: Node<'_>, text: &str, out: &mut Vec<OutlineItem>, top: bool) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let kind = match child.kind() {
            "class_declaration" | "class" | "abstract_class_declaration" => {
                Some(OutlineKind::Class)
            }
            "function_declaration" | "generator_function_declaration" => {
                Some(OutlineKind::Function)
            }
            "method_definition" => Some(OutlineKind::Method),
            "interface_declaration" => Some(OutlineKind::Interface),
            "type_alias_declaration" => Some(OutlineKind::Trait),
            "enum_declaration" => Some(OutlineKind::Enum),
            "public_field_definition" | "field_definition" => Some(OutlineKind::Property),
            "lexical_declaration" | "variable_declaration" if top => {
                let mut c = child.walk();
                for decl in child
                    .named_children(&mut c)
                    .filter(|d| d.kind() == "variable_declarator")
                {
                    let (Some(name), value) = (
                        decl.child_by_field_name("name"),
                        decl.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    if name.kind() != "identifier" {
                        continue;
                    }
                    let func = value.is_some_and(|v| {
                        matches!(
                            v.kind(),
                            "arrow_function"
                                | "function_expression"
                                | "function"
                                | "call_expression"
                        )
                    });
                    out.push(OutlineItem {
                        kind: if func {
                            OutlineKind::Function
                        } else {
                            OutlineKind::Constant
                        },
                        name: text[name.byte_range()].to_owned(),
                        name_byte: name.start_byte(),
                        children: Vec::new(),
                    });
                }
                None
            }
            _ => None,
        };
        match kind {
            Some(kind) => {
                let name_node = child.child_by_field_name("name");
                let mut item = OutlineItem {
                    kind,
                    name: name_node.map_or_else(
                        || "(anonymous)".to_owned(),
                        |n| text[n.byte_range()].to_owned(),
                    ),
                    name_byte: name_node.unwrap_or(child).start_byte(),
                    children: Vec::new(),
                };
                if matches!(kind, OutlineKind::Class | OutlineKind::Interface)
                    && let Some(body) = child.child_by_field_name("body")
                {
                    collect_script(body, text, &mut item.children, false);
                }
                out.push(item);
            }
            // export statements, namespaces and other wrappers.
            None if matches!(
                child.kind(),
                "export_statement"
                    | "program"
                    | "internal_module"
                    | "statement_block"
                    | "module"
                    | "ambient_declaration"
            ) =>
            {
                collect_script(child, text, out, top);
            }
            None => {}
        }
    }
}

/// Outline of Go: functions, methods, types (structs, interfaces, others)
/// and top-level constants / variables.
pub(crate) fn compute_go(tree: &Tree, text: &str) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    let root = tree.root_node();
    let mut cursor = root.walk();
    let item = |kind, n: Node<'_>| OutlineItem {
        kind,
        name: text[n.byte_range()].to_owned(),
        name_byte: n.start_byte(),
        children: Vec::new(),
    };
    for child in root.named_children(&mut cursor) {
        match child.kind() {
            "function_declaration" => out.extend(
                child
                    .child_by_field_name("name")
                    .map(|n| item(OutlineKind::Function, n)),
            ),
            "method_declaration" => out.extend(
                child
                    .child_by_field_name("name")
                    .map(|n| item(OutlineKind::Method, n)),
            ),
            "type_declaration" => {
                let mut c = child.walk();
                for spec in child
                    .named_children(&mut c)
                    .filter(|s| matches!(s.kind(), "type_spec" | "type_alias"))
                {
                    let Some(name) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    let kind = match spec.child_by_field_name("type").map(|t| t.kind()) {
                        Some("struct_type") => OutlineKind::Class,
                        Some("interface_type") => OutlineKind::Interface,
                        _ => OutlineKind::Trait,
                    };
                    out.push(item(kind, name));
                }
            }
            "const_declaration" | "var_declaration" => {
                let mut c = child.walk();
                for spec in child.named_children(&mut c) {
                    let mut specs = vec![spec];
                    // `var ( … )` wraps its specs in a list.
                    if spec.kind() == "var_spec_list" {
                        let mut cc = spec.walk();
                        specs = spec.named_children(&mut cc).collect();
                    }
                    for s in specs
                        .into_iter()
                        .filter(|s| matches!(s.kind(), "const_spec" | "var_spec"))
                    {
                        if let Some(n) = s.child_by_field_name("name") {
                            out.push(item(OutlineKind::Constant, n));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Outline of Python: classes with their methods, functions (decorated
/// ones too) and module-level assignments.
pub(crate) fn compute_python(tree: &Tree, text: &str) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    collect_python(tree.root_node(), text, &mut out, true);
    out
}

fn collect_python(node: Node<'_>, text: &str, out: &mut Vec<OutlineItem>, module: bool) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        // `@decorator` wraps the definition.
        let def = if child.kind() == "decorated_definition" {
            child.child_by_field_name("definition").unwrap_or(child)
        } else {
            child
        };
        let item = |kind, n: Node<'_>| OutlineItem {
            kind,
            name: text[n.byte_range()].to_owned(),
            name_byte: n.start_byte(),
            children: Vec::new(),
        };
        match def.kind() {
            "class_definition" => {
                let Some(name) = def.child_by_field_name("name") else {
                    continue;
                };
                let mut it = item(OutlineKind::Class, name);
                if let Some(body) = def.child_by_field_name("body") {
                    collect_python(body, text, &mut it.children, false);
                }
                out.push(it);
            }
            "function_definition" => {
                let kind = if module {
                    OutlineKind::Function
                } else {
                    OutlineKind::Method
                };
                out.extend(def.child_by_field_name("name").map(|n| item(kind, n)));
            }
            "expression_statement" if module => {
                let mut c = def.walk();
                for a in def
                    .named_children(&mut c)
                    .filter(|a| a.kind() == "assignment")
                {
                    if let Some(left) = a
                        .child_by_field_name("left")
                        .filter(|l| l.kind() == "identifier")
                    {
                        out.push(item(OutlineKind::Constant, left));
                    }
                }
            }
            "if_statement" | "try_statement" if module => collect_python(def, text, out, true),
            "block" => collect_python(def, text, out, module),
            _ => {}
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
