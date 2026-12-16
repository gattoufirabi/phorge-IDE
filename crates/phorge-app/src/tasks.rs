//! Work that must not block the UI thread: search, running PHP, linting.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use crossbeam_channel::Sender;
use phorge_core::{SearchHit, SearchOptions, search_in_files};

pub enum TaskEvent {
    SearchDone {
        query: String,
        result: Result<Vec<SearchHit>, String>,
    },
    ReferencesDone {
        symbol: String,
        result: Result<Vec<SearchHit>, String>,
    },
    RunOutput(String),
    RunFinished(String),
    Lint {
        path: PathBuf,
        problems: Vec<(usize, String)>,
        ok_message: Option<String>,
    },
}

pub fn search(tx: Sender<TaskEvent>, root: PathBuf, query: String, opts: SearchOptions) {
    thread::spawn(move || {
        let result = search_in_files(&root, &query, &opts).map_err(|e| e.to_string());
        let _ = tx.send(TaskEvent::SearchDone { query, result });
    });
}

/// Whole-word text search used as a references fallback.
pub fn search_references(
    tx: Sender<TaskEvent>,
    root: PathBuf,
    symbol: String,
    needle: String,
    opts: SearchOptions,
) {
    thread::spawn(move || {
        let result = search_in_files(&root, &needle, &opts).map_err(|e| e.to_string());
        let _ = tx.send(TaskEvent::ReferencesDone { symbol, result });
    });
}

pub fn run_php(tx: Sender<TaskEvent>, php: String, file: PathBuf, cwd: PathBuf) {
    thread::spawn(move || {
        let _ = tx.send(TaskEvent::RunOutput(format!("$ {php} {}", file.display())));
        let mut cmd = Command::new(&php);
        cmd.arg(&file)
            .current_dir(cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(TaskEvent::RunFinished(format!("cannot start `{php}`: {e}")));
                return;
            }
        };
        let stderr = child.stderr.take();
        let tx_err = tx.clone();
        let err_thread = thread::spawn(move || {
            if let Some(s) = stderr {
                for line in BufReader::new(s).lines().map_while(Result::ok) {
                    let _ = tx_err.send(TaskEvent::RunOutput(line));
                }
            }
        });
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(TaskEvent::RunOutput(line));
            }
        }
        let _ = err_thread.join();
        let status = child
            .wait()
            .map_or_else(|e| e.to_string(), |s| s.to_string());
        let _ = tx.send(TaskEvent::RunFinished(format!(
            "Process finished: {status}"
        )));
    });
}

pub fn lint(tx: Sender<TaskEvent>, php: String, path: PathBuf) {
    thread::spawn(move || {
        let mut cmd = Command::new(&php);
        cmd.args(["-l", "-d", "display_errors=1"]).arg(&path);
        no_window(&mut cmd);
        let Ok(out) = cmd.output() else { return };
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let problems = parse_lint(&text, &path);
        let ok_message = out.status.success().then(|| text.trim().to_owned());
        let _ = tx.send(TaskEvent::Lint {
            path,
            problems,
            ok_message,
        });
    });
}

/// Parses `PHP Parse error: <msg> in <file> on line <n>` into (0-based line, msg).
fn parse_lint(output: &str, path: &Path) -> Vec<(usize, String)> {
    let file = path.display().to_string();
    output
        .lines()
        .filter_map(|l| {
            let (head, line_no) = l.rsplit_once(" on line ")?;
            let line_no: usize = line_no.trim().parse().ok()?;
            let msg = head.strip_suffix(&format!(" in {file}")).unwrap_or(head);
            let msg = msg.trim_start_matches("PHP ").trim();
            Some((line_no.saturating_sub(1), msg.to_owned()))
        })
        .collect()
}

#[cfg(windows)]
fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn no_window(_: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lint_output_is_parsed() {
        let p = Path::new("/p/a.php");
        let out = "PHP Parse error:  syntax error, unexpected token \";\" in /p/a.php on line 3\nErrors parsing /p/a.php";
        assert_eq!(
            parse_lint(out, p),
            vec![(
                2,
                "Parse error:  syntax error, unexpected token \";\"".to_owned()
            )]
        );
    }
}
