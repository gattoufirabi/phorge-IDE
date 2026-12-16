//! Live templates: abbreviations that expand into snippets (Tab after the
//! abbreviation, or Ctrl+J). Built-ins can be overridden or extended in
//! `templates.toml` in the config folder:
//!
//! ```toml
//! [[template]]
//! abbr = "dd"
//! description = "dump and die"
//! context = "php"      # php, blade, twig, html, javascript, typescript,
//!                      # react (.jsx/.tsx), css, or any; several: "react,typescript"
//! body = "dd(${1:\$var});$0"
//! ```

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub abbr: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "any")]
    pub context: String,
    pub body: String,
}

fn any() -> String {
    "any".into()
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateFile {
    #[serde(default)]
    template: Vec<Template>,
}

impl Template {
    /// Whether this template applies in a file of the given context.
    pub fn applies(&self, context: &str) -> bool {
        self.context == "any" || self.context.split(',').any(|c| c.trim() == context)
    }
}

const BUILTIN: &[(&str, &str, &str, &str)] = &[
    // PHP
    (
        "php",
        "<?php header",
        "any",
        "<?php\n\ndeclare(strict_types=1);\n\n$0",
    ),
    (
        "cls",
        "class",
        "php",
        "namespace ${1:$NAMESPACE};\n\nfinal class ${2:$TM_FILENAME_BASE}\n{\n\t$0\n}",
    ),
    (
        "int",
        "interface",
        "php",
        "interface ${1:$TM_FILENAME_BASE}\n{\n\t$0\n}",
    ),
    (
        "enum",
        "backed enum",
        "php",
        "enum ${1:$TM_FILENAME_BASE}: ${2|string,int|}\n{\n\tcase ${3:Name} = ${4:'value'};$0\n}",
    ),
    (
        "fn",
        "function",
        "php",
        "function ${1:name}(${2}): ${3:void}\n{\n\t$0\n}",
    ),
    (
        "pubf",
        "public method",
        "php",
        "public function ${1:name}(${2}): ${3:void}\n{\n\t$0\n}",
    ),
    (
        "prif",
        "private method",
        "php",
        "private function ${1:name}(${2}): ${3:void}\n{\n\t$0\n}",
    ),
    (
        "prof",
        "protected method",
        "php",
        "protected function ${1:name}(${2}): ${3:void}\n{\n\t$0\n}",
    ),
    (
        "pubsf",
        "public static method",
        "php",
        "public static function ${1:name}(${2}): ${3:void}\n{\n\t$0\n}",
    ),
    (
        "__c",
        "constructor with promoted properties",
        "php",
        "public function __construct(\n\tprivate readonly ${1:Type} \\$${2:name},\n) {\n}$0",
    ),
    (
        "prop",
        "private property",
        "php",
        "private ${1:string} \\$${2:name};$0",
    ),
    (
        "get",
        "getter",
        "php",
        "public function get${1:Name}(): ${2:string}\n{\n\treturn \\$this->${3:name};\n}$0",
    ),
    (
        "fore",
        "foreach",
        "php",
        "foreach (${1:\\$items} as ${2:\\$item}) {\n\t$0\n}",
    ),
    (
        "forek",
        "foreach with key",
        "php",
        "foreach (${1:\\$items} as ${2:\\$key} => ${3:\\$value}) {\n\t$0\n}",
    ),
    (
        "for",
        "for loop",
        "php",
        "for (\\$${1:i} = 0; \\$$1 < ${2:\\$count}; \\$$1++) {\n\t$0\n}",
    ),
    ("if", "if", "php", "if (${1:\\$condition}) {\n\t$0\n}"),
    (
        "ife",
        "if / else",
        "php",
        "if (${1:\\$condition}) {\n\t$2\n} else {\n\t$0\n}",
    ),
    (
        "try",
        "try / catch",
        "php",
        "try {\n\t$1\n} catch (${2:\\\\Throwable} \\$${3:e}) {\n\t$0\n}",
    ),
    (
        "match",
        "match expression",
        "php",
        "match (${1:\\$value}) {\n\t${2:'a'} => ${3:1},\n\tdefault => ${4:null},\n};$0",
    ),
    (
        "fnn",
        "arrow function",
        "php",
        "fn(${1:\\$x}) => ${2:\\$x}$0",
    ),
    (
        "thr",
        "throw exception",
        "php",
        "throw new ${1:\\\\RuntimeException}(${2:'message'});$0",
    ),
    ("ret", "return", "php", "return $0;"),
    ("vd", "var_dump", "php", "var_dump(${1:\\$var});$0"),
    ("pr", "print_r", "php", "print_r(${1:\\$var});$0"),
    (
        "dd",
        "dump and die (Laravel / Symfony)",
        "php",
        "dd(${1:\\$var});$0",
    ),
    (
        "test",
        "PHPUnit test method",
        "php",
        "public function test${1:Something}(): void\n{\n\t$0\n}",
    ),
    (
        "it",
        "Pest test",
        "php",
        "it('${1:does something}', function () {\n\t$0\n});",
    ),
    // Blade
    (
        "@if",
        "Blade @if",
        "blade",
        "@if (${1:\\$condition})\n\t$0\n@endif",
    ),
    (
        "@fore",
        "Blade @foreach",
        "blade",
        "@foreach (${1:\\$items} as ${2:\\$item})\n\t$0\n@endforeach",
    ),
    (
        "@forelse",
        "Blade @forelse",
        "blade",
        "@forelse (${1:\\$items} as ${2:\\$item})\n\t$3\n@empty\n\t$0\n@endforelse",
    ),
    (
        "@sec",
        "Blade @section",
        "blade",
        "@section('${1:content}')\n\t$0\n@endsection",
    ),
    (
        "@ext",
        "Blade @extends",
        "blade",
        "@extends('${1:layouts.app}')$0",
    ),
    (
        "@inc",
        "Blade @include",
        "blade",
        "@include('${1:partials.name}')$0",
    ),
    (
        "@csrf",
        "form with CSRF",
        "blade",
        "<form method=\"${1:POST}\" action=\"{{ ${2:route('name')} }}\">\n\t@csrf\n\t$0\n</form>",
    ),
    // Twig
    (
        "for",
        "Twig for",
        "twig",
        "{% for ${1:item} in ${2:items} %}\n\t$0\n{% endfor %}",
    ),
    (
        "if",
        "Twig if",
        "twig",
        "{% if ${1:condition} %}\n\t$0\n{% endif %}",
    ),
    (
        "block",
        "Twig block",
        "twig",
        "{% block ${1:content} %}\n\t$0\n{% endblock %}",
    ),
    (
        "ext",
        "Twig extends",
        "twig",
        "{% extends '${1:base.html.twig}' %}$0",
    ),
    // HTML (also in Blade and Twig)
    (
        "html5",
        "HTML document",
        "html,blade,twig",
        "<!DOCTYPE html>\n<html lang=\"${1:en}\">\n<head>\n\t<meta charset=\"UTF-8\">\n\t<title>${2:Title}</title>\n</head>\n<body>\n\t$0\n</body>\n</html>",
    ),
    (
        "div",
        "div",
        "html,blade,twig",
        "<div class=\"${1}\">$0</div>",
    ),
    ("a", "link", "html,blade,twig", "<a href=\"${1:#}\">$0</a>"),
];

pub fn builtin_templates() -> Vec<Template> {
    BUILTIN
        .iter()
        .map(|(abbr, description, context, body)| Template {
            abbr: (*abbr).into(),
            description: (*description).into(),
            context: (*context).into(),
            body: (*body).into(),
        })
        .collect()
}

/// Built-ins plus the user's file; a user template replaces a built-in
/// with the same abbreviation and context.
pub fn load_templates(path: &Path) -> (Vec<Template>, Option<String>) {
    let mut all = builtin_templates();
    let err = extend_templates(&mut all, path);
    (all, err)
}

/// Adds a template file's templates (a missing file adds nothing); later
/// ones replace earlier ones with the same abbreviation and context.
pub fn extend_templates(all: &mut Vec<Template>, path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    match toml::from_str::<TemplateFile>(&text) {
        Ok(f) => {
            for t in f.template {
                all.retain(|b| !(b.abbr == t.abbr && b.context == t.context));
                all.push(t);
            }
            None
        }
        Err(e) => Some(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_expand_and_user_file_overrides() {
        assert!(builtin_templates().len() > 30);
        let dir = std::env::temp_dir().join(format!("phorge-tpl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("templates.toml");
        std::fs::write(&path, "[[template]]\nabbr = \"dd\"\ncontext = \"php\"\nbody = \"dump($1);\"\n\n[[template]]\nabbr = \"x\"\nbody = \"y\"\n").unwrap();
        let (all, err) = load_templates(&path);
        assert!(err.is_none());
        assert_eq!(all.iter().filter(|t| t.abbr == "dd").count(), 1);
        assert_eq!(
            all.iter().find(|t| t.abbr == "dd").unwrap().body,
            "dump($1);"
        );
        assert!(all.iter().find(|t| t.abbr == "x").unwrap().applies("blade"));
        std::fs::write(&path, "[[template]]\nnope = 1\n").unwrap();
        assert!(load_templates(&path).1.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
