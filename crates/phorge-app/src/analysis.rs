//! PHPStan / Psalm: runs the project's analyser on a file and turns its
//! JSON report into editor diagnostics.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;

use crossbeam_channel::Sender;

use crate::editor::Severity;
use crate::tasks::{TaskEvent, no_window};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// 0-based line.
    pub line: usize,
    pub message: String,
    pub severity: Severity,
}

/// The analyser to use: the setting, else whichever the project has.
pub fn detect(root: &Path, configured: &str) -> Option<&'static str> {
    let bin = root.join("vendor").join("bin");
    match configured {
        "phpstan" => Some("phpstan"),
        "psalm" => Some("psalm"),
        "none" => None,
        _ if bin.join("phpstan").is_file() => Some("phpstan"),
        _ if bin.join("psalm").is_file() => Some("psalm"),
        _ => None,
    }
}

pub fn run(
    tx: &Sender<TaskEvent>,
    root: PathBuf,
    php: String,
    tool: &'static str,
    file: PathBuf,
    interp: crate::interpreter::Interp,
) {
    let tx = tx.clone();
    thread::spawn(move || {
        let script = root.join("vendor").join("bin").join(tool);
        let (program, mut args): (String, Vec<String>) = if script.is_file() {
            (php.clone(), vec![script.display().to_string()])
        } else {
            (tool.to_owned(), Vec::new()) // installed globally
        };
        let flags: &[&str] = match tool {
            "phpstan" => &[
                "analyse",
                "--error-format=json",
                "--no-progress",
                "--no-interaction",
                "--",
            ],
            _ => &["--output-format=json", "--no-progress", "--no-cache"],
        };
        args.extend(flags.iter().map(|f| (*f).to_owned()));
        args.push(file.display().to_string());
        let mut cmd = interp.command(&program, &args, &root, &[], &php);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut cmd);
        let result = match cmd.output() {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                // Both tools exit non-zero when they find problems.
                let local = |p: &str| interp.to_local(p);
                match tool {
                    "phpstan" => parse_phpstan(&stdout, &file, &local),
                    _ => parse_psalm(&stdout, &file, &local),
                }
                .ok_or_else(|| {
                    let err = String::from_utf8_lossy(&out.stderr);
                    format!(
                        "{tool}: {}",
                        err.lines()
                            .chain(stdout.lines())
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("no report")
                    )
                })
            }
            Err(e) => Err(format!("cannot run {tool}: {e}")),
        };
        let _ = tx.send(TaskEvent::Analysis {
            tool,
            path: file,
            result,
        });
    });
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok() || b.ends_with(a)
}

/// `{"files": {"<path>": {"messages": [{"message", "line"}]}}}`
pub fn parse_phpstan(
    json: &str,
    file: &Path,
    local: &dyn Fn(&str) -> PathBuf,
) -> Option<Vec<Finding>> {
    let start = json.find('{')?;
    let v: serde_json::Value = serde_json::from_str(&json[start..]).ok()?;
    let files = v.get("files")?.as_object()?;
    Some(
        files
            .iter()
            .filter(|(p, _)| same_file(&local(p), file))
            .flat_map(|(_, f)| f["messages"].as_array().cloned().unwrap_or_default())
            .map(|m| Finding {
                line: m["line"].as_u64().unwrap_or(1).saturating_sub(1) as usize,
                message: m["message"].as_str().unwrap_or("").to_owned(),
                severity: Severity::Error,
            })
            .collect(),
    )
}

/// `[{"severity", "line_from", "message", "file_path"}]`
pub fn parse_psalm(
    json: &str,
    file: &Path,
    local: &dyn Fn(&str) -> PathBuf,
) -> Option<Vec<Finding>> {
    let start = json.find('[')?;
    let v: serde_json::Value = serde_json::from_str(&json[start..]).ok()?;
    Some(
        v.as_array()?
            .iter()
            .filter(|m| {
                m["file_path"]
                    .as_str()
                    .is_none_or(|p| same_file(&local(p), file))
            })
            .map(|m| Finding {
                line: m["line_from"].as_u64().unwrap_or(1).saturating_sub(1) as usize,
                message: format!(
                    "{} ({})",
                    m["message"].as_str().unwrap_or(""),
                    m["type"].as_str().unwrap_or("psalm")
                ),
                severity: if m["severity"].as_str() == Some("error") {
                    Severity::Error
                } else {
                    Severity::Warning
                },
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_reports() {
        let f = Path::new("/p/src/User.php");
        let stan = r#"{"totals":{"errors":0,"file_errors":1},"files":{"/p/src/User.php":{"errors":1,"messages":[{"message":"Method greet() should return string but returns int.","line":17,"ignorable":true}]}},"errors":[]}"#;
        let r = parse_phpstan(stan, f, &|p: &str| PathBuf::from(p)).unwrap();
        assert_eq!(
            r,
            vec![Finding {
                line: 16,
                message: "Method greet() should return string but returns int.".into(),
                severity: Severity::Error
            }]
        );
        let psalm = r#"[{"severity":"info","line_from":3,"type":"MissingReturnType","message":"Method has no return type","file_path":"/p/src/User.php"}]"#;
        let r = parse_psalm(psalm, f, &|p: &str| PathBuf::from(p)).unwrap();
        assert_eq!(r[0].line, 2);
        assert_eq!(r[0].severity, Severity::Warning);
        assert!(parse_phpstan("PHP Fatal error", f, &|p: &str| PathBuf::from(p)).is_none());
    }
}
