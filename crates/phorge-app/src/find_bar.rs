//! The in-file find / replace bar shown above the editor (Ctrl+F / Ctrl+H).

use egui::{Key, RichText, TextEdit, Ui};
use phorge_core::SearchOptions;

/// Query and options; matches are recomputed when this changes.
pub type FindKey = (String, bool, bool, bool);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindAction {
    Next,
    Prev,
    ReplaceOne,
    ReplaceAll,
    Close,
}

#[derive(Default)]
pub struct FindBar {
    pub open: bool,
    pub replace_mode: bool,
    pub query: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub error: Option<String>,
    focus_query: bool,
}

impl FindBar {
    /// Opens the bar, seeding the query with the selection when it is a
    /// single line, and focuses the query field.
    pub fn open(&mut self, replace_mode: bool, selection: Option<&str>) {
        self.open = true;
        self.replace_mode = replace_mode;
        if let Some(sel) = selection.filter(|s| !s.is_empty() && !s.contains('\n')) {
            self.query = if self.regex {
                regex_escape(sel)
            } else {
                sel.to_owned()
            };
        }
        self.focus_query = true;
    }

    pub fn options(&self) -> SearchOptions {
        SearchOptions {
            regex: self.regex,
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            ..Default::default()
        }
    }

    /// Cache key: changes whenever the matches must be recomputed.
    pub fn key(&self) -> FindKey {
        (
            self.query.clone(),
            self.regex,
            self.case_sensitive,
            self.whole_word,
        )
    }

    /// `current` is the 0-based index of the selected match, `total` the count.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        current: Option<usize>,
        total: usize,
    ) -> Option<FindAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            let toggle = if self.replace_mode { "⏷" } else { "⏵" };
            if ui
                .small_button(toggle)
                .on_hover_text("Toggle replace")
                .clicked()
            {
                self.replace_mode = !self.replace_mode;
            }
            let q = ui.add(
                TextEdit::singleline(&mut self.query)
                    .hint_text("Find")
                    .desired_width(260.0),
            );
            if std::mem::take(&mut self.focus_query) {
                q.request_focus();
                select_all(ui, q.id, &self.query);
            }
            if q.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let back = ui.input(|i| i.modifiers.shift);
                action = Some(if back {
                    FindAction::Prev
                } else {
                    FindAction::Next
                });
                q.request_focus();
            }
            if q.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                action = Some(FindAction::Close);
            }
            ui.toggle_value(&mut self.case_sensitive, "Aa")
                .on_hover_text("Match case");
            ui.toggle_value(&mut self.whole_word, "W")
                .on_hover_text("Whole words");
            ui.toggle_value(&mut self.regex, ".*")
                .on_hover_text("Regular expression");

            let info = match (&self.error, total, current) {
                (Some(_), _, _) => {
                    RichText::new("invalid regex").color(ui.visuals().error_fg_color)
                }
                (None, 0, _) if !self.query.is_empty() => {
                    RichText::new("0 results").color(ui.visuals().warn_fg_color)
                }
                (None, 0, _) => RichText::new(""),
                (None, n, Some(i)) => RichText::new(format!("{} of {n}", i + 1)),
                (None, n, None) => RichText::new(format!("{n} results")),
            };
            ui.label(info.small());
            if ui
                .small_button("↑")
                .on_hover_text("Previous (Shift+Enter)")
                .clicked()
            {
                action = Some(FindAction::Prev);
            }
            if ui.small_button("↓").on_hover_text("Next (Enter)").clicked() {
                action = Some(FindAction::Next);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").on_hover_text("Close (Esc)").clicked() {
                    action = Some(FindAction::Close);
                }
            });
        });
        if self.replace_mode {
            ui.horizontal(|ui| {
                ui.add_space(ui.spacing().interact_size.x * 0.75);
                let r = ui.add(
                    TextEdit::singleline(&mut self.replacement)
                        .hint_text(if self.regex {
                            "Replace ($1 = group 1)"
                        } else {
                            "Replace"
                        })
                        .desired_width(260.0),
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    action = Some(FindAction::ReplaceOne);
                    r.request_focus();
                }
                let enabled = total > 0 && self.error.is_none();
                if ui
                    .add_enabled(enabled, egui::Button::new("Replace"))
                    .clicked()
                {
                    action = Some(FindAction::ReplaceOne);
                }
                if ui
                    .add_enabled(enabled, egui::Button::new("Replace all"))
                    .clicked()
                {
                    action = Some(FindAction::ReplaceAll);
                }
            });
        }
        action
    }
}

fn select_all(ui: &Ui, id: egui::Id, text: &str) {
    if let Some(mut st) = TextEdit::load_state(ui.ctx(), id) {
        let range = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(text.chars().count()),
        );
        st.cursor.set_char_range(Some(range));
        st.store(ui.ctx(), id);
    }
}

fn regex_escape(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let special = "\\.+*?()|[]{}^$#&-~".contains(c);
            special
                .then_some('\\')
                .into_iter()
                .chain(std::iter::once(c))
        })
        .collect()
}
