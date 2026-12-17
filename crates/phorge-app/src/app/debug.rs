//! Xdebug integration: listening, breakpoints (with conditions), stepping,
//! call stack, variables (loaded on demand), watches and evaluation
//! (see `phorge-debug` for the protocol).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crossbeam_channel::Receiver;
use egui::{Context, RichText, ScrollArea, Ui};
use phorge_debug::{Breakpoints, DebugCommand, DebugEvent, Debugger, Frame, PathMap, Variable};

use super::PhorgeApp;
use crate::panels::BottomTab;

#[derive(Default)]
pub(super) struct DebugState {
    session: Option<(Debugger, Receiver<DebugEvent>)>,
    port: Option<u16>,
    status: String,
    connected: bool,
    paused: bool,
    frames: Vec<Frame>,
    frame: usize,
    variables: Vec<Variable>,
    /// Children loaded on demand, by full name.
    expanded: HashMap<String, Vec<Variable>>,
    /// Watch expressions and their last value.
    watches: Vec<(String, Option<Result<Variable, String>>)>,
    new_watch: String,
    /// The evaluate box and its last result.
    eval_input: String,
    eval_result: Option<(String, Result<Variable, String>)>,
    /// Where execution is paused: file and 1-based line.
    pub(super) exec: Option<(PathBuf, usize)>,
    pub(super) breakpoints: Breakpoints,
}

impl DebugState {
    pub(super) fn is_listening(&self) -> bool {
        self.session.is_some()
    }

    pub(super) fn paused_label(&self) -> bool {
        self.paused
    }

    pub(super) fn busy(&self) -> bool {
        self.connected && !self.paused
    }
}

/// What the panel asked for this frame.
enum PanelAction {
    Listen(bool),
    Send(DebugCommand),
    SelectFrame(usize),
    Goto(PathBuf, usize),
    RemoveBreakpoint(PathBuf, usize),
    BreakpointsChanged,
}

impl PhorgeApp {
    fn path_maps(&self) -> Vec<PathMap> {
        let root = self
            .project
            .as_ref()
            .map(|p| p.root.clone())
            .unwrap_or_default();
        self.settings
            .debug
            .path_mappings
            .iter()
            .map(|m| {
                let local = PathBuf::from(&m.local);
                PathMap {
                    remote: m.remote.clone(),
                    local: if local.is_absolute() {
                        local
                    } else {
                        root.join(local)
                    },
                }
            })
            .chain(
                // The interpreter's project root maps to the local one.
                Some(self.interp())
                    .filter(|i| !i.is_local() && !i.remote_root.is_empty())
                    .map(|i| PathMap {
                        remote: i.remote_root,
                        local: i.local_root,
                    }),
            )
            .collect()
    }

    pub(super) fn start_listening(&mut self) {
        if self.debug.session.is_some() {
            return;
        }
        let port = self.settings.debug.port;
        self.debug.session = Some(phorge_debug::listen(
            port,
            self.debug.breakpoints.clone(),
            self.path_maps(),
        ));
        self.debug.status = format!("Starting listener on port {port}…");
    }

    pub(super) fn stop_listening(&mut self) {
        let keep = std::mem::take(&mut self.debug);
        self.debug = DebugState {
            breakpoints: keep.breakpoints,
            watches: keep.watches,
            ..DebugState::default()
        };
        self.debug.status = "Not listening".into();
    }

    pub(super) fn debug_send(&mut self, cmd: DebugCommand) {
        if let Some((d, _)) = &self.debug.session {
            d.send(cmd);
        }
    }

    fn breakpoints_changed(&mut self) {
        self.debug.breakpoints.retain(|_, lines| !lines.is_empty());
        let bps = self.debug.breakpoints.clone();
        self.debug_send(DebugCommand::SetBreakpoints(bps));
    }

    pub(super) fn toggle_breakpoint(&mut self, path: &Path, line: usize) {
        let lines = self
            .debug
            .breakpoints
            .entry(path.to_path_buf())
            .or_default();
        if lines.remove(&line).is_none() {
            lines.insert(line, String::new());
        }
        self.breakpoints_changed();
    }

    fn cursor_line(&self) -> Option<(PathBuf, usize)> {
        let od = self.docs.get(self.active)?;
        let line = od.doc.text[..od.cursor_byte()].matches('\n').count() + 1;
        Some((od.doc.path.clone()?, line))
    }

    pub(super) fn toggle_breakpoint_at_cursor(&mut self) {
        if let Some((path, line)) = self.cursor_line() {
            self.toggle_breakpoint(&path, line);
        }
    }

    /// Ctrl+Shift+F8: makes sure there is a breakpoint at the cursor and
    /// opens the Debug panel where its condition can be edited.
    pub(super) fn edit_breakpoint_at_cursor(&mut self) {
        if let Some((path, line)) = self.cursor_line() {
            self.debug
                .breakpoints
                .entry(path)
                .or_default()
                .entry(line)
                .or_default();
            self.breakpoints_changed();
            self.settings.ui.show_bottom_panel = true;
            self.bottom_tab = BottomTab::Debug;
        }
    }

    /// Adds the selection (or the word at the caret) as a watch.
    pub(super) fn add_watch_from_editor(&mut self) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let sel = od.selection_bytes();
        let expr = if sel.is_empty() {
            super::refactor::symbol_at(&od.doc.text, od.cursor_byte())
                .map(|(_, w)| w)
                .unwrap_or_default()
        } else {
            od.doc.text[sel].to_owned()
        };
        if !expr.trim().is_empty() {
            self.add_watch(expr.trim().to_owned());
            self.settings.ui.show_bottom_panel = true;
            self.bottom_tab = BottomTab::Debug;
        }
    }

    fn add_watch(&mut self, expr: String) {
        if self.debug.watches.iter().any(|(e, _)| *e == expr) {
            return;
        }
        self.debug.watches.push((expr.clone(), None));
        if self.debug.paused {
            self.debug_send(DebugCommand::Eval(expr));
        }
    }

    /// Runs the active PHP file with Xdebug enabled, listening first.
    pub(super) fn debug_file(&mut self, ctx: &Context) {
        if self.active_php_path().is_none() {
            return;
        }
        self.start_listening();
        let port = self.settings.debug.port.to_string();
        let args = vec![
            "-dxdebug.mode=debug".to_owned(),
            "-dxdebug.start_with_request=yes".to_owned(),
            // From a container, the host is host.docker.internal.
            format!(
                "-dxdebug.client_host={}",
                if matches!(
                    self.interp().kind,
                    crate::interpreter::Kind::Compose(_) | crate::interpreter::Kind::Docker(_)
                ) {
                    "host.docker.internal"
                } else {
                    "127.0.0.1"
                }
            ),
            format!("-dxdebug.client_port={port}"),
        ];
        self.run_php_file(ctx, args);
    }

    pub(super) fn poll_debug(&mut self, ctx: &Context) {
        let Some((_, rx)) = &self.debug.session else {
            return;
        };
        let events: Vec<DebugEvent> = rx.try_iter().collect();
        for ev in events {
            match ev {
                DebugEvent::Listening(port) => {
                    self.debug.port = Some(port);
                    self.debug.status = format!("Waiting for Xdebug on port {port}");
                }
                DebugEvent::ListenFailed(e) => {
                    self.debug.session = None;
                    self.debug.status = format!("Cannot listen: {e}");
                    self.notify(self.debug.status.clone());
                }
                DebugEvent::SessionStarted { file } => {
                    self.debug.connected = true;
                    self.debug.status = format!(
                        "Connected: {}",
                        file.as_deref()
                            .map_or("?".into(), |f| f.display().to_string())
                    );
                    self.settings.ui.show_bottom_panel = true;
                    self.bottom_tab = BottomTab::Debug;
                }
                DebugEvent::Running => {
                    self.debug.paused = false;
                    self.debug.exec = None;
                    self.debug.status = "Running…".into();
                }
                DebugEvent::Paused { frames, variables } => {
                    self.debug.paused = true;
                    self.debug.frame = 0;
                    self.debug.variables = variables;
                    self.debug.expanded.clear();
                    self.debug.frames = frames;
                    self.debug.status = "Paused".into();
                    self.show_frame(0);
                    // Re-evaluate the watches in the new context.
                    let exprs: Vec<String> =
                        self.debug.watches.iter().map(|(e, _)| e.clone()).collect();
                    for e in exprs {
                        self.debug_send(DebugCommand::Eval(e));
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                DebugEvent::Variables { frame, variables } => {
                    if frame == self.debug.frame {
                        self.debug.variables = variables;
                        self.debug.expanded.clear();
                    }
                }
                DebugEvent::Evaluated { expr, result } => {
                    let mut used = false;
                    for (e, v) in &mut self.debug.watches {
                        if *e == expr {
                            *v = Some(result.clone());
                            used = true;
                        }
                    }
                    if !used
                        || self
                            .debug
                            .eval_result
                            .as_ref()
                            .is_some_and(|(e, _)| *e == expr)
                    {
                        self.debug.eval_result = Some((expr, result));
                    }
                }
                DebugEvent::Expanded { fullname, children } => {
                    self.debug.expanded.insert(fullname, children);
                }
                DebugEvent::SessionEnded => {
                    self.debug.connected = false;
                    self.debug.paused = false;
                    self.debug.exec = None;
                    self.debug.frames.clear();
                    self.debug.variables.clear();
                    self.debug.expanded.clear();
                    let port = self.debug.port.unwrap_or(self.settings.debug.port);
                    self.debug.status = format!("Session ended; waiting for Xdebug on port {port}");
                }
                DebugEvent::Log(m) => self.notify(format!("Xdebug: {m}")),
            }
        }
    }

    fn show_frame(&mut self, i: usize) {
        let Some(f) = self.debug.frames.get(i).cloned() else {
            return;
        };
        self.debug.frame = i;
        if let Some(file) = f.file {
            self.debug.exec = Some((file.clone(), f.line));
            self.goto(&file, f.line.saturating_sub(1));
        }
    }

    pub(super) fn debug_panel(&mut self, ui: &mut Ui) {
        let mut actions: Vec<PanelAction> = Vec::new();
        ui.horizontal(|ui| {
            let listening = self.debug.is_listening();
            if ui
                .selectable_label(listening, "📞 Listen")
                .on_hover_text("Accept Xdebug connections")
                .clicked()
            {
                actions.push(PanelAction::Listen(!listening));
            }
            ui.separator();
            let paused = self.debug.paused;
            for (label, tip, c) in [
                ("▶ Resume", "F9", DebugCommand::Run),
                ("↷ Over", "F8", DebugCommand::StepOver),
                ("↘ Into", "F7", DebugCommand::StepInto),
                ("↗ Out", "Shift+F8", DebugCommand::StepOut),
            ] {
                if ui
                    .add_enabled(paused, egui::Button::new(label))
                    .on_hover_text(tip)
                    .clicked()
                {
                    actions.push(PanelAction::Send(c));
                }
            }
            if ui
                .add_enabled(self.debug.connected, egui::Button::new("■ Stop"))
                .clicked()
            {
                actions.push(PanelAction::Send(DebugCommand::Stop));
            }
            ui.separator();
            ui.weak(&self.debug.status);
        });
        ui.separator();
        if !self.debug.connected && self.debug.breakpoints.is_empty() {
            ui.weak(
                "Debug File (Shift+F9) runs the current script with Xdebug. For web requests, start \
                 listening and use xdebug.start_with_request or the XDEBUG_TRIGGER cookie. \
                 Requires the Xdebug extension (`php -m` lists it). Ctrl+F8 or a gutter click toggles a breakpoint; \
                 for Docker or remote servers set [[debug.path_mappings]].",
            );
        }
        let state = &mut self.debug;
        ui.columns(2, |cols| {
            // Left: frames and breakpoints.
            let ui = &mut cols[0];
            ui.label(RichText::new("Frames").strong());
            ScrollArea::vertical()
                .id_salt("dbg-frames")
                .max_height(ui.available_height() * 0.5)
                .show(ui, |ui| {
                    for (i, f) in state.frames.iter().enumerate() {
                        let file = f
                            .file
                            .as_deref()
                            .and_then(Path::file_name)
                            .map_or("?".into(), |n| n.to_string_lossy());
                        if ui
                            .selectable_label(
                                i == state.frame,
                                format!("{}  {file}:{}", f.function, f.line),
                            )
                            .clicked()
                        {
                            actions.push(PanelAction::SelectFrame(i));
                        }
                    }
                    if state.frames.is_empty() {
                        ui.weak("Not paused.");
                    }
                });
            ui.separator();
            ui.label(RichText::new("Breakpoints").strong());
            ScrollArea::vertical()
                .id_salt("dbg-bps")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (path, lines) in &mut state.breakpoints {
                        let name = path
                            .file_name()
                            .map_or("?".into(), |n| n.to_string_lossy().into_owned());
                        for (line, cond) in lines.iter_mut() {
                            ui.horizontal(|ui| {
                                if ui.small_button("✖").on_hover_text("Remove").clicked() {
                                    actions
                                        .push(PanelAction::RemoveBreakpoint(path.clone(), *line));
                                }
                                if ui.link(format!("{name}:{line}")).clicked() {
                                    actions.push(PanelAction::Goto(path.clone(), *line));
                                }
                                let r = ui.add(
                                    egui::TextEdit::singleline(cond)
                                        .hint_text("condition, e.g. $i > 10")
                                        .desired_width(f32::INFINITY),
                                );
                                if r.lost_focus() || (r.changed() && cond.is_empty()) {
                                    actions.push(PanelAction::BreakpointsChanged);
                                }
                            });
                        }
                    }
                });

            // Right: evaluate, watches, variables.
            let ui = &mut cols[1];
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut state.eval_input)
                        .hint_text("Evaluate expression (Enter)")
                        .desired_width(ui.available_width() - 70.0),
                );
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (enter
                    || ui
                        .add_enabled(state.paused, egui::Button::new("Eval"))
                        .clicked())
                    && state.paused
                    && !state.eval_input.trim().is_empty()
                {
                    let e = state.eval_input.trim().to_owned();
                    state.eval_result = Some((e.clone(), Err("…".into())));
                    actions.push(PanelAction::Send(DebugCommand::Eval(e)));
                }
            });
            if let Some((expr, res)) = &state.eval_result {
                result_line(ui, expr, Some(res), &state.expanded, &mut actions, "eval");
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Watches").strong());
                let r = ui.add(
                    egui::TextEdit::singleline(&mut state.new_watch)
                        .hint_text("add watch")
                        .desired_width(160.0),
                );
                if r.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && !state.new_watch.trim().is_empty()
                {
                    let e = state.new_watch.trim().to_owned();
                    state.new_watch.clear();
                    if !state.watches.iter().any(|(w, _)| *w == e) {
                        state.watches.push((e.clone(), None));
                        if state.paused {
                            actions.push(PanelAction::Send(DebugCommand::Eval(e)));
                        }
                    }
                }
            });
            let mut remove = None;
            for (i, (expr, res)) in state.watches.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("✖").clicked() {
                        remove = Some(i);
                    }
                    ui.vertical(|ui| {
                        result_line(
                            ui,
                            expr,
                            res.as_ref(),
                            &state.expanded,
                            &mut actions,
                            "watch",
                        )
                    });
                });
            }
            if let Some(i) = remove {
                state.watches.remove(i);
            }
            ui.separator();
            ui.label(RichText::new("Variables").strong());
            ScrollArea::vertical()
                .id_salt("dbg-vars")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for v in &state.variables {
                        variable(ui, v, "v", &state.expanded, &mut actions);
                    }
                });
        });
        for a in actions {
            match a {
                PanelAction::Listen(true) => self.start_listening(),
                PanelAction::Listen(false) => self.stop_listening(),
                PanelAction::Send(DebugCommand::Expand(name)) => {
                    // Placeholder so the request goes out once.
                    if !self.debug.expanded.contains_key(&name) {
                        self.debug.expanded.insert(name.clone(), Vec::new());
                        self.debug_send(DebugCommand::Expand(name));
                    }
                }
                PanelAction::Send(c) => self.debug_send(c),
                PanelAction::SelectFrame(i) => {
                    self.show_frame(i);
                    self.debug_send(DebugCommand::SelectFrame(i));
                }
                PanelAction::Goto(p, l) => self.goto(&p, l.saturating_sub(1)),
                PanelAction::RemoveBreakpoint(p, l) => {
                    if let Some(lines) = self.debug.breakpoints.get_mut(&p) {
                        lines.remove(&l);
                    }
                    self.breakpoints_changed();
                }
                PanelAction::BreakpointsChanged => self.breakpoints_changed(),
            }
        }
    }
}

fn result_line(
    ui: &mut Ui,
    expr: &str,
    res: Option<&Result<Variable, String>>,
    expanded: &HashMap<String, Vec<Variable>>,
    actions: &mut Vec<PanelAction>,
    salt: &str,
) {
    match res {
        None => {
            ui.label(RichText::new(format!("{expr} = (not evaluated)")).monospace());
        }
        Some(Err(e)) => {
            ui.label(RichText::new(format!("{expr}: {e}")).monospace().weak());
        }
        Some(Ok(v)) => {
            let v = Variable {
                name: expr.to_owned(),
                fullname: if v.fullname.is_empty() {
                    expr.to_owned()
                } else {
                    v.fullname.clone()
                },
                ..v.clone()
            };
            variable(ui, &v, salt, expanded, actions);
        }
    }
}

fn variable(
    ui: &mut Ui,
    v: &Variable,
    salt: &str,
    expanded: &HashMap<String, Vec<Variable>>,
    actions: &mut Vec<PanelAction>,
) {
    let label = format!("{} = {}", v.name, v.value);
    if !v.has_children {
        ui.label(RichText::new(label).monospace())
            .on_hover_text(&v.kind);
        return;
    }
    let id = format!(
        "{salt}/{}",
        if v.fullname.is_empty() {
            &v.name
        } else {
            &v.fullname
        }
    );
    let children = if v.children.is_empty() {
        expanded.get(&v.fullname)
    } else {
        Some(&v.children)
    };
    let resp = egui::CollapsingHeader::new(RichText::new(label).monospace())
        .id_salt(&id)
        .show(ui, |ui| match children {
            Some(c) => {
                for child in c {
                    variable(ui, child, &id, expanded, actions);
                }
            }
            None => {
                ui.weak("loading…");
            }
        });
    // Deeper than Xdebug sent: ask for the children when opened.
    if resp.body_returned.is_some() && children.is_none() && !v.fullname.is_empty() {
        actions.push(PanelAction::Send(DebugCommand::Expand(v.fullname.clone())));
    }
}
