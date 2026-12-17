//! What community plugins contribute beyond commands and themes: icon
//! packs, keyword languages and framework detection. Pure functions; the
//! app applies them when plugins (re)load.

use std::path::Path;

use phorge_config::{FrameworkDef, IconStyle, Plugin};
use phorge_syntax::GenericLang;
use serde_json::Value;

use crate::icons::{IconRules, PackIcon};
use crate::theme::c32;

/// Names of the icon packs the enabled plugins offer.
pub fn icon_pack_names(plugins: &[Plugin]) -> Vec<String> {
    plugins
        .iter()
        .filter_map(|p| {
            let file = p.manifest.icons.as_ref()?;
            phorge_config::load_icon_pack(&p.dir.join(file))
                .ok()
                .map(|pack| pack.name)
        })
        .collect()
}

fn style_icon(dir: &Path, s: &IconStyle) -> Option<PackIcon> {
    if let Some(img) = &s.image {
        return Some(PackIcon::Image(dir.join(img)));
    }
    if s.badge.trim().is_empty() {
        return None;
    }
    Some(PackIcon::Badge {
        bg: s
            .color
            .map_or(egui::Color32::from_rgb(0x6f, 0x73, 0x7a), c32),
        fg: s.text.map_or(egui::Color32::WHITE, c32),
        text: s.badge.trim().chars().take(2).collect(),
    })
}

/// Icon rules: the chosen pack first, then the icons of plugin languages.
/// Errors (a pack that no longer parses) are returned for the user.
pub fn icon_rules(plugins: &[Plugin], chosen_pack: &str) -> (IconRules, Vec<String>) {
    let mut rules = IconRules::default();
    let mut errors = Vec::new();
    if !chosen_pack.is_empty() {
        for p in plugins {
            let Some(file) = &p.manifest.icons else {
                continue;
            };
            match phorge_config::load_icon_pack(&p.dir.join(file)) {
                Ok(pack) if pack.name == chosen_pack => {
                    for f in &pack.file {
                        if let Some(icon) = style_icon(&p.dir, &f.style()) {
                            rules.files.push((f.pattern.clone(), icon));
                        }
                    }
                    for f in &pack.folder {
                        rules.folders.push((f.pattern.clone(), c32(f.color)));
                    }
                }
                Ok(_) => {}
                Err(e) => errors.push(format!("plugin {}: {e}", p.key)),
            }
        }
    }
    for p in plugins {
        for l in &p.manifest.languages {
            let Some(icon) = l.icon.as_ref().and_then(|s| style_icon(&p.dir, s)) else {
                continue;
            };
            for e in &l.extensions {
                rules
                    .files
                    .push((format!("*.{}", e.trim_start_matches('.')), icon.clone()));
            }
            for n in &l.file_names {
                rules.files.push((n.clone(), icon.clone()));
            }
        }
    }
    (rules, errors)
}

/// The keyword languages of the enabled plugins.
pub fn languages(plugins: &[Plugin]) -> Vec<GenericLang> {
    plugins
        .iter()
        .flat_map(|p| &p.manifest.languages)
        .map(|l| GenericLang {
            name: l.name.clone(),
            extensions: l.extensions.clone(),
            file_names: l.file_names.clone(),
            line_comment: l.line_comment.clone(),
            block_comment: match l.block_comment.as_slice() {
                [open, close] => Some((open.clone(), close.clone())),
                _ => None,
            },
            strings: l.strings.clone(),
            keywords: l.keywords.iter().cloned().collect(),
            types: l.types.iter().cloned().collect(),
            constants: l.constants.iter().cloned().collect(),
            case_sensitive: l.case_sensitive,
        })
        .collect()
}

fn json_has(root: &Path, file: &str, sections: &[&str], names: &[String]) -> bool {
    let Some(v) = std::fs::read_to_string(root.join(file))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return false;
    };
    names.iter().any(|n| {
        sections
            .iter()
            .any(|s| v.get(s).and_then(|d| d.get(n.as_str())).is_some())
    })
}

/// `name` as a whole word (package names in requirements, go.mod, Gemfile).
fn text_has(root: &Path, files: &[&str], names: &[String]) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || "-_./".contains(c);
    files
        .iter()
        .filter_map(|f| std::fs::read_to_string(root.join(f)).ok())
        .any(|text| {
            let lower = text.to_lowercase();
            names.iter().any(|n| {
                let n = n.to_lowercase();
                lower.match_indices(&n).any(|(at, _)| {
                    let before = lower[..at].chars().next_back();
                    let after = lower[at + n.len()..].chars().next();
                    !before.is_some_and(is_word) && !after.is_some_and(is_word)
                })
            })
        })
}

/// A crate in Cargo.toml's dependency tables (also in workspace members
/// one level down, e.g. `crates/*/Cargo.toml`).
fn cargo_has(root: &Path, names: &[String]) -> bool {
    let has = |file: &Path| {
        let Some(t) = std::fs::read_to_string(file)
            .ok()
            .and_then(|s| s.parse::<toml::Table>().ok())
        else {
            return false;
        };
        let tables = [
            t.get("dependencies"),
            t.get("dev-dependencies"),
            t.get("workspace").and_then(|w| w.get("dependencies")),
        ];
        tables
            .into_iter()
            .flatten()
            .filter_map(|d| d.as_table())
            .any(|d| names.iter().any(|n| d.contains_key(n)))
    };
    if has(&root.join("Cargo.toml")) {
        return true;
    }
    ["crates", "packages", "apps", "src-tauri"]
        .iter()
        .any(|dir| {
            let d = root.join(dir);
            d.join("Cargo.toml").is_file() && has(&d.join("Cargo.toml"))
                || std::fs::read_dir(&d)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|e| has(&e.path().join("Cargo.toml")))
        })
}

/// Whether a plugin framework is used by the project at `root`.
pub fn detects(def: &FrameworkDef, root: &Path) -> bool {
    let d = &def.detect;
    d.files.iter().any(|f| root.join(f).exists())
        || (!d.composer.is_empty()
            && json_has(
                root,
                "composer.json",
                &["require", "require-dev"],
                &d.composer,
            ))
        || (!d.npm.is_empty()
            && json_has(
                root,
                "package.json",
                &["dependencies", "devDependencies"],
                &d.npm,
            ))
        || (!d.pip.is_empty()
            && text_has(
                root,
                &[
                    "requirements.txt",
                    "requirements-dev.txt",
                    "pyproject.toml",
                    "Pipfile",
                ],
                &d.pip,
            ))
        || (!d.go.is_empty() && text_has(root, &["go.mod"], &d.go))
        || (!d.gem.is_empty() && text_has(root, &["Gemfile"], &d.gem))
        || (!d.cargo.is_empty() && cargo_has(root, &d.cargo))
}

/// The plugin frameworks found in a project: (plugin key, definition).
pub fn detect_all(plugins: &[Plugin], root: &Path) -> Vec<(String, FrameworkDef)> {
    plugins
        .iter()
        .flat_map(|p| p.manifest.frameworks.iter().map(move |f| (p, f)))
        .filter(|(_, f)| detects(f, root))
        .map(|(p, f)| (p.key.clone(), f.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(toml_src: &str) -> FrameworkDef {
        toml::from_str(toml_src).unwrap()
    }

    #[test]
    fn detects_frameworks_by_files_and_packages() {
        let root = std::env::temp_dir().join(format!("phorge-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin/cake"), "").unwrap();
        std::fs::write(
            root.join("composer.json"),
            r#"{"require": {"cakephp/cakephp": "^5.0"}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"devDependencies": {"astro": "4"}}"#,
        )
        .unwrap();
        std::fs::write(root.join("requirements.txt"), "Django==5.0\nflask-cors\n").unwrap();
        std::fs::write(root.join("Gemfile"), "gem 'rails', '~> 7.1'\n").unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"axum-app\"\n[dependencies]\naxum = \"0.7\"\ntokio = { version = \"1\" }\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("src-tauri")).unwrap();
        std::fs::write(
            root.join("src-tauri/Cargo.toml"),
            "[dependencies]\ntauri = \"2\"\n",
        )
        .unwrap();

        assert!(detects(
            &def("name='Cake'\ndetect={files=['bin/cake']}"),
            &root
        ));
        assert!(detects(
            &def("name='Cake'\ndetect={composer=['cakephp/cakephp']}"),
            &root
        ));
        assert!(detects(&def("name='Astro'\ndetect={npm=['astro']}"), &root));
        assert!(detects(
            &def("name='Django'\ndetect={pip=['django']}"),
            &root
        ));
        // A whole package name, not a prefix of another one.
        assert!(!detects(
            &def("name='Flask'\ndetect={pip=['flask']}"),
            &root
        ));
        assert!(detects(&def("name='Rails'\ndetect={gem=['rails']}"), &root));
        assert!(!detects(
            &def("name='Gin'\ndetect={go=['github.com/gin-gonic/gin']}"),
            &root
        ));
        assert!(detects(&def("name='Axum'\ndetect={cargo=['axum']}"), &root));
        // The package's own name is not a dependency.
        assert!(!detects(
            &def("name='X'\ndetect={cargo=['axum-app']}"),
            &root
        ));
        assert!(detects(
            &def("name='Tauri'\ndetect={cargo=['tauri']}"),
            &root
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The bundled Rust and Go web plugins find their frameworks.
    #[test]
    fn bundled_rust_and_go_web_plugins() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let (plugins, errors) = phorge_config::load_plugins(&dir);
        assert!(errors.is_empty(), "{errors:?}");
        let root = std::env::temp_dir().join(format!("phorge-fw-{}", std::process::id()));
        let found = |files: &[(&str, &str)]| {
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            for (f, text) in files {
                std::fs::write(root.join(f), text).unwrap();
            }
            let mut names: Vec<String> = detect_all(&plugins, &root)
                .into_iter()
                .map(|(_, f)| f.name)
                .collect();
            names.sort();
            names
        };
        let gomod = "module example.com/api\n\ngo 1.22\n\nrequire (\n\tgithub.com/labstack/echo/v4 v4.11.4\n\tgithub.com/gofiber/fiber/v2 v2.52.0\n\tgithub.com/go-chi/chi/v5 v5.0.12\n)\n";
        assert_eq!(found(&[("go.mod", gomod)]), ["Chi", "Echo", "Fiber"]);
        assert_eq!(
            found(&[(
                "go.mod",
                "module x\nrequire github.com/gin-gonic/gin v1.9.1\n"
            )]),
            ["Gin"]
        );
        assert_eq!(
            found(&[(
                "Cargo.toml",
                "[package]\nname = \"web\"\n[dependencies]\naxum = \"0.7\"\nleptos = { version = \"0.6\" }\n"
            )]),
            ["Axum", "Leptos"]
        );
        assert!(found(&[("go.mod", "module plain\n")]).is_empty());
        let _ = std::fs::remove_dir_all(&root);

        let rust = languages(&plugins);
        let rust = rust
            .iter()
            .find(|l| l.name == "Rust")
            .expect("Rust language");
        let l = phorge_syntax::GenericLang::new(rust.clone());
        let spans = phorge_syntax::GenericLang::handles(&l, "main.rs");
        assert!(spans);
    }
}
