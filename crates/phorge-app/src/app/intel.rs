//! Go to implementation, parameter hints (signature help), inlay hints and
//! PHPStan / Psalm diagnostics.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Context, Key, Modifiers, RichText};
use phorge_core::DocumentId;
use phorge_core::text::LineIndex;
use phorge_lsp::lsp_types::{InlayHint, InlayHintLabel, ParameterLabel, SignatureHelp};

use super::PhorgeApp;
use crate::analysis::Finding;
use crate::editor::Diag;

#[derive(Default)]
pub(super) struct IntelState {
    /// Set while a definition request is really a go-to-implementation.
    pub(super) implementation: Option<String>,
    pending_signature: Option<(i64, DocumentId)>,
    /// The popup: document and help, plus what it was requested for.
    pub(super) signature: Option<(DocumentId, SignatureHelp)>,
    signature_at: Option<(DocumentId, i32, usize)>,
    /// Inlay hints per document: (version, sorted (byte, label)).
    pub(super) inlay: HashMap<DocumentId, (i32, Vec<(usize, String)>)>,
    pending_inlay: Option<(i64, DocumentId, i32)>,
    /// When each document's text last changed (for debouncing).
    changed_at: HashMap<DocumentId, (i32, f64)>,
}

impl PhorgeApp {
    pub(super) fn request_implementation(&mut self) {
        self.sync_lsp();
        let Some((u, line, col)) = self.lsp_position() else {
            return;
        };
        let symbol = self
            .docs
            .get(self.active)
            .and_then(|od| super::refactor::symbol_at(&od.doc.text, od.cursor_byte()))
            .map(|(_, s)| s)
            .unwrap_or_default();
        match active_lsp!(self) {
            Some(lsp) => {
                self.pending_definition = lsp.client.implementation(&u, line, col).ok();
                self.intel.implementation = Some(symbol);
            }
            None => self.notify("Go to implementation needs a running language server".into()),
        }
    }

    // ----- parameter hints --------------------------------------------------------

    pub(super) fn request_signature(&mut self) {
        self.sync_lsp();
        let Some((u, line, col)) = self.lsp_position() else {
            return;
        };
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let key = (od.doc.id, od.doc.version, od.cursor_byte());
        if let Some(lsp) = active_lsp!(self)
            && let Ok(id) = lsp.client.signature_help(&u, line, col)
        {
            self.intel.pending_signature = Some((id, key.0));
            self.intel.signature_at = Some(key);
        }
    }

    pub(super) fn on_signature(&mut self, request: i64, help: Option<SignatureHelp>) {
        let Some((_, doc)) = self
            .intel
            .pending_signature
            .take_if(|(id, _)| *id == request)
        else {
            return;
        };
        self.intel.signature = help.filter(|h| !h.signatures.is_empty()).map(|h| (doc, h));
    }

    /// Keeps the popup in step with the caret; Escape closes it.
    pub(super) fn update_signature(&mut self, ctx: &Context) {
        let Some((doc, _)) = &self.intel.signature else {
            return;
        };
        let Some(od) = self.docs.get(self.active).filter(|od| od.doc.id == *doc) else {
            self.intel.signature = None;
            return;
        };
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.intel.signature = None;
            return;
        }
        let key = (od.doc.id, od.doc.version, od.cursor_byte());
        if self.intel.signature_at != Some(key) && self.intel.pending_signature.is_none() {
            self.request_signature();
        }
    }

    pub(super) fn show_signature(&mut self, ctx: &Context) {
        let Some((_, help)) = &self.intel.signature else {
            return;
        };
        let Some(anchor) = self
            .docs
            .get(self.active)
            .and_then(|od| od.cursor_rect)
            .map(|r| r.left_top())
        else {
            return;
        };
        let active_sig = help.active_signature.unwrap_or(0) as usize;
        let Some(sig) = help.signatures.get(active_sig).or(help.signatures.first()) else {
            return;
        };
        let active = sig.active_parameter.or(help.active_parameter).unwrap_or(0) as usize;
        // Byte range of the active parameter inside the label.
        let range = sig
            .parameters
            .as_ref()
            .and_then(|ps| ps.get(active))
            .and_then(|p| match &p.label {
                ParameterLabel::Simple(s) => sig.label.find(s.as_str()).map(|i| i..i + s.len()),
                ParameterLabel::LabelOffsets([a, b]) => {
                    let utf16_to_byte = |n: u32| {
                        let mut units = 0;
                        sig.label
                            .char_indices()
                            .find(|(_, c)| {
                                let hit = units >= n;
                                units += c.len_utf16() as u32;
                                hit
                            })
                            .map_or(sig.label.len(), |(i, _)| i)
                    };
                    Some(utf16_to_byte(*a)..utf16_to_byte(*b))
                }
            });
        let label = sig.label.clone();
        egui::Area::new("signature".into())
            .order(egui::Order::Tooltip)
            .fixed_pos(anchor)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        match range {
                            Some(r)
                                if r.end <= label.len()
                                    && label.is_char_boundary(r.start)
                                    && label.is_char_boundary(r.end) =>
                            {
                                ui.label(RichText::new(&label[..r.start]).monospace());
                                ui.label(
                                    RichText::new(&label[r.clone()])
                                        .monospace()
                                        .strong()
                                        .underline(),
                                );
                                ui.label(RichText::new(&label[r.end..]).monospace());
                            }
                            _ => {
                                ui.label(RichText::new(&label).monospace());
                            }
                        }
                    });
                });
            });
    }

    // ----- inlay hints ------------------------------------------------------------

    /// Requests hints for the active document once its text has been
    /// unchanged for a moment.
    pub(super) fn update_inlay_hints(&mut self, now: f64) {
        if !self.settings.editor.inlay_hints || self.intel.pending_inlay.is_some() {
            return;
        }
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let (id, version) = (od.doc.id, od.doc.version);
        if self
            .intel
            .inlay
            .get(&id)
            .is_some_and(|(v, _)| *v == version)
        {
            return;
        }
        let changed = self.intel.changed_at.entry(id).or_insert((version, now));
        if changed.0 != version {
            *changed = (version, now);
        }
        if now - changed.1 < 0.4 {
            return;
        }
        let Some(path) = od.doc.path.as_ref().filter(|_| {
            od.syntax().is_some_and(|s| {
                s.lang() != phorge_syntax::Lang::Json && s.lang() != phorge_syntax::Lang::Css
            })
        }) else {
            return;
        };
        let Ok(u) = phorge_lsp::uri::from_path(path) else {
            return;
        };
        let lines = od.doc.text.matches('\n').count() as u32 + 1;
        self.sync_lsp();
        if let Some(lsp) = active_lsp!(self)
            && let Ok(req) = lsp.client.inlay_hints(&u, 0, lines)
        {
            self.intel.pending_inlay = Some((req, id, version));
        }
    }

    pub(super) fn on_inlay_hints(&mut self, request: i64, hints: Vec<InlayHint>) {
        let Some((_, id, version)) = self.intel.pending_inlay.take_if(|(r, ..)| *r == request)
        else {
            return;
        };
        let Some(od) = self.docs.iter().find(|d| d.doc.id == id) else {
            return;
        };
        if od.doc.version != version {
            return; // stale: a new request follows
        }
        let text = &od.doc.text;
        let idx = LineIndex::new(text);
        let mut out: Vec<(usize, String)> = hints
            .into_iter()
            .map(|h| {
                let byte = idx.lsp_to_byte(text, h.position.line, h.position.character);
                let mut label = match h.label {
                    InlayHintLabel::String(s) => s,
                    InlayHintLabel::LabelParts(parts) => {
                        parts.into_iter().map(|p| p.value).collect()
                    }
                };
                if h.padding_left == Some(true) {
                    label.insert(0, ' ');
                }
                if h.padding_right == Some(true) {
                    label.push(' ');
                }
                (byte, label)
            })
            .collect();
        out.sort_by_key(|(b, _)| *b);
        self.intel.inlay.insert(id, (version, out));
    }

    // ----- PHPStan / Psalm --------------------------------------------------------

    /// Runs the project's analyser on a file (`manual`: report when none).
    pub(super) fn run_analysis(&mut self, path: PathBuf, manual: bool) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        match crate::analysis::detect(&root, &self.settings.php.analyzer) {
            Some(tool) => {
                self.analysis_running = true;
                crate::analysis::run(
                    &self.tasks_tx,
                    root,
                    self.settings.php.executable.clone(),
                    tool,
                    path,
                    self.interp(),
                );
            }
            None if manual => {
                self.notify(
                    "No PHPStan or Psalm in vendor/bin (set [php] analyzer to use a global one)"
                        .into(),
                );
            }
            None => {}
        }
    }

    pub(super) fn on_analysis(
        &mut self,
        tool: &'static str,
        path: PathBuf,
        result: Result<Vec<Finding>, String>,
    ) {
        self.analysis_running = false;
        let findings = match result {
            Ok(f) => f,
            Err(e) => return self.notify(e),
        };
        let Some(od) = self
            .docs
            .iter_mut()
            .find(|d| d.doc.path.as_deref() == Some(path.as_path()))
        else {
            return;
        };
        let idx = LineIndex::new(&od.doc.text);
        od.analysis_diags = findings
            .iter()
            .map(|f| {
                let start = idx.line_start(f.line).unwrap_or(0);
                let line_end = idx
                    .line_start(f.line + 1)
                    .map_or(od.doc.text.len(), |e| e.saturating_sub(1));
                // Underline from the first non-blank character.
                let lead = od.doc.text[start..line_end].len()
                    - od.doc.text[start..line_end].trim_start().len();
                Diag {
                    start: start + lead,
                    end: line_end,
                    severity: f.severity,
                    message: f.message.clone(),
                    source: tool,
                }
            })
            .collect();
        od.diags_changed();
        if findings.is_empty() {
            self.notify(format!("{tool}: no problems"));
        }
    }
}
