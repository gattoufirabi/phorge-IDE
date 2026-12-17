//! Plugin Manager: the installed plugins (turn each on or off) and the
//! plugins bundled with Phorge, installed into the plugins folder in one click.

use egui::{Context, RichText, Ui};
use phorge_config::{Plugin, PluginManifest};

use super::PhorgeApp;

/// A plugin shipped inside the binary.
pub(super) struct Bundled {
    pub key: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

macro_rules! bundled {
    ($key:literal, [$($f:literal),* $(,)?]) => {
        Bundled {
            key: $key,
            files: &[$(($f, include_str!(concat!("../../../../plugins/", $key, "/", $f)))),*],
        }
    };
}

pub(super) const BUNDLED: &[Bundled] = &[
    bundled!("react", ["plugin.toml", "templates.toml"]),
    bundled!("nextjs", ["plugin.toml", "templates.toml"]),
    bundled!("go", ["plugin.toml", "templates.toml"]),
    bundled!("python", ["plugin.toml", "templates.toml"]),
    bundled!("rust", ["plugin.toml", "templates.toml"]),
    bundled!("go-web", ["plugin.toml", "templates.toml"]),
    bundled!(
        "theme-pack",
        [
            "plugin.toml",
            "themes/dracula.toml",
            "themes/nord.toml",
            "themes/gruvbox-dark.toml",
            "themes/one-dark.toml",
            "themes/tokyo-night.toml",
            "themes/catppuccin-mocha.toml",
            "themes/solarized-light.toml",
            "themes/catppuccin-latte.toml",
        ]
    ),
    bundled!(
        "high-contrast",
        [
            "plugin.toml",
            "themes/high-contrast-dark.toml",
            "themes/high-contrast-light.toml"
        ]
    ),
];

/// Rewrites installed bundled plugins that are older than the copy built
/// into this Phorge (their files are copied once, at install time).
/// Returns the names of the plugins updated.
pub(super) fn update_bundled(plugins_dir: &std::path::Path) -> Vec<String> {
    let mut updated = Vec::new();
    for b in BUNDLED {
        let dir = plugins_dir.join(b.key);
        let Some(shipped) = b.manifest() else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(dir.join("plugin.toml")) else {
            continue;
        };
        let Ok(installed) = toml::from_str::<PluginManifest>(&text) else {
            continue;
        };
        if crate::toolchains::cmp_versions(&shipped.version, &installed.version)
            != std::cmp::Ordering::Greater
        {
            continue;
        }
        let ok = b.files.iter().all(|(f, text)| {
            let path = dir.join(f);
            path.parent()
                .is_none_or(|p| std::fs::create_dir_all(p).is_ok())
                && std::fs::write(path, text).is_ok()
        });
        if ok {
            updated.push(format!("{} {}", shipped.name, shipped.version));
        }
    }
    updated
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Installed,
    Bundled,
    Community,
}

#[derive(Default)]
pub(super) struct PluginManager {
    pub(super) tab: Tab,
    pub(super) open: bool,
    /// Every installed plugin, turned off ones included.
    pub(super) installed: Vec<Plugin>,
}

impl Bundled {
    fn manifest(&self) -> Option<PluginManifest> {
        toml::from_str(self.files.first()?.1).ok()
    }

    fn template_count(&self) -> usize {
        self.files
            .iter()
            .filter(|(f, _)| f.ends_with("templates.toml"))
            .map(|(_, t)| t.matches("[[template]]").count())
            .sum()
    }
}

/// "3 commands · 8 themes · 14 snippets · language server".
fn summary(m: &PluginManifest, templates: usize) -> String {
    let mut parts = Vec::new();
    let mut count = |n: usize, one: &str, many: &str| {
        if n > 0 {
            parts.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    };
    count(m.commands.len(), "command", "commands");
    count(m.themes.len(), "theme", "themes");
    count(templates, "snippet", "snippets");
    count(m.panels.len(), "panel", "panels");
    count(
        m.language_servers.len(),
        "language server",
        "language servers",
    );
    count(m.on_save.len(), "on-save hook", "on-save hooks");
    if m.wasm.is_some() {
        parts.push("WebAssembly".into());
    }
    parts.join(" · ")
}

fn installed_templates(p: &Plugin) -> usize {
    p.manifest
        .templates
        .iter()
        .filter_map(|t| std::fs::read_to_string(p.dir.join(t)).ok())
        .map(|t| t.matches("[[template]]").count())
        .sum()
}

enum Act {
    Toggle(String, bool),
    Install(usize),
}

impl PhorgeApp {
    /// Writes a bundled plugin into the plugins folder (replacing its files).
    pub(super) fn install_bundled(&mut self, ctx: &Context, i: usize) {
        let b = &BUNDLED[i];
        let dir = self.store.plugins_dir().join(b.key);
        let result = b.files.iter().try_for_each(|(f, text)| {
            let path = dir.join(f);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, text)
        });
        let name = b.manifest().map_or_else(|| b.key.to_owned(), |m| m.name);
        match result {
            Ok(()) => {
                self.settings.plugins.disabled.retain(|k| k != b.key);
                self.settings_changed(ctx);
                let hint = if b.manifest().is_some_and(|m| !m.themes.is_empty()) {
                    " — pick a theme in Settings > Appearance"
                } else {
                    ""
                };
                self.notify(format!("Installed {name}{hint}"));
            }
            Err(e) => self.notify(format!("Could not install {name}: {e}")),
        }
    }

    pub(super) fn plugin_manager(&mut self, ctx: &Context) {
        if !self.plugin_mgr.open {
            return;
        }
        let mut open = true;
        let mut act: Option<Act> = None;
        let mut command: Option<&str> = None;
        let disabled = self.settings.plugins.disabled.clone();
        let mut installed_act: Option<super::community_ui::InstalledAct> = None;
        egui::Window::new("Plugins").open(&mut open).default_width(560.0).collapsible(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Open plugins folder").clicked() {
                    command = Some("plugins.open_folder");
                }
                if ui.button("⟳ Reload").clicked() {
                    command = Some("plugins.reload");
                }
            });
            ui.horizontal(|ui| {
                let n = self.plugin_mgr.installed.len();
                let tab = &mut self.plugin_mgr.tab;
                ui.selectable_value(tab, Tab::Installed, RichText::new(format!("Installed ({n})")).strong());
                ui.selectable_value(tab, Tab::Bundled, RichText::new("Bundled").strong());
                ui.selectable_value(tab, Tab::Community, RichText::new("Community").strong());
            });
            ui.separator();
            let tab = self.plugin_mgr.tab;
            egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                if tab == Tab::Installed {
                if self.plugin_mgr.installed.is_empty() {
                    ui.weak("No plugins yet. Install bundled ones or browse the Community tab, or copy a plugin folder into the plugins folder.");
                }
                for p in &self.plugin_mgr.installed {
                    let on = !disabled.contains(&p.key);
                    plugin_row(ui, &p.manifest, &summary(&p.manifest, installed_templates(p)), |ui| {
                        let mut v = on;
                        if ui.checkbox(&mut v, "").on_hover_text(if on { "Turn off" } else { "Turn on" }).changed() {
                            act = Some(Act::Toggle(p.key.clone(), v));
                        }
                        self.installed_actions(ui, &p.key, &p.dir, &mut installed_act);
                        if let Some(i) = BUNDLED.iter().position(|b| b.key == p.key) {
                            let current = BUNDLED[i].files.iter().all(|(f, t)| std::fs::read_to_string(p.dir.join(f)).is_ok_and(|x| x == *t));
                            if !current && ui.small_button("Update").on_hover_text("Replace with the version bundled with Phorge").clicked() {
                                act = Some(Act::Install(i));
                            }
                        }
                    });
                }
                }
                if tab == Tab::Bundled {
                let mut any = false;
                for (i, b) in BUNDLED.iter().enumerate() {
                    if self.plugin_mgr.installed.iter().any(|p| p.key == b.key) {
                        continue;
                    }
                    let Some(m) = b.manifest() else { continue };
                    any = true;
                    plugin_row(ui, &m, &summary(&m, b.template_count()), |ui| {
                        if ui.button("Install").clicked() {
                            act = Some(Act::Install(i));
                        }
                    });
                }
                if !any {
                    ui.weak("All bundled plugins are installed.");
                }
                }
                if tab == Tab::Community {
                    self.community_section(ui, ctx);
                }
            });
        });
        self.plugin_mgr.open = open;
        if let Some(a) = installed_act {
            self.apply_installed_act(ctx, a);
        }
        if let Some(c) = command {
            self.run_command(ctx, c);
        }
        match act {
            Some(Act::Toggle(key, on)) => {
                self.settings.plugins.disabled.retain(|k| *k != key);
                if !on {
                    self.settings.plugins.disabled.push(key);
                }
                self.settings_changed(ctx);
            }
            Some(Act::Install(i)) => self.install_bundled(ctx, i),
            None => {}
        }
    }
}

fn plugin_row(ui: &mut Ui, m: &PluginManifest, summary: &str, actions: impl FnOnce(&mut Ui)) {
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(&m.name).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
        });
        if !m.description.is_empty() {
            ui.label(&m.description);
        }
        ui.weak(summary);
    });
}

#[cfg(test)]
mod update_tests {
    #[test]
    fn older_bundled_copies_are_updated_once() {
        let dir = std::env::temp_dir().join(format!("phorge-bundled-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("go-web")).unwrap();
        std::fs::write(
            dir.join("go-web/plugin.toml"),
            "name = \"Go Web Frameworks\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        let up = super::update_bundled(&dir);
        assert_eq!(up.len(), 1, "{up:?}");
        assert!(up[0].starts_with("Go Web Frameworks"));
        let text = std::fs::read_to_string(dir.join("go-web/plugin.toml")).unwrap();
        assert!(text.contains("[[frameworks.routes]]"));
        assert!(dir.join("go-web/templates.toml").is_file());
        assert!(
            super::update_bundled(&dir).is_empty(),
            "nothing the second time"
        );
        assert!(!dir.join("rust").exists(), "plugins not installed stay so");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
