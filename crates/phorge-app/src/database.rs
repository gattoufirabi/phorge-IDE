//! Database tools through PHP's PDO: Phorge sends one JSON request to a
//! small bridge script (`assets/db_bridge.php`) per query, so every driver
//! the PHP install has (SQLite, MySQL/MariaDB, PostgreSQL…) works.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use crossbeam_channel::Sender;
use phorge_config::DbConnection;
use serde_json::{Value, json};

use crate::tasks::{TaskEvent, no_window};

const BRIDGE: &str = include_str!("../assets/db_bridge.php");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub kind: String,
    pub nullable: bool,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub view: bool,
    pub columns: Vec<Column>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// More rows than the limit exist.
    pub more: bool,
    /// Rows changed, for statements without a result set.
    pub affected: Option<u64>,
    pub ms: f64,
}

#[derive(Debug, Clone)]
pub enum DbResult {
    Schema {
        conn: String,
        result: Result<Vec<Table>, String>,
    },
    Query {
        sql: String,
        result: Result<QueryResult, String>,
    },
}

/// A connection ready to use: PDO DSN and credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub name: String,
    pub dsn: String,
    pub user: String,
    pub password: String,
    /// Run the bridge through this interpreter (not the local PHP).
    pub interp: Option<crate::interpreter::Interp>,
}

/// Builds the DSN for a configured connection (relative SQLite paths are
/// taken from the project root). With `via_interpreter` and a non-local
/// interpreter, the bridge runs there and SQLite paths are mapped to it.
pub fn resolve(
    c: &DbConnection,
    root: Option<&Path>,
    interp: &crate::interpreter::Interp,
) -> Resolved {
    let via = (c.via_interpreter && !interp.is_local()).then(|| interp.clone());
    let password = if c.password_env.trim().is_empty() {
        c.password.clone()
    } else {
        std::env::var(c.password_env.trim()).unwrap_or_default()
    };
    let dsn = if !c.dsn.trim().is_empty() {
        c.dsn.trim().to_owned()
    } else {
        match c.driver.as_str() {
            "sqlite" => {
                let p = PathBuf::from(&c.database);
                let p = match root {
                    Some(r) if p.is_relative() => r.join(p),
                    _ => p,
                };
                match via.as_ref().and_then(|i| i.to_remote(&p)) {
                    Some(remote) => format!("sqlite:{remote}"),
                    None => format!("sqlite:{}", p.display()),
                }
            }
            driver => {
                let port = if c.port == 0 {
                    String::new()
                } else {
                    format!(";port={}", c.port)
                };
                let host = if c.host.is_empty() {
                    "127.0.0.1"
                } else {
                    &c.host
                };
                let charset = if driver == "mysql" {
                    ";charset=utf8mb4"
                } else {
                    ""
                };
                format!("{driver}:host={host}{port};dbname={}{charset}", c.database)
            }
        }
    };
    Resolved {
        name: c.name.clone(),
        dsn,
        user: c.user.clone(),
        password,
        interp: via,
    }
}

/// Connections described by the project's `.env` (Laravel `DB_*`,
/// Symfony `DATABASE_URL`).
pub fn from_env_file(root: &Path) -> Option<DbConnection> {
    let text = std::fs::read_to_string(root.join(".env")).ok()?;
    let vars: std::collections::HashMap<String, String> = text
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.starts_with('#') {
                return None;
            }
            let (k, v) = l.split_once('=')?;
            Some((
                k.trim().to_owned(),
                v.trim().trim_matches(['"', '\'']).to_owned(),
            ))
        })
        .collect();
    if let Some(driver) = vars.get("DB_CONNECTION") {
        let driver = match driver.as_str() {
            "mariadb" => "mysql",
            "postgres" | "postgresql" => "pgsql",
            d => d,
        };
        let database = vars.get("DB_DATABASE").cloned().unwrap_or_else(|| {
            if driver == "sqlite" {
                "database/database.sqlite".into()
            } else {
                String::new()
            }
        });
        return Some(DbConnection {
            name: "project (.env)".into(),
            driver: driver.to_owned(),
            host: vars.get("DB_HOST").cloned().unwrap_or_default(),
            port: vars
                .get("DB_PORT")
                .and_then(|p| p.parse().ok())
                .unwrap_or(0),
            database,
            user: vars.get("DB_USERNAME").cloned().unwrap_or_default(),
            password: vars.get("DB_PASSWORD").cloned().unwrap_or_default(),
            via_interpreter: true,
            ..DbConnection::default()
        });
    }
    // DATABASE_URL="mysql://user:pass@127.0.0.1:3306/app?serverVersion=8"
    let url = vars.get("DATABASE_URL")?;
    let (scheme, rest) = url.split_once("://")?;
    let driver = match scheme {
        "mysql" | "mariadb" => "mysql",
        "postgresql" | "postgres" | "pgsql" => "pgsql",
        "sqlite" => "sqlite",
        _ => return None,
    };
    let rest = rest.split('?').next().unwrap_or(rest);
    if driver == "sqlite" {
        let path = rest
            .trim_start_matches('/')
            .replace("%kernel.project_dir%", &root.display().to_string());
        return Some(DbConnection {
            name: "project (.env)".into(),
            driver: "sqlite".into(),
            database: path,
            via_interpreter: true,
            ..DbConnection::default()
        });
    }
    let (auth, hostpart) = rest.rsplit_once('@').unwrap_or(("", rest));
    let (user, password) = auth.split_once(':').unwrap_or((auth, ""));
    let (hostport, database) = hostpart.split_once('/').unwrap_or((hostpart, ""));
    let (host, port) = hostport.split_once(':').unwrap_or((hostport, ""));
    Some(DbConnection {
        name: "project (.env)".into(),
        driver: driver.into(),
        host: host.into(),
        port: port.parse().unwrap_or(0),
        database: database.into(),
        user: user.into(),
        password: password.into(),
        via_interpreter: true,
        ..DbConnection::default()
    })
}

/// The bridge as `php -r` code (no opening tag).
fn bridge_inline() -> &'static str {
    BRIDGE.trim_start().trim_start_matches("<?php")
}

fn bridge_path() -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "phorge-db-bridge-{}.php",
        env!("CARGO_PKG_VERSION")
    ));
    if std::fs::read_to_string(&path).ok().as_deref() != Some(BRIDGE) {
        std::fs::write(&path, BRIDGE)?;
    }
    Ok(path)
}

/// One request to the bridge (blocking; call from a worker thread).
pub fn call(
    php: &str,
    conn: &Resolved,
    action: &str,
    sql: &str,
    limit: usize,
) -> Result<Value, String> {
    let mut cmd = match &conn.interp {
        // The bridge file is local only: pass its code with `php -r`.
        Some(interp) => {
            let root = interp.local_root.clone();
            interp.command(
                php,
                &["-r".to_owned(), bridge_inline().to_owned()],
                &root,
                &[],
                php,
            )
        }
        None => {
            let bridge =
                bridge_path().map_err(|e| format!("cannot write the bridge script: {e}"))?;
            let mut cmd = Command::new(php);
            crate::toolchains::isolate_php_ini(&mut cmd, php);
            cmd.arg(&bridge);
            cmd
        }
    };
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("cannot run {php}: {e}"))?;
    let req = json!({ "dsn": conn.dsn, "user": conn.user, "password": conn.password, "action": action, "sql": sql, "limit": limit });
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(req.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: Value = serde_json::from_str(stdout.trim()).map_err(|_| {
        let err = String::from_utf8_lossy(&out.stderr);
        format!(
            "bridge failed: {}",
            err.lines()
                .chain(stdout.lines())
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no output")
        )
    })?;
    if v["ok"].as_bool() == Some(true) {
        Ok(v)
    } else {
        let mut e = v["error"].as_str().unwrap_or("error").to_owned();
        if let Some(d) = v["drivers"].as_array() {
            let d: Vec<&str> = d.iter().filter_map(Value::as_str).collect();
            e.push_str(&format!(" (PDO drivers available: {})", d.join(", ")));
        }
        Err(e)
    }
}

pub fn parse_tables(v: &Value) -> Vec<Table> {
    v["tables"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| Table {
            name: t["name"].as_str().unwrap_or("").to_owned(),
            view: t["kind"].as_str() == Some("view"),
            columns: t["columns"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| Column {
                    name: c["name"].as_str().unwrap_or("").to_owned(),
                    kind: c["type"].as_str().unwrap_or("").to_owned(),
                    nullable: c["nullable"].as_bool().unwrap_or(true),
                    key: c["key"].as_str().unwrap_or("").to_owned(),
                })
                .collect(),
        })
        .collect()
}

pub fn parse_query(v: &Value) -> QueryResult {
    QueryResult {
        columns: v["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| c.as_str().unwrap_or("").to_owned())
            .collect(),
        rows: v["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                r.as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| c.as_str().map(str::to_owned))
                    .collect()
            })
            .collect(),
        more: v["more"].as_bool().unwrap_or(false),
        affected: v["affected"].as_u64(),
        ms: v["ms"].as_f64().unwrap_or(0.0),
    }
}

pub fn load_schema(tx: &Sender<TaskEvent>, php: String, conn: Resolved) {
    let tx = tx.clone();
    thread::spawn(move || {
        let result = call(&php, &conn, "schema", "", 0).map(|v| parse_tables(&v));
        let _ = tx.send(TaskEvent::Db(DbResult::Schema {
            conn: conn.name,
            result,
        }));
    });
}

pub fn run_query(tx: &Sender<TaskEvent>, php: String, conn: Resolved, sql: String, limit: usize) {
    let tx = tx.clone();
    thread::spawn(move || {
        let result = call(&php, &conn, "query", &sql, limit).map(|v| parse_query(&v));
        let _ = tx.send(TaskEvent::Db(DbResult::Query { sql, result }));
    });
}

/// The statement around `byte` (statements end with `;` outside quotes
/// and comments), trimmed; or `None` for blank text.
pub fn statement_at(text: &str, byte: usize) -> Option<&str> {
    let mut start = 0;
    let b = text.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                b'\'' | b'"' | b'`' => quote = Some(c),
                b'-' if b.get(i + 1) == Some(&b'-') => {
                    i = text[i..].find('\n').map_or(b.len(), |n| i + n);
                    continue;
                }
                b';' => {
                    // A caret just after `;` belongs to that statement.
                    if byte <= i + 1 && !text[start..i].trim().is_empty() {
                        return Some(text[start..i].trim());
                    }
                    start = i + 1;
                }
                _ => {}
            },
        }
        i += 1;
    }
    let rest = text[start..].trim();
    (!rest.is_empty()).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_and_env_detection() {
        let sql = "select 1; -- a ; comment\nselect ';' as x;\n\nupdate t set a = 1";
        assert_eq!(statement_at(sql, 3), Some("select 1"));
        assert_eq!(statement_at(sql, 9), Some("select 1"));
        assert_eq!(
            statement_at(sql, 30),
            Some("-- a ; comment\nselect ';' as x")
        );
        assert_eq!(statement_at(sql, sql.len()), Some("update t set a = 1"));
        assert_eq!(statement_at("  ", 0), None);

        let root = std::env::temp_dir().join(format!("phorge-dbenv-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(".env"),
            "DATABASE_URL=\"mysql://app:s3cret@db:3307/shop?serverVersion=8\"\n",
        )
        .unwrap();
        let c = from_env_file(&root).unwrap();
        assert_eq!(
            (
                c.host.as_str(),
                c.port,
                c.database.as_str(),
                c.user.as_str()
            ),
            ("db", 3307, "shop", "app")
        );
        assert_eq!(
            resolve(&c, None, &Default::default()).dsn,
            "mysql:host=db;port=3307;dbname=shop;charset=utf8mb4"
        );
        std::fs::write(root.join(".env"), "DB_CONNECTION=sqlite\n").unwrap();
        let c = from_env_file(&root).unwrap();
        assert!(
            resolve(&c, Some(&root), &Default::default())
                .dsn
                .ends_with("database.sqlite")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn interpreter_connections_map_sqlite_paths() {
        let root = std::env::temp_dir().join("phorge-db-interp");
        let interp = crate::interpreter::Interp::from_settings(
            &phorge_config::InterpreterSettings {
                kind: "docker-compose".into(),
                service: "app".into(),
                remote_root: "/var/www/html".into(),
                ..Default::default()
            },
            Some(&root),
        );
        let mut c = DbConnection {
            driver: "sqlite".into(),
            database: "database/database.sqlite".into(),
            ..DbConnection::default()
        };
        // Off by default for hand-made connections: the local PHP runs it.
        assert!(resolve(&c, Some(&root), &interp).interp.is_none());
        c.via_interpreter = true;
        let r = resolve(&c, Some(&root), &interp);
        assert_eq!(r.dsn, "sqlite:/var/www/html/database/database.sqlite");
        let cmd = r.interp.unwrap().command(
            "php",
            &["-r".into(), bridge_inline().into()],
            &root,
            &[],
            "php",
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &args[..6],
            ["compose", "exec", "-T", "-w", "/var/www/html", "app"]
        );
        assert!(args[8].contains("Phorge database bridge"));
        assert!(!args[8].contains("<?php"));
    }

    /// The bridge given to `php -r` (as in a container) answers too.
    #[test]
    fn inline_bridge_runs() {
        let out = Command::new("php")
            .arg("-r")
            .arg(bridge_inline())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .and_then(|mut c| {
                c.stdin.take().unwrap().write_all(b"{\"dsn\":\"sqlite::memory:\",\"action\":\"query\",\"sql\":\"select 1+1 as two\",\"limit\":5}")?;
                c.wait_with_output()
            });
        let Ok(out) = out else { return }; // no PHP here
        let v: Value = match serde_json::from_slice(&out.stdout) {
            Ok(v) => v,
            Err(_) => return, // PHP without pdo_sqlite
        };
        if v["ok"].as_bool() != Some(true) && v["drivers"].is_array() {
            return;
        }
        assert_eq!(parse_query(&v).rows, vec![vec![Some("2".to_owned())]]);
    }

    /// Runs the real bridge against a temporary SQLite database.
    #[test]
    fn sqlite_through_the_bridge() {
        let php = "php";
        if Command::new(php)
            .arg("-r")
            .arg("exit(in_array('sqlite', PDO::getAvailableDrivers()) ? 0 : 1);")
            .status()
            .map(|s| !s.success())
            .unwrap_or(true)
        {
            return; // no PHP with pdo_sqlite here
        }
        let db = std::env::temp_dir().join(format!("phorge-db-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let conn = Resolved {
            name: "t".into(),
            dsn: format!("sqlite:{}", db.display()),
            user: String::new(),
            password: String::new(),
            interp: None,
        };
        let q = |sql: &str| call(php, &conn, "query", sql, 2).map(|v| parse_query(&v));
        assert_eq!(
            q("create table users (id integer primary key, name text not null, email text)")
                .unwrap()
                .affected,
            Some(0)
        );
        assert_eq!(q("insert into users (name, email) values ('Ada', null), ('Linus', 'l@x'), ('Grace', 'g@x')").unwrap().affected, Some(3));
        let r = q("select id, name, email from users order by id").unwrap();
        assert_eq!(r.columns, vec!["id", "name", "email"]);
        assert_eq!(r.rows.len(), 2);
        assert!(r.more);
        assert_eq!(r.rows[0], vec![Some("1".into()), Some("Ada".into()), None]);
        assert!(q("select * from missing").unwrap_err().contains("missing"));
        let tables = parse_tables(&call(php, &conn, "schema", "", 0).unwrap());
        assert_eq!(tables.len(), 1);
        assert_eq!(
            tables[0].columns[0],
            Column {
                name: "id".into(),
                kind: "INTEGER".into(),
                nullable: true,
                key: "PRI".into()
            }
        );
        assert!(!tables[0].columns[1].nullable);
        let _ = std::fs::remove_file(&db);
    }
}
