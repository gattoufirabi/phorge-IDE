//! WebAssembly plugins inside the IDE: commands and panels (see
//! `crate::wasm` for the ABI).

use std::collections::HashMap;
use std::path::PathBuf;

use egui::{RichText, Ui};
use phorge_config::{Plugin, PluginCommand};
use serde_json::{Value, json};

use super::PhorgeApp;
use crate::panels::BottomTab;
use crate::wasm::{PanelItem, WasmPlugin, panel_items};

#[derive(Default)]
pub(super) struct WasmState {
    /// Loaded modules by plugin folder (or why loading failed).
    modules: HashMap<String, Result<WasmPlugin, String>>,
    /// Rendered panels by (plugin, panel), with the file they were drawn for.
    panels: HashMap<(String, String), (Vec<PanelItem>, Option<PathBuf>)>,
}

impl WasmState {
    pub(super) fn clear(&mut self) {
        self.modules.clear();
        self.panels.clear();
    }
}

impl PhorgeApp {
    /// Every plugin panel: (plugin folder, panel id, title).
    pub(super) fn plugin_panels(&self) -> Vec<(String, String, String)> {
        self.plugins
            .iter()
            .filter(|p| p.manifest.wasm.is_some())
            .flat_map(|p| {
                p.manifest
                    .panels
                    .iter()
                    .map(move |d| (p.key.clone(), d.id.clone(), d.title.clone()))
            })
            .collect()
    }

    fn wasm_input(&self) -> Value {
        let Some(od) = self.docs.get(self.active) else {
            return json!({});
        };
        let text = &od.doc.text;
        let sel = od.selection_bytes();
        let cur = od.cursor_byte();
        json!({
            "file": od.doc.path.as_ref().map(|p| p.display().to_string()),
            "project": self.project.as_ref().map(|p| p.root.display().to_string()),
            "selection": &text[sel],
            "word": super::refactor::symbol_at(text, cur).map(|(_, w)| w).unwrap_or_default(),
            "line": text[..cur].matches('\n').count() + 1,
            "column": cur - text[..cur].rfind('\n').map_or(0, |i| i + 1) + 1,
        })
    }

    /// Sends an event to a plugin's module, loading it on first use.
    fn wasm_call(&mut self, plugin: &Plugin, event: &str) -> Result<Value, String> {
        let input = self.wasm_input();
        let module = self
            .wasm
            .modules
            .entry(plugin.key.clone())
            .or_insert_with(|| {
                let file = plugin.manifest.wasm.clone().unwrap_or_default();
                WasmPlugin::load(&plugin.dir.join(file))
            });
        let m = module.as_mut().map_err(|e| e.clone())?;
        let result = m.call(event, &input);
        for line in m.take_logs() {
            self.run_output
                .push(format!("[{}] {line}", plugin.manifest.name));
        }
        result
    }

    pub(super) fn run_wasm_command(&mut self, plugin: &Plugin, cmd: &PluginCommand) {
        match self.wasm_call(plugin, &format!("command:{}", cmd.id)) {
            Ok(v) => self.apply_wasm_answer(&v),
            Err(e) => self.notify(format!("{}: {e}", plugin.manifest.name)),
        }
        // State may have changed: redraw the plugin's panels.
        self.wasm.panels.retain(|(k, _), _| *k != plugin.key);
    }

    fn apply_wasm_answer(&mut self, v: &Value) {
        if let Some(text) = v["replace_selection"].as_str().or(v["insert"].as_str()) {
            let replace = v["replace_selection"].is_string();
            if let Some(od) = self.active_doc() {
                let range = if replace {
                    od.selection_bytes()
                } else {
                    od.cursor_byte()..od.cursor_byte()
                };
                let caret = range.start + text.len();
                od.replace_bytes(range, text, caret);
                od.request_focus = true;
            }
        }
        if let Some(out) = v["output"].as_str() {
            self.run_output.extend(out.lines().map(str::to_owned));
            self.settings.ui.show_bottom_panel = true;
            self.bottom_tab = BottomTab::Run;
        }
        if let Some(file) = v["open"]["file"].as_str() {
            let line = v["open"]["line"].as_u64().unwrap_or(1) as usize;
            self.goto(&PathBuf::from(file), line.saturating_sub(1));
        }
        if let Some(n) = v["notify"].as_str() {
            self.notify(n.to_owned());
        }
    }

    pub(super) fn plugin_panel_tab(&mut self, ui: &mut Ui, index: usize) {
        let Some((key, id, _)) = self.plugin_panels().into_iter().nth(index) else {
            ui.weak("This plugin panel is no longer available.");
            return;
        };
        let Some(plugin) = self.plugins.iter().find(|p| p.key == key).cloned() else {
            return;
        };
        let file = self.docs.get(self.active).and_then(|d| d.doc.path.clone());
        let cache_key = (key.clone(), id.clone());
        let stale = self
            .wasm
            .panels
            .get(&cache_key)
            .is_none_or(|(_, f)| *f != file);
        if stale {
            let items = match self.wasm_call(&plugin, &format!("render:{id}")) {
                Ok(v) => panel_items(&v),
                Err(e) => vec![PanelItem::Text(format!("⚠ {e}"))],
            };
            self.wasm.panels.insert(cache_key.clone(), (items, file));
        }
        let items = self
            .wasm
            .panels
            .get(&cache_key)
            .map(|(i, _)| i.clone())
            .unwrap_or_default();
        let mut click: Option<String> = None;
        let mut open: Option<(String, usize)> = None;
        egui::ScrollArea::vertical()
            .id_salt(("wasm-panel", &cache_key))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in &items {
                    match item {
                        PanelItem::Heading(t) => {
                            ui.label(RichText::new(t).strong().heading());
                        }
                        PanelItem::Text(t) => {
                            ui.label(t);
                        }
                        PanelItem::Code(t) => {
                            ui.label(RichText::new(t).monospace());
                        }
                        PanelItem::Separator => {
                            ui.separator();
                        }
                        PanelItem::Button { label, action } => {
                            if ui.button(label).clicked() {
                                click = Some(action.clone());
                            }
                        }
                        PanelItem::Link { label, file, line } => {
                            if ui.link(label).clicked() {
                                open = Some((file.clone(), *line));
                            }
                        }
                    }
                }
            });
        if let Some(action) = click {
            match self.wasm_call(&plugin, &format!("click:{id}:{action}")) {
                Ok(v) => self.apply_wasm_answer(&v),
                Err(e) => self.notify(format!("{}: {e}", plugin.manifest.name)),
            }
            self.wasm.panels.remove(&cache_key);
        }
        if let Some((f, l)) = open {
            self.goto(&PathBuf::from(f), l.saturating_sub(1));
        }
    }
}
