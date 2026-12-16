//! Xdebug integration: listening, breakpoints, stepping, call stack and
//! variables (see `phorge-debug` for the protocol).

use std::path::{Path, PathBuf};

use crossbeam_channel::Receiver;
use egui::{Context, RichText, ScrollArea, Ui};
use phorge_debug::{Breakpoints, DebugCommand, DebugEvent, Debugger, Frame, Variable};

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

impl PhorgeApp {
    pub(super) fn start_listening(&mut self) {
        if self.debug.session.is_some() {
            return;
        }
        let port = self.settings.debug.port;
        self.debug.session = Some(phorge_debug::listen(port, self.debug.breakpoints.clone()));
        self.debug.status = format!("Starting listener on port {port}…");
    }

    pub(super) fn stop_listening(&mut self) {
        self.debug = DebugState {
            breakpoints: std::mem::take(&mut self.debug.breakpoints),
            ..DebugState::default()
        };
        self.debug.status = "Not listening".into();
    }

    pub(super) fn debug_send(&mut self, cmd: DebugCommand) {
        if let Some((d, _)) = &self.debug.session {
            d.send(cmd);
        }
    }

    pub(super) fn toggle_breakpoint(&mut self, path: &Path, line: usize) {
        let lines = self
            .debug
            .breakpoints
            .entry(path.to_path_buf())
            .or_default();
        if !lines.remove(&line) {
            lines.insert(line);
        }
        if lines.is_empty() {
            self.debug.breakpoints.remove(path);
        }
        let bps = self.debug.breakpoints.clone();
        self.debug_send(DebugCommand::SetBreakpoints(bps));
    }

    pub(super) fn toggle_breakpoint_at_cursor(&mut self) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let Some(path) = od.doc.path.clone() else {
            return;
        };
        let line = od.doc.text[..od.cursor_byte()].matches('\n').count() + 1;
        self.toggle_breakpoint(&path, line);
    }

    /// Runs the active PHP file with Xdebug enabled, listening first.
    pub(super) fn debug_file(&mut self, ctx: &Context) {
        self.start_listening();
        let port = self.settings.debug.port.to_string();
        let args = vec![
            "-dxdebug.mode=debug".to_owned(),
            "-dxdebug.start_with_request=yes".to_owned(),
            "-dxdebug.client_host=127.0.0.1".to_owned(),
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
                    self.debug.frames = frames;
                    self.debug.status = "Paused".into();
                    self.show_frame(0);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                DebugEvent::Variables { frame, variables } => {
                    if frame == self.debug.frame {
                        self.debug.variables = variables;
                    }
                }
                DebugEvent::SessionEnded => {
                    self.debug.connected = false;
                    self.debug.paused = false;
                    self.debug.exec = None;
                    self.debug.frames.clear();
                    self.debug.variables.clear();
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
        let mut cmd = None;
        let mut listen = None;
        ui.horizontal(|ui| {
            let listening = self.debug.is_listening();
            if ui
                .selectable_label(listening, "📞 Listen")
                .on_hover_text("Accept Xdebug connections")
                .clicked()
            {
                listen = Some(!listening);
            }
            ui.separator();
            let paused = self.debug.paused;
            for (label, tip, c) in [
                ("▶ Resume", "F9", DebugCommand::Run),
                ("⤼ Over", "F8", DebugCommand::StepOver),
                ("↘ Into", "F7", DebugCommand::StepInto),
                ("↗ Out", "Shift+F8", DebugCommand::StepOut),
            ] {
                if ui
                    .add_enabled(paused, egui::Button::new(label))
                    .on_hover_text(tip)
                    .clicked()
                {
                    cmd = Some(c);
                }
            }
            if ui
                .add_enabled(self.debug.connected, egui::Button::new("■ Stop"))
                .clicked()
            {
                cmd = Some(DebugCommand::Stop);
            }
            ui.separator();
            ui.weak(&self.debug.status);
        });
        ui.separator();
        if !self.debug.connected {
            ui.weak(
                "Debug File (Shift+F9) runs the current script with Xdebug. For web requests, start \
                 listening and use xdebug.start_with_request or the XDEBUG_TRIGGER cookie. \
                 Requires the Xdebug extension (`php -m` lists it). Ctrl+F8 or a gutter click toggles a breakpoint.",
            );
        }
        let mut select = None;
        ui.columns(2, |cols| {
            cols[0].label(RichText::new("Frames").strong());
            ScrollArea::vertical()
                .id_salt("dbg-frames")
                .auto_shrink([false, false])
                .show(&mut cols[0], |ui| {
                    for (i, f) in self.debug.frames.iter().enumerate() {
                        let file = f
                            .file
                            .as_deref()
                            .and_then(Path::file_name)
                            .map_or("?".into(), |n| n.to_string_lossy());
                        let text = format!("{}  {file}:{}", f.function, f.line);
                        if ui.selectable_label(i == self.debug.frame, text).clicked() {
                            select = Some(i);
                        }
                    }
                });
            cols[1].label(RichText::new("Variables").strong());
            ScrollArea::vertical()
                .id_salt("dbg-vars")
                .auto_shrink([false, false])
                .show(&mut cols[1], |ui| {
                    for v in &self.debug.variables {
                        variable(ui, v, "v");
                    }
                });
        });
        if let Some(i) = select {
            self.show_frame(i);
            self.debug_send(DebugCommand::SelectFrame(i));
        }
        match listen {
            Some(true) => self.start_listening(),
            Some(false) => self.stop_listening(),
            None => {}
        }
        if let Some(c) = cmd {
            self.debug_send(c);
        }
    }
}

fn variable(ui: &mut Ui, v: &Variable, salt: &str) {
    let label = format!("{} = {}", v.name, v.value);
    if v.children.is_empty() {
        ui.label(RichText::new(label).monospace())
            .on_hover_text(&v.kind);
    } else {
        let id = format!("{salt}/{}", v.name);
        egui::CollapsingHeader::new(RichText::new(label).monospace())
            .id_salt(&id)
            .show(ui, |ui| {
                for c in &v.children {
                    variable(ui, c, &id);
                }
            });
    }
}
