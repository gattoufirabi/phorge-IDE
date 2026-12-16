//! The Laravel / Symfony tool window and string navigation.

use egui::{Color32, RichText, ScrollArea, Ui};

use super::PhorgeApp;
use crate::framework::{ConsoleCommand, Framework, FrameworkResult, RouteList, Target};
use crate::panels::BottomTab;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum View {
    #[default]
    Routes,
    Commands,
}

#[derive(Default)]
pub(super) struct FrameworkState {
    pub(super) kind: Option<Framework>,
    view: View,
    filter: String,
    routes: Option<RouteList>,
    commands: Option<Result<Vec<ConsoleCommand>, String>>,
    loading: bool,
    args: String,
}

impl PhorgeApp {
    pub(super) fn detect_framework(&mut self) {
        let kind = self
            .project
            .as_ref()
            .and_then(|p| crate::framework::detect(&p.root));
        self.framework = FrameworkState {
            kind,
            ..FrameworkState::default()
        };
    }

    pub(super) fn on_framework(&mut self, r: FrameworkResult) {
        self.framework.loading = false;
        match r {
            FrameworkResult::Routes(r) => self.framework.routes = Some(r),
            FrameworkResult::Commands(c) => self.framework.commands = Some(c),
        }
    }

    pub(super) fn open_target(&mut self, t: Target) {
        self.push_nav();
        self.open_file(&t.path);
        let Some(needle) = t.needle else { return };
        if let Some(od) = self.active_doc()
            && let Some(i) = od.doc.text.find(&needle)
        {
            od.goto_byte(i);
        }
    }

    /// Ctrl+click / Go to Declaration: framework strings first, then the
    /// language server.
    pub(super) fn goto_declaration(&mut self) {
        let root = self.project.as_ref().map(|p| p.root.clone());
        let target = root.zip(self.docs.get(self.active)).and_then(|(root, od)| {
            crate::framework::string_target(
                self.framework.kind,
                &root,
                &od.doc.text,
                od.cursor_byte(),
            )
        });
        match target {
            Some(t) => self.open_target(t),
            None => self.request_definition(),
        }
    }

    fn console(&mut self, args: Vec<String>) {
        let (Some(root), Some(fw)) = (
            self.project.as_ref().map(|p| p.root.clone()),
            self.framework.kind,
        ) else {
            return;
        };
        let script = root.join(fw.console()).display().to_string();
        let mut base = vec![script];
        base.extend(args);
        self.run_output.clear();
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Run;
        let php = self.settings.php.executable.clone();
        crate::testing::run_composer(
            &self.tasks_tx,
            root,
            php.clone(),
            base,
            &[],
            self.interp(),
            php,
        );
    }

    pub(super) fn framework_tab(&mut self, ui: &mut Ui) {
        let Some(fw) = self.framework.kind else {
            ui.weak(
                "No Laravel or Symfony project detected (artisan, bin/console or composer.json).",
            );
            return;
        };
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        let php = self.settings.php.executable.clone();
        let interp = self.interp();
        let st = &mut self.framework;
        let mut reload = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(fw.name()).strong());
            ui.selectable_value(&mut st.view, View::Routes, "Routes");
            ui.selectable_value(
                &mut st.view,
                View::Commands,
                format!("{} commands", fw.console()),
            );
            ui.add(
                egui::TextEdit::singleline(&mut st.filter)
                    .hint_text("filter")
                    .desired_width(200.0),
            );
            reload = ui.button("⟳").on_hover_text("Reload").clicked();
            if st.loading {
                ui.spinner();
            }
        });
        ui.separator();
        let needs = match st.view {
            View::Routes => st.routes.is_none(),
            View::Commands => st.commands.is_none(),
        };
        if (reload || needs) && !st.loading {
            st.loading = true;
            match st.view {
                View::Routes => crate::framework::load_routes(
                    &self.tasks_tx,
                    root.clone(),
                    php,
                    fw,
                    interp.clone(),
                ),
                View::Commands => crate::framework::load_commands(
                    &self.tasks_tx,
                    root.clone(),
                    php,
                    fw,
                    interp.clone(),
                ),
            }
        }
        let filter = st.filter.to_lowercase();
        let mut open: Option<Target> = None;
        let mut run: Option<Vec<String>> = None;
        match st.view {
            View::Routes => match &st.routes {
                None => {
                    ui.weak("Loading routes…");
                }
                Some(Err(e)) => {
                    ui.colored_label(ui.visuals().warn_fg_color, e);
                }
                Some(Ok((routes, note))) => {
                    if let Some(n) = note {
                        ui.weak(n);
                    }
                    ScrollArea::both()
                        .id_salt("fw-routes")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            egui::Grid::new("routes")
                                .striped(true)
                                .num_columns(4)
                                .show(ui, |ui| {
                                    for h in ["Method", "URI", "Name", "Action"] {
                                        ui.label(RichText::new(h).strong());
                                    }
                                    ui.end_row();
                                    for r in routes.iter().filter(|r| {
                                        filter.is_empty()
                                            || [&r.uri, &r.name, &r.action, &r.method]
                                                .iter()
                                                .any(|f| f.to_lowercase().contains(&filter))
                                    }) {
                                        let color = match r.method.split('|').next().unwrap_or("") {
                                            "GET" => Color32::from_rgb(0x6a, 0xb0, 0x4c),
                                            "POST" => Color32::from_rgb(0xd0, 0xa0, 0x4c),
                                            "DELETE" => Color32::from_rgb(0xd0, 0x5c, 0x5c),
                                            _ => Color32::from_rgb(0x5c, 0x9c, 0xd0),
                                        };
                                        ui.label(RichText::new(&r.method).monospace().color(color));
                                        ui.label(RichText::new(&r.uri).monospace());
                                        ui.label(&r.name);
                                        let target =
                                            crate::framework::controller_target(&root, &r.action);
                                        if target.is_some() {
                                            if ui.link(&r.action).clicked() {
                                                open = target;
                                            }
                                        } else {
                                            ui.weak(&r.action);
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                }
            },
            View::Commands => {
                ui.horizontal(|ui| {
                    ui.label("Arguments");
                    ui.add(
                        egui::TextEdit::singleline(&mut st.args)
                            .hint_text("e.g. --seed")
                            .desired_width(240.0),
                    );
                });
                match &st.commands {
                    None => {
                        ui.weak("Loading commands…");
                    }
                    Some(Err(e)) => {
                        ui.colored_label(ui.visuals().warn_fg_color, e);
                    }
                    Some(Ok(cmds)) => {
                        ScrollArea::vertical()
                            .id_salt("fw-cmds")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for c in cmds.iter().filter(|c| {
                                    filter.is_empty()
                                        || c.name.to_lowercase().contains(&filter)
                                        || c.description.to_lowercase().contains(&filter)
                                }) {
                                    ui.horizontal(|ui| {
                                        if ui.small_button("▶").on_hover_text("Run").clicked() {
                                            let mut args = vec![c.name.clone()];
                                            args.extend(
                                                st.args.split_whitespace().map(str::to_owned),
                                            );
                                            run = Some(args);
                                        }
                                        ui.label(RichText::new(&c.name).monospace());
                                        ui.weak(&c.description);
                                    });
                                }
                            });
                    }
                }
            }
        }
        if let Some(t) = open {
            self.open_target(t);
        }
        if let Some(args) = run {
            self.console(args);
        }
    }
}
