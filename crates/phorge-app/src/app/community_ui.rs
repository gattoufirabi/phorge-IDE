//! The Community part of the Plugin Manager: install from a Git URL, an
//! archive or a folder (after reviewing what the plugin runs), browse
//! community indexes, update / uninstall, and create a new plugin.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use egui::{Context, RichText, Ui};
use phorge_config::PluginManifest;

use super::PhorgeApp;
use crate::plugin_install::{self as pi, IndexEntry, Scaffold};

enum Msg {
    Staged {
        source: String,
        result: Result<(PathBuf, Box<PluginManifest>), String>,
    },
    Index(Vec<IndexEntry>, Vec<String>),
}

pub(super) struct Review {
    source: String,
    root: PathBuf,
    manifest: PluginManifest,
    key: String,
    /// Replaces an installed plugin.
    update: bool,
}

#[derive(Default)]
pub(super) struct CommunityState {
    source: String,
    busy: Option<String>,
    rx: Option<Receiver<Msg>>,
    pub(super) review: Option<Review>,
    pub(super) index: Vec<IndexEntry>,
    index_errors: Vec<String>,
    index_loaded: bool,
    new_index: String,
    filter: String,
    confirm_uninstall: Option<String>,
    new_name: String,
    new_kinds: Scaffold,
}

impl PhorgeApp {
    /// Fetches and checks a plugin in the background; a review follows.
    pub(super) fn stage_plugin(&mut self, source: String) {
        let (tx, rx) = channel();
        let work = std::env::temp_dir().join(format!(
            "phorge-plugin-stage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        self.community.busy = Some(format!("Fetching {source}…"));
        self.community.rx = Some(rx);
        std::thread::spawn(move || {
            let result = pi::stage(&source, &work)
                .and_then(|root| pi::read_staged(&root).map(|m| (root, Box::new(m))));
            let _ = tx.send(Msg::Staged { source, result });
        });
    }

    fn load_indexes(&mut self) {
        let locations = self.settings.plugins.indexes.clone();
        let (tx, rx) = channel();
        self.community.busy = Some("Loading community indexes…".into());
        self.community.rx = Some(rx);
        self.community.index_loaded = true;
        std::thread::spawn(move || {
            let (mut all, mut errors) = (Vec::new(), Vec::new());
            for l in &locations {
                match pi::fetch_index(l) {
                    Ok(e) => all.extend(e),
                    Err(e) => errors.push(e),
                }
            }
            let _ = tx.send(Msg::Index(all, errors));
        });
    }

    fn poll_community(&mut self, ctx: &Context) {
        let Some(rx) = &self.community.rx else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        let Ok(msg) = rx.try_recv() else { return };
        self.community.rx = None;
        self.community.busy = None;
        match msg {
            Msg::Staged { source, result } => match result {
                Ok((root, manifest)) => {
                    let key = pi::plugin_key(&manifest.name);
                    let update = self.plugin_mgr.installed.iter().any(|p| p.key == key);
                    self.community.review = Some(Review {
                        source,
                        root,
                        manifest: *manifest,
                        key,
                        update,
                    });
                }
                Err(e) => self.notify(format!("Could not get the plugin: {e}")),
            },
            Msg::Index(entries, errors) => {
                self.community.index = entries;
                self.community.index_errors = errors;
            }
        }
    }

    /// The installed version of an index entry, if any.
    fn installed_version(&self, e: &IndexEntry) -> Option<String> {
        let key = pi::plugin_key(&e.name);
        self.plugin_mgr
            .installed
            .iter()
            .find(|p| p.key == key || p.manifest.name == e.name)
            .map(|p| p.manifest.version.clone())
    }

    pub(super) fn uninstall_plugin(&mut self, ctx: &Context, key: &str) {
        let dir = self.store.plugins_dir().join(key);
        match pi::remove_tree(&dir) {
            Ok(()) => {
                self.settings.plugins.disabled.retain(|k| k != key);
                self.settings_changed(ctx);
                self.notify(format!("Uninstalled {key}"));
            }
            Err(e) => self.notify(format!("Could not uninstall {key}: {e}")),
        }
    }

    /// Install box, indexes and the new-plugin form (inside the Plugins window).
    pub(super) fn community_section(&mut self, ui: &mut Ui, ctx: &Context) {
        ui.label("Themes, icon packs, languages, frameworks and tools shared by others.");
        ui.add_space(4.0);
        let busy = self.community.busy.is_some();
        let mut stage: Option<String> = None;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.community.source)
                    .hint_text("Git URL, .zip / .tar.gz (URL or file), or folder")
                    .desired_width(330.0),
            );
            if ui
                .add_enabled(!busy, egui::Button::new("Install…"))
                .clicked()
            {
                stage = Some(self.community.source.trim().to_owned());
            }
            if ui
                .add_enabled(!busy, egui::Button::new("📂"))
                .on_hover_text("Install from a folder")
                .clicked()
                && let Some(dir) = super::FileDialog::new().pick_folder()
            {
                stage = Some(dir.display().to_string());
            }
        });
        if let Some(b) = &self.community.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(b);
            });
        }

        // Indexes.
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Browse").strong());
            if !self.settings.plugins.indexes.is_empty()
                && ui
                    .add_enabled(!busy, egui::Button::new("⟳"))
                    .on_hover_text("Reload the indexes")
                    .clicked()
            {
                self.load_indexes();
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.community.filter)
                    .hint_text("🔍 search")
                    .desired_width(160.0),
            );
        });
        if self.settings.plugins.indexes.is_empty() {
            ui.weak("No community index yet. Add the URL (or path) of an index.toml below; docs/PLUGINS.md explains the format.");
        } else if !self.community.index_loaded && !busy {
            self.load_indexes();
        }
        for e in &self.community.index_errors {
            ui.colored_label(ui.visuals().warn_fg_color, e);
        }
        let filter = self.community.filter.to_lowercase();
        let entries: Vec<IndexEntry> = self
            .community
            .index
            .iter()
            .filter(|e| {
                filter.is_empty()
                    || format!(
                        "{} {} {} {}",
                        e.name,
                        e.description,
                        e.author,
                        e.kinds.join(" ")
                    )
                    .to_lowercase()
                    .contains(&filter)
            })
            .cloned()
            .collect();
        for e in &entries {
            let installed = self.installed_version(e);
            ui.group(|ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&e.name).strong());
                    if !e.version.is_empty() {
                        ui.weak(format!("v{}", e.version));
                    }
                    if !e.author.is_empty() {
                        ui.weak(format!("by {}", e.author));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let newer = installed.as_ref().is_some_and(|v| {
                            !e.version.is_empty()
                                && crate::toolchains::cmp_versions(&e.version, v).is_gt()
                        });
                        let label = match (&installed, newer) {
                            (None, _) => Some("Install…"),
                            (Some(_), true) => Some("Update…"),
                            (Some(_), false) => None,
                        };
                        match label {
                            Some(l) => {
                                if ui.add_enabled(!busy, egui::Button::new(l)).clicked() {
                                    stage = Some(e.source.clone());
                                }
                            }
                            None => {
                                ui.weak("Installed");
                            }
                        }
                        if !e.homepage.is_empty() {
                            ui.hyperlink_to("Home", &e.homepage);
                        }
                    });
                });
                if !e.description.is_empty() {
                    ui.label(&e.description);
                }
                if !e.kinds.is_empty() {
                    ui.weak(e.kinds.join(" · "));
                }
            });
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.community.new_index)
                    .hint_text("index URL or path (index.toml)")
                    .desired_width(260.0),
            );
            if ui.button("+ Add index").clicked() && !self.community.new_index.trim().is_empty() {
                let loc = self.community.new_index.trim().to_owned();
                if !self.settings.plugins.indexes.contains(&loc) {
                    self.settings.plugins.indexes.push(loc);
                    self.settings_changed(ctx);
                }
                self.community.new_index.clear();
                self.community.index_loaded = false;
            }
        });
        let mut remove_index = None;
        for (i, l) in self.settings.plugins.indexes.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.weak(l);
                if ui
                    .small_button("×")
                    .on_hover_text("Remove this index")
                    .clicked()
                {
                    remove_index = Some(i);
                }
            });
        }
        if let Some(i) = remove_index {
            self.settings.plugins.indexes.remove(i);
            self.settings_changed(ctx);
            self.community.index.clear();
            self.community.index_loaded = false;
        }

        // New plugin.
        ui.add_space(6.0);
        egui::CollapsingHeader::new(RichText::new("Create a plugin").strong())
            .id_salt("new-plugin")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.text_edit_singleline(&mut self.community.new_name);
                });
                let k = &mut self.community.new_kinds;
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut k.theme, "Theme (from the current one)");
                    ui.checkbox(&mut k.icons, "Icon pack");
                    ui.checkbox(&mut k.language, "Language");
                    ui.checkbox(&mut k.framework, "Framework");
                    ui.checkbox(&mut k.command, "Command");
                });
                if ui.button("Create and open plugin.toml").clicked() {
                    self.create_plugin(ctx);
                }
            });
        if let Some(s) = stage
            && !s.is_empty()
        {
            self.stage_plugin(s);
        }
    }

    fn create_plugin(&mut self, ctx: &Context) {
        let name = self.community.new_name.trim().to_owned();
        if name.is_empty() {
            return self.notify("Give the plugin a name first".into());
        }
        let dir = self.store.plugins_dir().join(pi::plugin_key(&name));
        let mut theme = self.theme.clone();
        theme.name = format!("{name} Theme");
        let theme_toml = toml::to_string_pretty(&theme).unwrap_or_default();
        match pi::scaffold(&dir, &name, self.community.new_kinds, &theme_toml) {
            Ok(manifest) => {
                self.community.new_name.clear();
                self.settings_changed(ctx);
                self.open_file(&manifest);
                self.notify(format!(
                    "Created {} — edit it, then Plugins > Reload",
                    dir.display()
                ));
            }
            Err(e) => self.notify(format!("Could not create the plugin: {e}")),
        }
    }

    /// Background work and the install review; call every frame.
    pub(super) fn community_review(&mut self, ctx: &Context) {
        self.poll_community(ctx);
        let Some(r) = &self.community.review else {
            return;
        };
        let runs = pi::runs(&r.manifest);
        let kinds = pi::kinds(&r.manifest);
        let mut choice: Option<bool> = None;
        egui::Modal::new("plugin_review".into()).show(ctx, |ui| {
            ui.set_max_width(520.0);
            let m = &r.manifest;
            ui.heading(format!(
                "{} {}",
                if r.update { "Update" } else { "Install" },
                m.name
            ));
            let mut meta = Vec::new();
            if !m.version.is_empty() {
                meta.push(format!("v{}", m.version));
            }
            if !m.author.is_empty() {
                meta.push(format!("by {}", m.author));
            }
            if !m.license.is_empty() {
                meta.push(m.license.clone());
            }
            if !meta.is_empty() {
                ui.weak(meta.join(" · "));
            }
            if !m.description.is_empty() {
                ui.label(&m.description);
            }
            if !m.homepage.is_empty() {
                ui.hyperlink(&m.homepage);
            }
            ui.weak(format!("From {}", r.source));
            if !kinds.is_empty() {
                ui.add_space(4.0);
                ui.label(format!("Adds: {}", kinds.join(" · ")));
            }
            ui.add_space(6.0);
            if runs.is_empty() {
                ui.colored_label(
                    egui::Color32::from_rgb(0x5f, 0xaf, 0x5f),
                    "✔ Runs no programs: it only brings themes, icons, snippets or languages.",
                );
            } else {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "⚠ This plugin runs programs on your computer. Install it only if you trust its author:",
                );
                egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                    for line in &runs {
                        ui.monospace(format!("• {line}"));
                    }
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if r.update { "Update plugin" } else { "Install plugin" };
                if ui.button(RichText::new(label).strong()).clicked() {
                    choice = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    choice = Some(false);
                }
            });
        });
        let Some(install) = choice else { return };
        let Some(r) = self.community.review.take() else {
            return;
        };
        if !install {
            return;
        }
        match pi::install(&r.root, &self.store.plugins_dir(), &r.key, &r.source) {
            Ok(_) => {
                self.settings.plugins.disabled.retain(|k| *k != r.key);
                self.settings_changed(ctx);
                self.plugin_mgr.tab = super::plugin_manager::Tab::Installed;
                let mut hints = Vec::new();
                if !r.manifest.themes.is_empty() {
                    hints.push("themes in Settings > Appearance");
                }
                if r.manifest.icons.is_some() {
                    hints.push("its icons in Settings > Appearance > File icons");
                }
                let hint = if hints.is_empty() {
                    String::new()
                } else {
                    format!(" — pick {}", hints.join(" and "))
                };
                self.notify(format!(
                    "{} {}{hint}",
                    if r.update { "Updated" } else { "Installed" },
                    r.manifest.name
                ));
            }
            Err(e) => self.notify(format!("Could not install {}: {e}", r.manifest.name)),
        }
    }

    /// Update / Uninstall buttons of an installed plugin row.
    pub(super) fn installed_actions(
        &self,
        ui: &mut Ui,
        key: &str,
        dir: &std::path::Path,
        out: &mut Option<InstalledAct>,
    ) {
        let confirm = self.community.confirm_uninstall.as_deref() == Some(key);
        let label = if confirm {
            "Confirm uninstall"
        } else {
            "Uninstall"
        };
        if ui
            .small_button(label)
            .on_hover_text("Deletes the plugin folder")
            .clicked()
        {
            *out = Some(if confirm {
                InstalledAct::Uninstall(key.to_owned())
            } else {
                InstalledAct::AskUninstall(key.to_owned())
            });
        }
        if let Some(src) = pi::source_of(dir)
            && ui
                .small_button("Update…")
                .on_hover_text(format!("Fetch again from {src}"))
                .clicked()
        {
            *out = Some(InstalledAct::Update(src));
        }
    }

    pub(super) fn apply_installed_act(&mut self, ctx: &Context, act: InstalledAct) {
        match act {
            InstalledAct::AskUninstall(k) => self.community.confirm_uninstall = Some(k),
            InstalledAct::Uninstall(k) => {
                self.community.confirm_uninstall = None;
                self.uninstall_plugin(ctx, &k);
            }
            InstalledAct::Update(src) => self.stage_plugin(src),
        }
    }
}

pub(super) enum InstalledAct {
    AskUninstall(String),
    Uninstall(String),
    Update(String),
}
