//! The compact window chrome (PhpStorm-style "new UI"): one toolbar row with
//! the main menu behind ☰, project and branch switchers, the run widget and
//! search; a narrow stripe of tool-window icons on the left; a one-line
//! header above the open tool window; and a breadcrumb in the status bar.

use egui::{Color32, Context, RichText, Ui, vec2};

use super::PhorgeApp;
use super::apps_ui::Pick;
use crate::git::GitAction;
use crate::panels::BottomTab;

impl PhorgeApp {
    /// Tool windows of the bottom area: (tab, icon, title, command for the shortcut hint).
    fn tool_windows(&self) -> Vec<(BottomTab, &'static str, String, &'static str)> {
        let mut v = vec![
            (BottomTab::Problems, "⚠", "Problems".to_owned(), ""),
            (BottomTab::Find, "🔍", "Find".to_owned(), "search.in_files"),
            (BottomTab::Run, "▶", "Run".to_owned(), ""),
            (BottomTab::Apps, "🚀", "Apps".to_owned(), "view.apps"),
            (
                BottomTab::Terminal,
                "🖳",
                "Terminal".to_owned(),
                "view.terminal",
            ),
            (BottomTab::Git, "🔀", "Git".to_owned(), "view.git"),
            (BottomTab::Tests, "🔬", "Tests".to_owned(), "view.tests"),
            (BottomTab::Debug, "🐞", "Debug".to_owned(), "view.debug"),
            (
                BottomTab::Database,
                "🗄",
                "Database".to_owned(),
                "view.database",
            ),
            (BottomTab::Docker, "🐳", "Docker".to_owned(), "view.docker"),
            (
                BottomTab::Composer,
                "📦",
                "Composer".to_owned(),
                "view.composer",
            ),
        ];
        if let Some(t) = self.framework_title() {
            v.push((BottomTab::Framework, "🌐", t, "view.framework"));
        }
        v.push((
            BottomTab::References,
            "🔗",
            "References".to_owned(),
            "navigate.references",
        ));
        for (i, (_, _, title)) in self.plugin_panels().into_iter().enumerate() {
            v.push((BottomTab::PluginPanel(i as u16), "🔌", title, ""));
        }
        v.push((BottomTab::Log, "📜", "Language Server log".to_owned(), ""));
        v
    }

    fn hint(&self, title: &str, cmd: &str) -> String {
        match self.keymap.shortcut_for(cmd) {
            Some(k) if !cmd.is_empty() => format!("{title}  ({k})"),
            _ => title.to_owned(),
        }
    }

    pub(super) fn main_toolbar(&mut self, ctx: &Context) {
        let mut chosen: Option<String> = None;
        let mut checkout: Option<String> = None;
        let mut open_folder = false;
        let mut open_project: Option<std::path::PathBuf> = None;
        egui::TopBottomPanel::top("toolbar")
            .exact_height(36.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if self.settings.ui.compact_menu {
                        ui.menu_button(RichText::new("☰").size(16.0), |ui| {
                            chosen = self.menus(ui);
                        })
                        .response
                        .on_hover_text("Main menu");
                    }

                    // Project switcher.
                    let project = self
                        .project
                        .as_ref()
                        .map_or("No project".to_owned(), |p| p.tree.root.name.clone());
                    ui.menu_button(RichText::new(format!("{project} ▾")).strong(), |ui| {
                        if let Some(p) = self.project_list_ui(ui, 240.0) {
                            open_project = Some(p);
                            ui.close();
                        }
                        if !self.projects.saved.is_empty() || !self.projects.recent.is_empty() {
                            ui.separator();
                        }
                        if ui.button("Open folder…").clicked() {
                            open_folder = true;
                            ui.close();
                        }
                        if let Some(root) = self.project.as_ref().map(|p| p.root.clone()) {
                            let label = if self.is_saved_project(&root) {
                                "★ Remove from saved projects"
                            } else {
                                "☆ Save this project"
                            };
                            if ui.button(label).clicked() {
                                chosen = Some("project.toggle_saved".into());
                                ui.close();
                            }
                        }
                        for id in ["project.refresh", "project.close"] {
                            if ui
                                .button(
                                    crate::commands::label(id)
                                        .split_once(": ")
                                        .map_or(id, |(_, l)| l),
                                )
                                .clicked()
                            {
                                chosen = Some(id.to_owned());
                                ui.close();
                            }
                        }
                    });

                    // Branch switcher.
                    if !self.git.not_repo && !self.git.branch.is_empty() {
                        ui.menu_button(
                            RichText::new(format!("🔀 {} ▾", self.git.branch)),
                            |ui| {
                                for (id, label) in [
                                    ("git.commit", "Commit…"),
                                    ("git.pull", "Pull"),
                                    ("git.push", "Push…"),
                                    ("git.log", "Log"),
                                ] {
                                    if ui.button(label).clicked() {
                                        chosen = Some(id.to_owned());
                                        ui.close();
                                    }
                                }
                                if !self.git.branches.is_empty() {
                                    ui.separator();
                                    ui.weak("Switch to");
                                    for b in &self.git.branches {
                                        if *b != self.git.branch && ui.button(b).clicked() {
                                            checkout = Some(b.clone());
                                            ui.close();
                                        }
                                    }
                                }
                            },
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let icon = |ui: &mut Ui, glyph: &str, tip: String| {
                            ui.add(
                                egui::Button::new(RichText::new(glyph).size(15.0))
                                    .frame(false)
                                    .min_size(vec2(26.0, 26.0)),
                            )
                            .on_hover_text(tip)
                            .clicked()
                        };
                        if icon(ui, "⚙", self.hint("Settings", "settings.open")) {
                            chosen = Some("settings.open".into());
                        }
                        if icon(ui, "🔍", self.hint("Search everywhere", "palette.open")) {
                            chosen = Some("palette.open".into());
                        }
                        ui.separator();
                        if self.debug.paused_label() {
                            if icon(ui, "⏹", "Stop debugging".into()) {
                                chosen = Some("debug.stop".into());
                            }
                            if icon(ui, "⏵", self.hint("Resume", "debug.resume")) {
                                chosen = Some("debug.resume".into());
                            }
                        }
                        if icon(ui, "🐞", self.hint("Debug current file", "debug.file")) {
                            chosen = Some("debug.file".into());
                        }
                        let configs = self.settings.run.configurations.clone();
                        let current = match &self.apps.pick {
                            Some(Pick::All) => Some("All apps".to_owned()),
                            Some(Pick::One(id)) => Some(self.app_name(id)),
                            None => self
                                .last_run_config
                                .and_then(|i| configs.get(i))
                                .map(|c| c.name.clone()),
                        };
                        let run_cmd = if current.is_some() {
                            "run.last_configuration"
                        } else {
                            "php.run"
                        };
                        if self.any_app_alive() && icon(ui, "⏹", "Stop all apps".into()) {
                            chosen = Some("apps.stop_all".into());
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("▶")
                                        .size(15.0)
                                        .color(Color32::from_rgb(0x5f, 0xb8, 0x65)),
                                )
                                .frame(false)
                                .min_size(vec2(26.0, 26.0)),
                            )
                            .on_hover_text(self.hint(
                                &format!("Run {}", current.as_deref().unwrap_or("current file")),
                                run_cmd,
                            ))
                            .clicked()
                        {
                            chosen = Some(run_cmd.into());
                        }
                        ui.menu_button(
                            format!("{} ▾", current.as_deref().unwrap_or("Current File")),
                            |ui| {
                                if !self.apps.found.runnables.is_empty() {
                                    let mut pick = None;
                                    if self.apps.found.runnables.len() > 1
                                        && ui.button("All apps").clicked()
                                    {
                                        pick = Some(Pick::All);
                                    }
                                    for r in &self.apps.found.runnables {
                                        let on = if self.app_alive(&r.id) { "● " } else { "" };
                                        if ui
                                            .button(format!("{on}{}  ·  {}", r.name, r.stack))
                                            .clicked()
                                        {
                                            pick = Some(Pick::One(r.id.clone()));
                                        }
                                    }
                                    if pick.is_some() {
                                        self.apps.pick = pick;
                                        ui.close();
                                    }
                                    ui.separator();
                                }
                                if ui.button("Current File").clicked() {
                                    self.last_run_config = None;
                                    self.apps.pick = None;
                                    ui.close();
                                }
                                for (i, c) in configs.iter().enumerate() {
                                    if ui.button(&c.name).clicked() {
                                        self.last_run_config = Some(i);
                                        self.apps.pick = None;
                                        ui.close();
                                    }
                                }
                                ui.separator();
                                if ui.button("Edit configurations…").clicked() {
                                    chosen = Some("settings.open".into());
                                    ui.close();
                                }
                            },
                        );
                    });
                });
            });
        if open_folder && let Some(dir) = super::FileDialog::new().pick_folder() {
            open_project = Some(dir);
        }
        if let Some(dir) = open_project {
            self.request_open_project(dir);
        }
        if let Some(b) = checkout {
            self.git_action(GitAction::Checkout(b));
        }
        if let Some(id) = chosen {
            self.run_command(ctx, &id);
        }
    }

    /// Icons for the side panels (top) and the bottom tool windows (bottom);
    /// clicking the open one hides it.
    pub(super) fn tool_stripe(&mut self, ctx: &Context) {
        let windows = self.tool_windows();
        let errors = self
            .lsp_diags
            .values()
            .flatten()
            .filter(|d| d.severity == Some(phorge_lsp::lsp_types::DiagnosticSeverity::ERROR))
            .count()
            + self
                .docs
                .iter()
                .map(|d| {
                    d.all_diags()
                        .filter(|x| matches!(x.severity, crate::editor::Severity::Error))
                        .count()
                })
                .sum::<usize>();
        let accent = self.theme.ui.accent;
        let accent = Color32::from_rgb(accent.r, accent.g, accent.b);
        egui::SidePanel::left("stripe")
            .exact_width(34.0)
            .resizable(false)
            .show(ctx, |ui| {
                let button =
                    |ui: &mut Ui, glyph: &str, on: bool, color: Option<Color32>, tip: String| {
                        let mut text = RichText::new(glyph).size(16.0);
                        if let Some(c) = color {
                            text = text.color(c);
                        } else if on {
                            text = text.color(accent);
                        }
                        ui.add(
                            egui::Button::new(text)
                                .selected(on)
                                .frame(on)
                                .min_size(vec2(26.0, 26.0)),
                        )
                        .on_hover_text(tip)
                        .clicked()
                    };
                ui.add_space(4.0);
                ui.vertical_centered(|ui| {
                    let on = self.settings.ui.show_project_panel;
                    if button(
                        ui,
                        "📁",
                        on,
                        None,
                        self.hint("Project", "view.project_panel"),
                    ) {
                        self.settings.ui.show_project_panel = !on;
                    }
                    let on = self.settings.ui.show_structure_panel;
                    if button(
                        ui,
                        "📑",
                        on,
                        None,
                        self.hint("Structure", "view.structure_panel"),
                    ) {
                        self.settings.ui.show_structure_panel = !on;
                    }
                    let on = self.settings.ui.show_ai_panel;
                    if button(ui, "💬", on, None, self.hint("AI Assistant", "view.ai")) {
                        self.settings.ui.show_ai_panel = !on;
                    }
                });
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.add_space(4.0);
                    for (tab, glyph, title, cmd) in windows.iter().rev() {
                        let on = self.settings.ui.show_bottom_panel && self.bottom_tab == *tab;
                        let color = match tab {
                            BottomTab::Problems if errors > 0 => {
                                Some(Color32::from_rgb(0xf7, 0x54, 0x64))
                            }
                            BottomTab::Debug if self.debug.paused_label() => {
                                Some(Color32::from_rgb(0xe0, 0xb2, 0x4f))
                            }
                            _ => None,
                        };
                        let tip = match tab {
                            BottomTab::Problems if errors > 0 => {
                                format!("Problems: {errors} error(s)")
                            }
                            _ => self.hint(title, cmd),
                        };
                        if button(ui, glyph, on, color, tip) {
                            if on {
                                self.settings.ui.show_bottom_panel = false;
                            } else {
                                self.settings.ui.show_bottom_panel = true;
                                self.bottom_tab = *tab;
                            }
                        }
                    }
                });
            });
    }

    /// One line above the open tool window: its name and a hide button.
    pub(super) fn tool_header(&mut self, ui: &mut Ui) {
        let title = self
            .tool_windows()
            .into_iter()
            .find(|(t, ..)| *t == self.bottom_tab)
            .map_or_else(
                || "Tool window".to_owned(),
                |(_, g, t, _)| format!("{g}  {t}"),
            );
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(egui::Button::new("—").frame(false))
                    .on_hover_text("Hide")
                    .clicked()
                {
                    self.settings.ui.show_bottom_panel = false;
                }
            });
        });
    }

    /// `project › src › app › page.tsx` for the active file.
    pub(super) fn breadcrumb(&self, ui: &mut Ui) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let Some(path) = &od.doc.path else {
            ui.label(RichText::new(od.doc.title()).small());
            return;
        };
        let rel = self.project.as_ref().and_then(|p| {
            path.strip_prefix(&p.root)
                .ok()
                .map(|r| (p.tree.root.name.clone(), r.to_path_buf()))
        });
        let parts: Vec<String> = match rel {
            Some((name, r)) => std::iter::once(name)
                .chain(r.iter().map(|c| c.to_string_lossy().into_owned()))
                .collect(),
            None => vec![path.display().to_string()],
        };
        ui.label(RichText::new(parts.join("  ›  ")).small());
    }
}
