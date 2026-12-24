//! Work that must not block the UI thread: search, running PHP, linting.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use crossbeam_channel::Sender;
use phorge_core::{SearchHit, SearchOptions, search_in_files};

pub enum TaskEvent {
    /// A request of a `.http` file and its answer.
    Http(
        Box<(
            crate::http_client::HttpRequest,
            Result<crate::http_client::HttpResponse, String>,
        )>,
    ),
    /// The latest Phorge release; `manual` when asked from the palette.
    Update {
        manual: bool,
        result: Result<crate::updates::Release, String>,
    },
    /// The new version was downloaded and verified, or why not.
    UpdateReady(Result<PathBuf, String>),
    /// Package managers, versions and drivers for "Languages & Drivers".
    Installer(crate::app::InstallerEvent),
    /// Docker engine state, or the result of a container/image action.
    Docker(crate::app::DockerEvent),
    /// Result of an SSH deployment action.
    Deploy(crate::app::DeployEvent),
    /// Installed toolchains, and the versions of the configured ones.
    Toolchains {
        found: Vec<crate::toolchains::Toolchain>,
        current: Vec<(crate::toolchains::Tool, String)>,
    },
    SearchDone {
        query: String,
        result: Result<Vec<SearchHit>, String>,
    },
    ReferencesDone {
        symbol: String,
        result: Result<Vec<SearchHit>, String>,
    },
    /// Symbols of `files` (replacing any previous entries for them).
    SymbolsIndexed {
        files: Vec<PathBuf>,
        symbols: Vec<crate::palette::WsSymbol>,
    },
    RunOutput(String),
    /// About the app in this folder.
    Framework(PathBuf, crate::framework::FrameworkResult),
    Db(crate::database::DbResult),
    Analysis {
        tool: &'static str,
        path: PathBuf,
        result: Result<Vec<crate::analysis::Finding>, String>,
    },
    Plugin(Box<crate::app::PluginDone>),
    TestsStarted(String),
    TestOutput(String),
    TestsFinished {
        status: String,
        results: Option<Vec<crate::testing::TestCase>>,
        coverage: Option<Result<crate::testing::Coverage, String>>,
    },
    Git(crate::git::GitResult),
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

/// Parses PHP files with tree-sitter and collects their outlines, so
/// project-wide symbol search works without a language server.
pub fn index_symbols(tx: Sender<TaskEvent>, files: Vec<PathBuf>) {
    thread::spawn(move || {
        let php: Vec<PathBuf> = files
            .into_iter()
            .filter(|p| {
                phorge_syntax::Lang::from_path(p).is_some_and(|l| {
                    matches!(
                        l,
                        phorge_syntax::Lang::Php
                            | phorge_syntax::Lang::Go
                            | phorge_syntax::Lang::Python
                    ) || l.is_script()
                })
            })
            .collect();
        let mut symbols = Vec::new();
        for path in &php {
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            let text = text.replace("\r\n", "\n");
            let Some(lang) = phorge_syntax::Lang::from_path(path) else {
                continue;
            };
            let tree = phorge_syntax::SyntaxTree::new(lang, &text);
            let idx = phorge_core::LineIndex::new(&text);
            collect_symbols(&tree.outline(), "", path, &idx, &mut symbols);
        }
        let _ = tx.send(TaskEvent::SymbolsIndexed {
            files: php,
            symbols,
        });
    });
}

fn collect_symbols(
    items: &[phorge_syntax::OutlineItem],
    container: &str,
    path: &Path,
    idx: &phorge_core::LineIndex,
    out: &mut Vec<crate::palette::WsSymbol>,
) {
    use phorge_syntax::OutlineKind as K;
    for item in items {
        let kind = match item.kind {
            K::Namespace => "namespace",
            K::Class => "class",
            K::Interface => "interface",
            K::Trait => "trait",
            K::Enum => "enum",
            K::Function => "function",
            K::Method => "method",
            K::Property => "property",
            K::Constant => "constant",
            K::Heading => "heading",
            K::Section => "section",
        };
        out.push(crate::palette::WsSymbol {
            name: item.name.clone(),
            kind,
            container: container.to_owned(),
            path: path.to_path_buf(),
            line: idx.line_of_byte(item.name_byte),
        });
        // Namespaces are containers by name only; members keep their class.
        let next = if item.kind == K::Namespace {
            container
        } else {
            &item.name
        };
        collect_symbols(&item.children, next, path, idx, out);
    }
}

/// Runs `cmd`, calling `on_line` for each stdout/stderr line; returns the
/// exit status as text.
pub fn stream_lines(
    mut cmd: Command,
    on_line: impl Fn(String) + Send + Sync + Clone + 'static,
) -> String {
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());
    no_window(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let program = cmd.get_program().to_string_lossy().into_owned();
            return format!("cannot start `{program}`: {e}");
        }
    };
    let stderr = child.stderr.take();
    let err_line = on_line.clone();
    let err_thread = thread::spawn(move || {
        if let Some(s) = stderr {
            for line in BufReader::new(s).lines().map_while(Result::ok) {
                err_line(line);
            }
        }
    });
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            on_line(line);
        }
    }
    let _ = err_thread.join();
    child
        .wait()
        .map_or_else(|e| e.to_string(), |s| s.to_string())
}

/// How to run a PHP script.
#[derive(Debug, Clone, Default)]
pub struct PhpRun {
    pub php: String,
    /// Interpreter options (before the script), e.g. `-dxdebug.mode=debug`.
    pub php_args: Vec<String>,
    pub file: PathBuf,
    /// Arguments passed to the script.
    pub script_args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub interp: crate::interpreter::Interp,
}

pub fn run_php(tx: Sender<TaskEvent>, run: PhpRun) {
    let PhpRun {
        php,
        php_args: args,
        file,
        script_args,
        cwd,
        env,
        interp,
    } = run;
    thread::spawn(move || {
        let shown = args.iter().map(|a| format!("{a} ")).collect::<String>();
        let _ = tx.send(TaskEvent::RunOutput(format!(
            "$ {php} {shown}{}{}",
            file.display(),
            script_args
                .iter()
                .map(|a| format!(" {a}"))
                .collect::<String>()
        )));
        let mut all = args.clone();
        all.push(file.display().to_string());
        all.extend(script_args.iter().cloned());
        let mut cmd = interp.command(&php, &all, &cwd, &env, &php);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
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

/// Runs `php -l`. `announce` reports a clean result too (explicit lint);
/// lint-on-save stays quiet unless something is wrong.
pub fn lint(
    tx: Sender<TaskEvent>,
    php: String,
    path: PathBuf,
    interp: crate::interpreter::Interp,
    announce: bool,
) {
    thread::spawn(move || {
        let args = [
            "-l".to_owned(),
            "-d".into(),
            "display_errors=1".into(),
            path.display().to_string(),
        ];
        let cwd = if interp.is_local() {
            path.parent().map(Path::to_path_buf).unwrap_or_default()
        } else {
            interp.local_root.clone()
        };
        let mut cmd = interp.command(&php, &args, &cwd, &[], &php);
        no_window(&mut cmd);
        let Ok(out) = cmd.output() else { return };
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let problems = parse_lint(&text, &path);
        let ok_message = (announce && out.status.success()).then(|| text.trim().to_owned());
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
pub fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
pub fn no_window(_: &mut Command) {}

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

/// Prints the interpreter's PHP version and extensions to the Run panel.
pub fn check_interpreter(tx: Sender<TaskEvent>, php: String, interp: crate::interpreter::Interp) {
    thread::spawn(move || {
        let code = "echo 'PHP ', PHP_VERSION, ' on ', php_uname('s'), ' ', php_uname('m'), PHP_EOL, \
                    'Extensions: ', implode(', ', get_loaded_extensions()), PHP_EOL;";
        let cwd = interp.local_root.clone();
        let cmd = interp.command(&php, &["-r".to_owned(), code.to_owned()], &cwd, &[], &php);
        let out = tx.clone();
        let status = stream_lines(cmd, move |l| {
            let _ = out.send(TaskEvent::RunOutput(l));
        });
        let _ = tx.send(TaskEvent::RunFinished(format!(
            "Process finished: {status}"
        )));
    });
}

/// Runs a shell command line (`cmd /C` on Windows, `sh -c` elsewhere).
/// Runs a shell command line in `root`, streaming output to the Run panel.
pub fn run_shell(
    tx: &Sender<TaskEvent>,
    root: PathBuf,
    line: String,
    path_env: Option<std::ffi::OsString>,
) {
    let tx = tx.clone();
    let _ = tx.send(TaskEvent::RunOutput(format!("$ {line}")));
    std::thread::spawn(move || {
        let mut cmd = shell(&line);
        cmd.current_dir(&root);
        if let Some(p) = path_env {
            cmd.env("PATH", p);
        }
        let out = tx.clone();
        let status = stream_lines(cmd, move |l| {
            let _ = out.send(TaskEvent::RunOutput(l));
        });
        let _ = tx.send(TaskEvent::RunFinished(format!(
            "Process finished: {status}"
        )));
    });
}

pub fn shell(line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.raw_arg(format!("/D /S /C \"{line}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.arg("-c").arg(line);
        c
    }
}

/// Splits an argument string, honouring single and double quotes.
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                has = true;
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// `KEY=value` entries -> pairs (entries without `=` are ignored).
pub fn parse_env(entries: &[String]) -> Vec<(String, String)> {
    entries
        .iter()
        .filter_map(|e| {
            e.split_once('=')
                .map(|(k, v)| (k.trim().to_owned(), v.to_owned()))
        })
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

#[cfg(test)]
mod arg_tests {
    use super::*;

    #[test]
    fn splits_quoted_args_and_env() {
        assert_eq!(
            split_args(r#"--a "b c" 'd' "" e"#),
            vec!["--a", "b c", "d", "", "e"]
        );
        assert_eq!(
            parse_env(&["A=1".into(), "bad".into(), "B=x=y".into()]),
            vec![("A".into(), "1".into()), ("B".into(), "x=y".into())]
        );
    }
}
