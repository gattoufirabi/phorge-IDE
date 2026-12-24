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
    /// Result column sorted on, and whether descending.
    sort: Option<(usize, bool)>,
    result_filter: String,
}

impl PhorgeApp {
    /// The first `.env` with a database: the project's, else an app's.
    fn db_env(&self) -> Option<(std::path::PathBuf, DbConnection)> {
        let root = &self.project.as_ref()?.root;
        std::iter::once(root)
            .chain(self.apps.found.modules.iter().map(|m| &m.dir))
            .find_map(|d| Some((d.clone(), database::from_env_file(d)?)))
    }

    /// The project's `.env` connection, then the configured ones.
    fn db_connections(&self) -> Vec<DbConnection> {
        let mut all: Vec<DbConnection> = self.db_env().map(|(_, c)| c).into_iter().collect();
        all.extend(self.settings.database.connections.iter().cloned());
        all
    }

    fn db_current(&self) -> Option<database::Resolved> {
        let all = self.db_connections();
        let c = all.get(self.db.selected.min(all.len().saturating_sub(1)))?;
        Some(database::resolve(
            c,
            self.db_env()
                .map(|(d, _)| d)
                .or_else(|| self.project.as_ref().map(|p| p.root.clone()))
                .as_deref(),
            &self.interp(),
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
                self.db.sort = None;
                self.db.result = Some((sql, result));
            }
        }
    }

    /// Loads the schema of the selected connection if it is not loaded
    /// yet; returns the connections and the selected one's name.
    pub(super) fn db_ensure_schema(&mut self) -> Option<(Vec<DbConnection>, String)> {
        let conns = self.db_connections();
        if conns.is_empty() {
            return None;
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
        Some((conns, current))
    }

    /// For the UI tests: a schema without a database.
    #[cfg(test)]
    pub(super) fn db_set_schema(&mut self, tables: Vec<Table>) {
        self.db.schema = Some(Ok(tables));
    }

    /// Tables of the loaded schema (empty when none is loaded).
    pub(super) fn db_tables(&self) -> &[Table] {
        match &self.db.schema {
            Some(Ok(t)) => t,
            _ => &[],
        }
    }

    pub(super) fn database_tab(&mut self, ui: &mut Ui, ctx: &Context) {
        let Some((conns, current)) = self.db_ensure_schema() else {
            ui.weak("No connections. Add one in Settings > Database, or open a Laravel / Symfony project with a .env.");
            return;
        };
        // Ctrl+Enter in the console runs the statement at the caret.
        let run_key = self.db.console_focused
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        let mut run: Option<String> = None;
        let mut reload = false;
        let mut export: Option<Export> = None;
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
                if r.affected.is_none() {
                    export = export_menu(ui);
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
                Some((_, Ok(r))) => {
                    results_grid(ui, r, &mut self.db.sort, &mut self.db.result_filter);
                }
            }
        });
        if let (Some(e), Some((sql, Ok(r)))) = (export, &self.db.result) {
            let table = table_of(sql).unwrap_or_else(|| "table_name".into());
            let view = sorted_view(r, self.db.sort, &self.db.result_filter);
            let (text, ext) = match e {
                Export::CopyCsv | Export::SaveCsv => (to_csv(r, &view), "csv"),
                Export::CopyJson | Export::SaveJson => (to_json(r, &view), "json"),
                Export::CopyInserts => (to_inserts(r, &view, &table), "sql"),
                Export::CopyMarkdown => (to_markdown(r, &view), "md"),
            };
            if matches!(e, Export::SaveCsv | Export::SaveJson) {
                if let Some(path) = super::FileDialog::new()
                    .set_file_name(format!("{table}.{ext}"))
                    .save_file()
                {
                    match std::fs::write(&path, text) {
                        Ok(()) => self.notify(format!("Saved {}", path.display())),
                        Err(e) => self.notify(format!("Could not save: {e}")),
                    }
                }
            } else {
                ctx.copy_text(text);
                self.notify(format!("Copied {} row(s)", view.len()));
            }
        }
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

#[derive(Clone, Copy)]
enum Export {
    CopyCsv,
    CopyJson,
    CopyInserts,
    CopyMarkdown,
    SaveCsv,
    SaveJson,
}

fn export_menu(ui: &mut Ui) -> Option<Export> {
    let mut out = None;
    ui.menu_button("Export ▾", |ui| {
        for (label, e) in [
            ("Copy as CSV", Export::CopyCsv),
            ("Copy as JSON", Export::CopyJson),
            ("Copy as SQL INSERTs", Export::CopyInserts),
            ("Copy as Markdown table", Export::CopyMarkdown),
            ("Save as CSV…", Export::SaveCsv),
            ("Save as JSON…", Export::SaveJson),
        ] {
            if ui.button(label).clicked() {
                out = Some(e);
                ui.close();
            }
        }
    });
    out
}

/// Row indices shown: filtered by `filter` (any cell contains it), sorted
/// on a column (numbers numerically, NULLs first).
fn sorted_view(r: &QueryResult, sort: Option<(usize, bool)>, filter: &str) -> Vec<usize> {
    let f = filter.to_lowercase();
    let mut view: Vec<usize> = (0..r.rows.len())
        .filter(|&i| {
            f.is_empty()
                || r.rows[i]
                    .iter()
                    .flatten()
                    .any(|v| v.to_lowercase().contains(&f))
        })
        .collect();
    if let Some((col, desc)) = sort {
        let key = |i: &usize| r.rows[*i].get(col).cloned().flatten();
        view.sort_by(|a, b| {
            let (x, y) = (key(a), key(b));
            let o = match (&x, &y) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, _) => std::cmp::Ordering::Less,
                (_, None) => std::cmp::Ordering::Greater,
                (Some(x), Some(y)) => match (x.parse::<f64>(), y.parse::<f64>()) {
                    (Ok(p), Ok(q)) => p.total_cmp(&q),
                    _ => x.to_lowercase().cmp(&y.to_lowercase()),
                },
            };
            if desc { o.reverse() } else { o }
        });
    }
    view
}

fn results_grid(
    ui: &mut Ui,
    r: &QueryResult,
    sort: &mut Option<(usize, bool)>,
    filter: &mut String,
) {
    if r.columns.is_empty() {
        ui.label(format!("{} row(s) affected", r.affected.unwrap_or(0)));
        return;
    }
    ui.add(
        egui::TextEdit::singleline(filter)
            .hint_text("filter rows")
            .desired_width(200.0),
    );
    let view = sorted_view(r, *sort, filter);
    ScrollArea::both()
        .id_salt("db-results")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("db-grid")
                .striped(true)
                .num_columns(r.columns.len() + 1)
                .show(ui, |ui| {
                    ui.weak("#");
                    for (i, c) in r.columns.iter().enumerate() {
                        let arrow = match *sort {
                            Some((s, false)) if s == i => " ▲",
                            Some((s, true)) if s == i => " ▼",
                            _ => "",
                        };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(format!("{c}{arrow}")).strong())
                                    .frame(false),
                            )
                            .on_hover_text("Sort")
                            .clicked()
                        {
                            *sort = match *sort {
                                Some((s, false)) if s == i => Some((i, true)),
                                Some((s, true)) if s == i => None,
                                _ => Some((i, false)),
                            };
                        }
                    }
                    ui.end_row();
                    for &ri in &view {
                        let row = &r.rows[ri];
                        ui.weak((ri + 1).to_string()).context_menu(|ui| {
                            if ui.button("Copy row as JSON").clicked() {
                                ui.ctx().copy_text(to_json(r, &[ri]));
                                ui.close();
                            }
                        });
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
                                        if ui.button("Copy row as JSON").clicked() {
                                            ui.ctx().copy_text(to_json(r, &[ri]));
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

/// The table a `SELECT … FROM x` reads, for INSERT exports.
fn table_of(sql: &str) -> Option<String> {
    let lower = sql.to_lowercase();
    let at = lower.find(" from ")? + 6;
    let name = sql[at..].split_whitespace().next()?;
    Some(name.trim_end_matches(';').to_owned())
}

fn to_csv(r: &QueryResult, view: &[usize]) -> String {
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
    for &i in view {
        out.push_str(
            &r.rows[i]
                .iter()
                .map(|c| c.as_deref().map(field).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    }
    out
}

fn to_json(r: &QueryResult, view: &[usize]) -> String {
    let rows: Vec<serde_json::Value> = view
        .iter()
        .map(|&i| {
            let obj: serde_json::Map<String, serde_json::Value> = r
                .columns
                .iter()
                .zip(&r.rows[i])
                .map(|(c, v)| {
                    (
                        c.clone(),
                        v.as_ref().map_or(serde_json::Value::Null, |s| {
                            serde_json::Value::String(s.clone())
                        }),
                    )
                })
                .collect();
            serde_json::Value::Object(obj)
        })
        .collect();
    let v = if view.len() == 1 && rows.len() == 1 {
        rows[0].clone()
    } else {
        serde_json::Value::Array(rows)
    };
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

fn to_inserts(r: &QueryResult, view: &[usize], table: &str) -> String {
    let cols = r.columns.join(", ");
    view.iter()
        .map(|&i| {
            let vals: Vec<String> = r.rows[i]
                .iter()
                .map(|v| match v {
                    None => "NULL".to_owned(),
                    Some(s) if is_sql_number(s) => s.clone(),
                    Some(s) => format!("'{}'", s.replace('\'', "''")),
                })
                .collect();
            format!("INSERT INTO {table} ({cols}) VALUES ({});", vals.join(", "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A plain number (not `007` or `1e5`, which are kept as strings).
fn is_sql_number(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, "0"));
    !int.is_empty()
        && int.bytes().all(|b| b.is_ascii_digit())
        && frac.bytes().all(|b| b.is_ascii_digit())
        && !frac.is_empty()
        && (int == "0" || !int.starts_with('0'))
}

fn to_markdown(r: &QueryResult, view: &[usize]) -> String {
    let esc = |s: &str| s.replace('|', "\\|").replace('\n', " ");
    let mut out = format!(
        "| {} |\n",
        r.columns
            .iter()
            .map(|c| esc(c))
            .collect::<Vec<_>>()
            .join(" | ")
    );
    out.push_str(&format!("|{}\n", " --- |".repeat(r.columns.len())));
    for &i in view {
        let cells: Vec<String> = r.rows[i]
            .iter()
            .map(|v| v.as_deref().map_or_else(|| "NULL".to_owned(), esc))
            .collect();
        out.push_str(&format!("| {} |\n", cells.join(" | ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result() -> QueryResult {
        QueryResult {
            columns: vec!["id".into(), "name".into()],
            rows: vec![
                vec![Some("10".into()), Some("O'Brien".into())],
                vec![Some("9".into()), None],
                vec![Some("100".into()), Some("a|b".into())],
            ],
            ..Default::default()
        }
    }

    #[test]
    fn sorts_numbers_numerically_and_filters() {
        let r = result();
        assert_eq!(sorted_view(&r, Some((0, false)), ""), [1, 0, 2]);
        assert_eq!(sorted_view(&r, Some((0, true)), ""), [2, 0, 1]);
        assert_eq!(sorted_view(&r, Some((1, false)), ""), [1, 2, 0]);
        assert_eq!(sorted_view(&r, None, "brien"), [0]);
    }

    #[test]
    fn exports_rows() {
        let r = result();
        assert_eq!(
            to_inserts(&r, &[0, 1], "users"),
            "INSERT INTO users (id, name) VALUES (10, 'O''Brien');\nINSERT INTO users (id, name) VALUES (9, NULL);"
        );
        assert!(to_markdown(&r, &[2]).contains("| 100 | a\\|b |"));
        assert_eq!(to_csv(&r, &[0]), "id,name\n10,O'Brien\n");
        assert!(to_json(&r, &[1]).contains("\"name\": null"));
        assert_eq!(
            table_of("select * from `users` limit 5").as_deref(),
            Some("`users`")
        );
    }
}
