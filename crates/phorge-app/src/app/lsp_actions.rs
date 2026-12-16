//! Formatting (Ctrl+Alt+L, optional on save), code actions / quick fixes
//! (Alt+Enter) and workspace symbol search (Ctrl+T, `#` in the palette).

use egui::{Context, Key, Modifiers, RichText};
use phorge_core::DocumentId;
use phorge_core::text::LineIndex;
use phorge_lsp::lsp_types::{CodeAction, CodeActionOrCommand, Position, Range, TextEdit};
use phorge_lsp::{SymbolHit, uri};

use super::refactor::lsp_edits_to_text;
use super::{PhorgeApp, strip_unc};
use crate::editor::popup_anchor;
use crate::palette::WsSymbol;

pub(super) struct PendingFormat {
    pub(super) request: i64,
    doc: DocumentId,
    version: i32,
    then_save: bool,
}

pub(super) struct CodeActionMenu {
    doc: DocumentId,
    actions: Vec<CodeActionOrCommand>,
    selected: usize,
}

impl PhorgeApp {
    // ----- formatting -------------------------------------------------------------

    /// Formats the active document. With `then_save`, saves once the
    /// server answers (format on save); without a server, saves directly.
    pub(super) fn format_active(&mut self, ctx: &Context, then_save: bool) {
        self.sync_lsp();
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let target = od
            .doc
            .path
            .as_ref()
            .filter(|_| od.doc.is_php())
            .and_then(|p| uri::from_path(p).ok());
        let (doc, version) = (od.doc.id, od.doc.version);
        let (tab, spaces) = (
            self.settings.editor.tab_size as u32,
            self.settings.editor.insert_spaces,
        );
        if let (Some(lsp), Some(u)) = (self.lsp.as_ref().filter(|l| l.ready), target)
            && let Ok(request) = lsp.client.formatting(&u, tab, spaces)
        {
            self.pending_format = Some(PendingFormat {
                request,
                doc,
                version,
                then_save,
            });
            return;
        }
        if then_save {
            self.save_doc(self.active, ctx);
        } else {
            self.notify("Formatting needs a running language server".into());
        }
    }

    pub(super) fn on_formatting(&mut self, ctx: &Context, request: i64, edits: Vec<TextEdit>) {
        let Some(p) = self.pending_format.take_if(|p| p.request == request) else {
            return;
        };
        let Some(i) = self.docs.iter().position(|d| d.doc.id == p.doc) else {
            return;
        };
        let od = &mut self.docs[i];
        // Edits are positions in the text the server saw; drop them if the
        // user kept typing meanwhile.
        if od.doc.version == p.version && !edits.is_empty() {
            match lsp_edits_to_text(&od.doc.text, &edits) {
                Ok(text) => od.set_text(text),
                Err(e) => self.notify(format!("Formatting failed: {e}")),
            }
        }
        if p.then_save {
            self.save_doc(i, ctx);
        }
    }

    // ----- code actions -----------------------------------------------------------

    pub(super) fn request_code_actions(&mut self) {
        self.sync_lsp();
        let Some(lsp) = self.lsp.as_ref().filter(|l| l.ready) else {
            return self.notify("Quick fixes need a running language server".into());
        };
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let Some(path) = od.doc.path.clone() else {
            return;
        };
        let Ok(u) = uri::from_path(&path) else { return };
        let text = &od.doc.text;
        let idx = LineIndex::new(text);
        let sel = od.selection_bytes();
        let (sl, sc) = idx.byte_to_lsp(text, sel.start);
        let (el, ec) = idx.byte_to_lsp(text, sel.end);
        let range = Range {
            start: Position::new(sl, sc),
            end: Position::new(el, ec),
        };
        // Diagnostics on the touched lines let the server offer fixes for them.
        let diagnostics = self
            .lsp_diags
            .get(&path)
            .map(|ds| {
                ds.iter()
                    .filter(|d| d.range.start.line <= el && d.range.end.line >= sl)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Ok(id) = lsp.client.code_actions(&u, range, diagnostics) {
            self.pending_code_actions = Some((id, od.doc.id));
        }
    }

    pub(super) fn on_code_actions(&mut self, request: i64, actions: Vec<CodeActionOrCommand>) {
        let Some((_, doc)) = self.pending_code_actions.take_if(|(id, _)| *id == request) else {
            return;
        };
        if actions.is_empty() {
            return self.notify("No quick fixes or actions here".into());
        }
        self.code_action_menu = Some(CodeActionMenu {
            doc,
            actions,
            selected: 0,
        });
    }

    /// Keyboard navigation of the menu; runs before the editor sees keys.
    pub(super) fn handle_code_action_keys(&mut self, ctx: &Context) {
        let Some(menu) = &mut self.code_action_menu else {
            return;
        };
        if self
            .docs
            .get(self.active)
            .is_none_or(|d| d.doc.id != menu.doc)
        {
            self.code_action_menu = None;
            return;
        }
        let (up, down, enter, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        let n = menu.actions.len();
        if up {
            menu.selected = (menu.selected + n - 1) % n;
        }
        if down {
            menu.selected = (menu.selected + 1) % n;
        }
        if esc {
            self.code_action_menu = None;
        } else if enter {
            self.run_selected_code_action();
        }
    }

    pub(super) fn show_code_action_menu(&mut self, ctx: &Context) {
        let Some(menu) = &mut self.code_action_menu else {
            return;
        };
        let Some(anchor) = self
            .docs
            .get(self.active)
            .and_then(|od| popup_anchor(od.cursor_rect))
        else {
            return;
        };
        let mut run = false;
        egui::Area::new("code_actions".into())
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(280.0);
                    for (i, a) in menu.actions.iter().enumerate() {
                        let (title, preferred) = match a {
                            CodeActionOrCommand::Command(c) => (c.title.as_str(), false),
                            CodeActionOrCommand::CodeAction(c) => {
                                (c.title.as_str(), c.is_preferred == Some(true))
                            }
                        };
                        let icon = if preferred { "★" } else { "💡" };
                        if ui
                            .selectable_label(
                                i == menu.selected,
                                RichText::new(format!("{icon} {title}")),
                            )
                            .clicked()
                        {
                            menu.selected = i;
                            run = true;
                        }
                    }
                });
            });
        if run {
            self.run_selected_code_action();
        }
    }

    fn run_selected_code_action(&mut self) {
        let Some(menu) = self.code_action_menu.take() else {
            return;
        };
        let Some(action) = menu.actions.into_iter().nth(menu.selected) else {
            return;
        };
        match action {
            CodeActionOrCommand::Command(cmd) => self.execute_lsp_command(&cmd),
            CodeActionOrCommand::CodeAction(action) => {
                if action.edit.is_none() && action.command.is_none() && action.data.is_some() {
                    // Lazy action: ask the server to fill in the edit first.
                    if let Some(lsp) = self.lsp.as_ref() {
                        self.pending_resolve = lsp.client.resolve_code_action(&action).ok();
                    }
                } else {
                    self.apply_code_action(action);
                }
            }
        }
    }

    pub(super) fn on_code_action_resolved(
        &mut self,
        request: i64,
        action: Option<Box<CodeAction>>,
    ) {
        if self.pending_resolve.take_if(|r| *r == request).is_none() {
            return;
        }
        match action {
            Some(a) => self.apply_code_action(*a),
            None => self.notify("The server could not resolve this action".into()),
        }
    }

    fn apply_code_action(&mut self, action: CodeAction) {
        if let Some(edit) = action.edit {
            let (places, files, failures) =
                self.apply_file_edits(phorge_lsp::workspace_edit_files(edit));
            if !failures.is_empty() {
                self.notify(format!(
                    "{}: failed for {}",
                    action.title,
                    failures.join(", ")
                ));
            } else if files > 1 {
                self.notify(format!(
                    "{}: {places} edit(s) in {files} files (unsaved)",
                    action.title
                ));
            }
        }
        if let Some(cmd) = action.command {
            self.execute_lsp_command(&cmd);
        }
    }

    fn execute_lsp_command(&mut self, cmd: &phorge_lsp::lsp_types::Command) {
        // The server answers with a `workspace/applyEdit` request if needed.
        if let Some(lsp) = &self.lsp {
            let _ = lsp.client.execute_command(cmd);
        }
    }

    // ----- workspace symbols ------------------------------------------------------

    /// Sends a workspace/symbol query when the palette's `#` query changed.
    pub(super) fn update_workspace_symbol_query(&mut self) {
        let Some(q) = self.palette.query().and_then(|q| q.strip_prefix('#')) else {
            return;
        };
        let q = q.trim().to_owned();
        if q == self.ws_query {
            return;
        }
        self.ws_query.clone_from(&q);
        self.ws_results.clear();
        if q.is_empty() {
            return;
        }
        if let Some(lsp) = self.lsp.as_ref().filter(|l| l.ready) {
            self.pending_ws = lsp.client.workspace_symbols(&q).ok();
        }
    }

    pub(super) fn on_workspace_symbols(&mut self, request: i64, symbols: Vec<SymbolHit>) {
        if self.pending_ws.take_if(|r| *r == request).is_none() {
            return;
        }
        self.ws_results = symbols
            .into_iter()
            .filter_map(|s| {
                let path = uri::to_path(&s.uri)?;
                let path = std::fs::canonicalize(&path).map(strip_unc).unwrap_or(path);
                Some(WsSymbol {
                    name: s.name,
                    kind: kind_label(s.kind),
                    container: s.container.unwrap_or_default(),
                    path,
                    line: s.position.map_or(0, |p| p.line as usize),
                })
            })
            .collect();
    }
}

fn kind_label(kind: phorge_lsp::lsp_types::SymbolKind) -> &'static str {
    use phorge_lsp::lsp_types::SymbolKind as K;
    match kind {
        K::CLASS => "class",
        K::INTERFACE => "interface",
        K::ENUM => "enum",
        K::METHOD => "method",
        K::FUNCTION => "function",
        K::PROPERTY | K::FIELD => "property",
        K::CONSTANT | K::ENUM_MEMBER => "constant",
        K::NAMESPACE | K::MODULE | K::PACKAGE => "namespace",
        _ => "symbol",
    }
}
