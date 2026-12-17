//! The Database tool window: connections, schema browser, SQL console and
//! results grid.

use egui::{Context, Key, Modifiers, RichText, ScrollArea, Ui};
use phorge_config::DbConnection;

use super::PhorgeApp;
use crate::database::{self, DbResult, QueryResult, Table};
use crate::panels::BottomTab;

#[derive(Default)]
pub(super) struct DbState {
    selected: usize,
    /// Schema of the connection named in `schema_for`.
    schema: Option<Result<Vec<Table>, String>>,
    schema_for: String,
    loading: bool,
    running: bool,
    console: String,
    focus_console: bool,
    console_focused: bool,
    result: Option<(String, Result<QueryResult, String>)>,
    history: Vec<String>,
    filter: String,
}

impl PhorgeApp {
    /// The project's `.env` connection, then the configured ones.
    fn db_connections(&self) -> Vec<DbConnection> {
        let mut all: Vec<DbConnection> = self
            .project
            .as_ref()
            .and_then(|p| database::from_env_file(&p.root))
            .into_iter()
            .collect();
        all.extend(self.settings.database.connections.iter().cloned());
        all
    }

    fn db_current(&self) -> Option<database::Resolved> {
        let all = self.db_connections();
        let c = all.get(self.db.selected.min(all.len().saturating_sub(1)))?;
        Some(database::resolve(
            c,
            self.project.as_ref().map(|p| p.root.as_path()),
        ))
    }

    fn db_quote(&self, name: &str) -> String {
        let mysql = self
            .db_current()
            .is_some_and(|c| c.dsn.starts_with("mysql"));
        if mysql {
            format!("`{name}`")
        } else {
            format!("\"{name}\"")
        }
    }

    pub(super) fn db_run(&mut self, sql: String) {
        let sql = sql.trim().to_owned();
        if sql.is_empty() {
            return;
        }
        let Some(conn) = self.db_current() else {
            return self.notify("No database connection: add one in Settings > Database".into());
        };
        self.db.running = true;
        self.db.history.retain(|h| *h != sql);
        self.db.history.insert(0, sql.clone());
        self.db.history.truncate(50);
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Database;
        database::run_query(
            &self.tasks_tx,
            self.settings.php.executable.clone(),
            conn,
            sql,
            self.settings.database.row_limit.max(1),
        );
    }

    /// Ctrl+Enter: the selection or statement at the caret of an `.sql`
    /// file, else focus the console.
    pub(super) fn db_execute(&mut self) {
        let from_editor = self.docs.get(self.active).filter(|od| {
            od.doc
                .path
                .as_ref()
                .and_then(|p| p.extension())
                .is_some_and(|e| e.eq_ignore_ascii_case("sql"))
        });
        if let Some(od) = from_editor {
            let sel = od.selection_bytes();
            let sql = if sel.is_empty() {
                database::statement_at(&od.doc.text, od.cursor_byte()).map(str::to_owned)
            } else {
                Some(od.doc.text[sel].to_owned())
            };
            if let Some(sql) = sql {
                return self.db_run(sql);
            }
        }
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Database;
        self.db.focus_console = true;
    }

    pub(super) fn on_db(&mut self, r: DbResult) {
        match r {
            DbResult::Schema { conn, result } => {
                self.db.loading = false;
                if conn == self.db.schema_for {
                    self.db.schema = Some(result);
                }
            }
            DbResult::Query { sql, result } => {
                self.db.running = false;
                // DDL may change the schema.
                let lower = sql.to_lowercase();
                if result.is_ok()
                    && ["create ", "alter ", "drop ", "rename "]
                        .iter()
                        .any(|k| lower.contains(k))
                {
                    self.db.schema = None;
                }
                self.db.result = Some((sql, result));
            }
        }
    }

    pub(super) fn database_tab(&mut self, ui: &mut Ui, ctx: &Context) {
        let conns = self.db_connections();
        if conns.is_empty() {
            ui.weak("No connections. Add one in Settings > Database, or open a Laravel / Symfony project with a .env.");
            return;
        }
        self.db.selected = self.db.selected.min(conns.len() - 1);
        let current = conns[self.db.selected].name.clone();
        if self.db.schema_for != current {
            self.db.schema_for = current.clone();
            self.db.schema = None;
        }
        if self.db.schema.is_none()
            && !self.db.loading
            && let Some(conn) = self.db_current()
        {
            self.db.loading = true;
            database::load_schema(&self.tasks_tx, self.settings.php.executable.clone(), conn);
        }
        // Ctrl+Enter in the console runs the statement at the caret.
        let run_key = self.db.console_focused
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        let mut run: Option<String> = None;
        let mut reload = false;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("db-conn")
                .selected_text(&current)
                .show_ui(ui, |ui| {
                    for (i, c) in conns.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.db.selected,
                            i,
                            format!("{}  ({})", c.name, c.driver),
                        );
                    }
                });
            reload = ui.button("⟳").on_hover_text("Reload schema").clicked();
            if ui
                .add_enabled(!self.db.running, egui::Button::new("▶ Run"))
                .on_hover_text("Ctrl+Enter: statement at caret or selection")
                .clicked()
            {
                run = Some(String::new());
            }
            if !self.db.history.is_empty() {
                egui::ComboBox::from_id_salt("db-history")
                    .selected_text("History")
                    .width(90.0)
                    .show_ui(ui, |ui| {
                        for h in &self.db.history {
                            let short: String = h.chars().take(80).collect();
                            if ui.selectable_label(false, short).on_hover_text(h).clicked() {
                                self.db.console = h.clone();
                            }
                        }
                    });
            }
            if self.db.running || self.db.loading {
                ui.spinner();
            }
            if let Some((_, Ok(r))) = &self.db.result {
                let what = match r.affected {
                    Some(n) => format!("{n} row(s) affected"),
                    None => format!("{}{} row(s)", r.rows.len(), if r.more { "+" } else { "" }),
                };
                ui.weak(format!("{what} · {} ms", r.ms));
                if r.affected.is_none() && ui.small_button("Copy CSV").clicked() {
                    ui.ctx().copy_text(to_csv(r));
                }
            }
        });
        if reload {
            self.db.schema = None;
        }
        ui.separator();
        let mut open_table: Option<String> = None;
        let quote = |s: &str| s.to_owned();
        ui.columns(2, |cols| {
            // Schema tree.
            let ui = &mut cols[0];
            ui.add(
                egui::TextEdit::singleline(&mut self.db.filter)
                    .hint_text("filter tables")
                    .desired_width(f32::INFINITY),
            );
            ScrollArea::vertical()
                .id_salt("db-schema")
                .auto_shrink([false, false])
                .show(ui, |ui| match &self.db.schema {
                    None => {
                        ui.weak("Loading schema…");
                    }
                    Some(Err(e)) => {
                        ui.colored_label(ui.visuals().warn_fg_color, e);
                    }
                    Some(Ok(tables)) => {
                        let f = self.db.filter.to_lowercase();
                        for t in tables
                            .iter()
                            .filter(|t| f.is_empty() || t.name.to_lowercase().contains(&f))
                        {
                            let icon = if t.view { "👁" } else { "▦" };
                            let resp = egui::CollapsingHeader::new(format!("{icon} {}", t.name))
                                .id_salt(("tbl", &t.name))
                                .show(ui, |ui| {
                                    for c in &t.columns {
                                        ui.horizontal(|ui| {
                                            let key =
                                                if c.key.contains("PRI") { "🔑 " } else { "" };
                                            ui.label(
                                                RichText::new(format!("{key}{}", c.name))
                                                    .monospace(),
                                            );
                                            ui.weak(format!(
                                                "{}{}",
                                                c.kind.to_lowercase(),
                                                if c.nullable { "" } else { " not null" }
                                            ));
                                        });
                                    }
                                });
                            resp.header_response.context_menu(|ui| {
                                if ui.button("Select first rows").clicked() {
                                    open_table = Some(quote(&t.name));
                                    ui.close();
                                }
                                if ui.button("Copy name").clicked() {
                                    ui.ctx().copy_text(t.name.clone());
                                    ui.close();
                                }
                            });
                            if resp.header_response.double_clicked() {
                                open_table = Some(quote(&t.name));
                            }
                        }
                    }
                });

            // Console and results.
            let ui = &mut cols[1];
            let edit = egui::TextEdit::multiline(&mut self.db.console)
                .code_editor()
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .hint_text("SQL — Ctrl+Enter runs the statement at the caret");
            let out = edit.show(ui);
            self.db.console_focused = out.response.has_focus();
            if std::mem::take(&mut self.db.focus_console) {
                out.response.request_focus();
            }
            if run_key || run.is_some() {
                let text = &self.db.console;
                let caret = out.cursor_range.map(|c| {
                    let ci = c.primary.index;
                    text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b)
                });
                let sel = out.cursor_range.filter(|c| !c.is_empty()).map(|c| {
                    let [a, b] = c.sorted_cursors();
                    let to_b =
                        |ci: usize| text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b);
                    text[to_b(a.index)..to_b(b.index)].to_owned()
                });
                run = sel.or_else(|| {
                    database::statement_at(text, caret.unwrap_or(text.len())).map(str::to_owned)
                });
            }
            ui.separator();
            match &self.db.result {
                None => {
                    ui.weak("Results appear here. Double-click a table to browse it.");
                }
                Some((_, Err(e))) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                Some((_, Ok(r))) => results_grid(ui, r),
            }
        });
        if let Some(t) = open_table {
            let sql = format!("SELECT * FROM {} LIMIT 100", self.db_quote(&t));
            self.db.console = sql.clone();
            run = Some(sql);
        }
        if let Some(sql) = run.filter(|s| !s.trim().is_empty()) {
            self.db_run(sql);
        }
    }
}

fn results_grid(ui: &mut Ui, r: &QueryResult) {
    if r.columns.is_empty() {
        ui.label(format!("{} row(s) affected", r.affected.unwrap_or(0)));
        return;
    }
    ScrollArea::both()
        .id_salt("db-results")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("db-grid")
                .striped(true)
                .num_columns(r.columns.len())
                .show(ui, |ui| {
                    for c in &r.columns {
                        ui.label(RichText::new(c).strong());
                    }
                    ui.end_row();
                    for row in &r.rows {
                        for cell in row {
                            match cell {
                                None => {
                                    ui.label(RichText::new("NULL").italics().weak());
                                }
                                Some(v) => {
                                    let short: String = v.chars().take(60).collect();
                                    let short = short.replace('\n', "↵");
                                    let resp = ui.label(
                                        RichText::new(if v.chars().count() > 60 {
                                            format!("{short}…")
                                        } else {
                                            short
                                        })
                                        .monospace(),
                                    );
                                    let resp = if v.chars().count() > 60 {
                                        resp.on_hover_text(v)
                                    } else {
                                        resp
                                    };
                                    resp.context_menu(|ui| {
                                        if ui.button("Copy value").clicked() {
                                            ui.ctx().copy_text(v.clone());
                                            ui.close();
                                        }
                                    });
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
            if r.more {
                ui.weak("More rows exist (row limit in Settings > Database).");
            }
        });
}

fn to_csv(r: &QueryResult) -> String {
    let field = |s: &str| {
        if s.contains([',', '"', '\n']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_owned()
        }
    };
    let mut out = r
        .columns
        .iter()
        .map(|c| field(c))
        .collect::<Vec<_>>()
        .join(",");
    out.push('\n');
    for row in &r.rows {
        out.push_str(
            &row.iter()
                .map(|c| c.as_deref().map(field).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    }
    out
}
