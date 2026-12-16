//! Merge conflicts in the editor: tinted blocks and a resolution bar.

use std::collections::HashMap;

use egui::{Color32, RichText, Ui};
use phorge_core::DocumentId;

use super::PhorgeApp;
use crate::diff::{Conflict, Resolution, conflicts};

const OURS: Color32 = Color32::from_rgb(0x4c, 0x9a, 0x5c);
const THEIRS: Color32 = Color32::from_rgb(0x4c, 0x7c, 0xb0);
const BASE: Color32 = Color32::from_rgb(0x90, 0x90, 0x90);
const MARKER: Color32 = Color32::from_rgb(0xb0, 0x6a, 0x3c);

/// Conflicts of one document version, and the line tints they produce.
pub(super) struct ConflictCache {
    key: (DocumentId, i32, usize),
    pub(super) blocks: Vec<Conflict>,
    pub(super) tints: HashMap<usize, Color32>,
}

impl PhorgeApp {
    /// Recomputes the active document's conflicts when its text changed.
    pub(super) fn update_conflicts(&mut self) {
        let Some(od) = self.docs.get(self.active) else {
            self.conflicts = None;
            return;
        };
        let key = (od.doc.id, od.doc.version, od.doc.text.len());
        if self.conflicts.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let text = &od.doc.text;
        // Cheap pre-check: most files have no markers.
        let blocks = if text.contains("<<<<<<<") {
            conflicts(text)
        } else {
            Vec::new()
        };
        let line_of = |b: usize| text[..b].matches('\n').count();
        let mut tints = HashMap::new();
        for c in &blocks {
            let mut tint = |r: &std::ops::Range<usize>, color: Color32| {
                if r.is_empty() {
                    return;
                }
                for l in line_of(r.start)..=line_of(r.end - 1) {
                    tints.insert(l, color.gamma_multiply(0.22));
                }
            };
            tint(&c.whole, MARKER);
            tint(&c.ours, OURS);
            tint(&c.theirs, THEIRS);
            if let Some(b) = &c.base {
                tint(b, BASE);
            }
        }
        self.conflicts = Some(ConflictCache { key, blocks, tints });
    }

    /// The conflict at the caret, else the next one after it, else the first.
    fn conflict_index(&self) -> Option<usize> {
        let blocks = &self.conflicts.as_ref()?.blocks;
        let cur = self.docs.get(self.active)?.cursor_byte();
        blocks
            .iter()
            .position(|c| c.whole.start <= cur && cur < c.whole.end)
            .or_else(|| blocks.iter().position(|c| c.whole.start >= cur))
            .or((!blocks.is_empty()).then_some(0))
    }

    pub(super) fn resolve_conflict(&mut self, r: Resolution) {
        let Some(i) = self.conflict_index() else {
            return self.notify("No merge conflict in this file".into());
        };
        let Some(c) = self
            .conflicts
            .as_ref()
            .and_then(|cc| cc.blocks.get(i))
            .cloned()
        else {
            return;
        };
        if let Some(od) = self.active_doc() {
            let with = c.resolved(&od.doc.text, r);
            let caret = c.whole.start + with.len();
            od.replace_bytes(c.whole.clone(), &with, caret);
            od.request_focus = true;
        }
        self.update_conflicts();
        if self.conflicts.as_ref().is_some_and(|c| c.blocks.is_empty()) {
            self.notify("All conflicts resolved: save, then stage the file (Git panel ✔)".into());
        }
    }

    pub(super) fn goto_conflict(&mut self, forward: bool) {
        let Some(cc) = &self.conflicts else { return };
        let Some(cur) = self.docs.get(self.active).map(|d| d.cursor_byte()) else {
            return;
        };
        let target = if forward {
            cc.blocks
                .iter()
                .find(|c| c.whole.start > cur)
                .or(cc.blocks.first())
        } else {
            cc.blocks
                .iter()
                .rev()
                .find(|c| c.whole.start < cur && !(c.whole.start <= cur && cur < c.whole.end))
                .or(cc.blocks.last())
        };
        if let Some(at) = target.map(|c| c.whole.start)
            && let Some(od) = self.active_doc()
        {
            od.goto_byte(at);
        }
    }

    pub(super) fn conflict_bar(&mut self, ui: &mut Ui) {
        let Some(cc) = &self.conflicts else { return };
        if cc.blocks.is_empty() {
            return;
        }
        let n = cc.blocks.len();
        let current = self.conflict_index().and_then(|i| cc.blocks.get(i));
        let labels = current
            .map(|c| (c.ours_label.clone(), c.theirs_label.clone()))
            .unwrap_or_default();
        let mut act: Option<Result<Resolution, bool>> = None;
        egui::Frame::new()
            .fill(MARKER.gamma_multiply(0.25))
            .inner_margin(4.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "⚠ {n} merge conflict{}",
                            if n == 1 { "" } else { "s" }
                        ))
                        .strong(),
                    );
                    let ours = if labels.0.is_empty() {
                        "ours".to_owned()
                    } else {
                        labels.0.clone()
                    };
                    let theirs = if labels.1.is_empty() {
                        "theirs".to_owned()
                    } else {
                        labels.1.clone()
                    };
                    if ui
                        .button(RichText::new(format!("Accept {ours}")).color(OURS))
                        .clicked()
                    {
                        act = Some(Ok(Resolution::Ours));
                    }
                    if ui
                        .button(RichText::new(format!("Accept {theirs}")).color(THEIRS))
                        .clicked()
                    {
                        act = Some(Ok(Resolution::Theirs));
                    }
                    if ui.button("Accept both").clicked() {
                        act = Some(Ok(Resolution::Both));
                    }
                    ui.separator();
                    if ui.button("▲").on_hover_text("Previous conflict").clicked() {
                        act = Some(Err(false));
                    }
                    if ui.button("▼").on_hover_text("Next conflict").clicked() {
                        act = Some(Err(true));
                    }
                });
            });
        match act {
            Some(Ok(r)) => self.resolve_conflict(r),
            Some(Err(forward)) => self.goto_conflict(forward),
            None => {}
        }
    }
}
