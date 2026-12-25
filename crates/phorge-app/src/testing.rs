//! PHPUnit / Pest test runner (results read from a JUnit XML report) and
//! the Composer scripts panel.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;

use crossbeam_channel::Sender;
use egui::{Color32, RichText, ScrollArea, Ui};

use crate::tasks::{TaskEvent, no_window, stream_lines};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestStatus {
    Passed,
    Failed,
    Error,
    Skipped,
}

#[derive(Debug, Clone)]
pub struct TestCase {
    pub name: String,
    pub class: String,
    pub file: Option<PathBuf>,
    /// 1-based.
    pub line: Option<usize>,
    pub status: TestStatus,
    pub message: String,
    pub time: f64,
}

/// What to run.
#[derive(Debug, Clone)]
pub enum TestScope {
    All,
    /// Extra runner arguments (from a run configuration).
    Args(Vec<String>),
    File(PathBuf),
    Filter {
        file: Option<PathBuf>,
        pattern: String,
    },
}

#[derive(Default)]
pub struct TestState {
    pub running: bool,
    pub runner: String,
    pub results: Vec<TestCase>,
    pub output: Vec<String>,
    pub summary: String,
    pub show_passed: bool,
    pub show_output: bool,
    pub selected: Option<usize>,
    pub last_scope: Option<TestScope>,
    pub coverage: Option<Coverage>,
    /// Show coverage in the editor gutter.
    pub show_coverage: bool,
}

/// How to run the tests beyond their scope.
#[derive(Debug, Clone, Default)]
pub struct TestOptions {
    pub coverage: bool,
    pub env: Vec<(String, String)>,
    /// Interpreter override.
    pub php: Option<String>,
    /// Where the tests run (local, Docker, SSH).
    pub interp: crate::interpreter::Interp,
}

/// Line coverage from a Clover report: file -> 1-based line -> hits.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Coverage {
    pub files: std::collections::BTreeMap<PathBuf, std::collections::BTreeMap<usize, u32>>,
}

impl Coverage {
    /// (covered, total) executable lines of a file.
    pub fn summary(lines: &std::collections::BTreeMap<usize, u32>) -> (usize, usize) {
        (lines.values().filter(|c| **c > 0).count(), lines.len())
    }
}

/// Parses `--coverage-clover` output; paths are canonicalised.
pub fn parse_clover(xml: &str, to_local: &dyn Fn(&str) -> PathBuf) -> Option<Coverage> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let mut cov = Coverage::default();
    for f in doc.descendants().filter(|n| n.has_tag_name("file")) {
        let Some(name) = f.attribute("name") else {
            continue;
        };
        let local = to_local(name);
        let path = std::fs::canonicalize(&local)
            .map(crate::app::strip_unc)
            .unwrap_or(local);
        let lines = cov.files.entry(path).or_default();
        for l in f
            .children()
            .filter(|n| n.has_tag_name("line") && n.attribute("type") == Some("stmt"))
        {
            if let (Some(num), Some(count)) = (
                l.attribute("num").and_then(|n| n.parse().ok()),
                l.attribute("count").and_then(|c| c.parse().ok()),
            ) {
                lines.insert(num, count);
            }
        }
    }
    Some(cov)
}

pub enum TestAction {
    Run(TestScope),
    Coverage,
    RerunFailed,
    Goto(PathBuf, usize),
}

/// The project's test runner: (program, leading args, display name).
pub fn detect_runner(root: &Path, php: &str) -> (String, Vec<String>, &'static str) {
    let bin = root.join("vendor").join("bin");
    for (name, label) in [("pest", "Pest"), ("phpunit", "PHPUnit")] {
        let script = bin.join(name);
        if script.is_file() {
            return (php.to_owned(), vec![script.display().to_string()], label);
        }
    }
    let phar = root.join("phpunit.phar");
    if phar.is_file() {
        return (php.to_owned(), vec![phar.display().to_string()], "PHPUnit");
    }
    ("phpunit".to_owned(), Vec::new(), "PHPUnit")
}

pub fn run_tests(
    tx: &Sender<TaskEvent>,
    root: PathBuf,
    php: &str,
    scope: TestScope,
    opts: TestOptions,
) {
    let php = opts.php.as_deref().filter(|p| !p.is_empty()).unwrap_or(php);
    let php_owned = php.to_owned();
    let (program, mut args, label) = detect_runner(&root, php);
    let dir = opts.interp.report_dir();
    let report = dir.join(format!("phorge-junit-{}.xml", std::process::id()));
    let clover = dir.join(format!("phorge-clover-{}.xml", std::process::id()));
    let _ = std::fs::remove_file(&report);
    let _ = std::fs::remove_file(&clover);
    args.extend([
        "--colors=never".to_owned(),
        format!("--log-junit={}", report.display()),
    ]);
    let mut env = opts.env.clone();
    if opts.interp.is_local()
        && let Some((k, v)) = crate::apps::php_env(&root, php)
    {
        env.push((k, v.to_string_lossy().into_owned()));
    }
    if opts.coverage {
        args.push(format!("--coverage-clover={}", clover.display()));
        // Xdebug needs coverage mode; PCOV ignores this.
        env.push(("XDEBUG_MODE".into(), "coverage".into()));
    }
    match &scope {
        TestScope::All => {}
        TestScope::Args(a) => args.extend(a.iter().cloned()),
        TestScope::File(f) => args.push(f.display().to_string()),
        TestScope::Filter { file, pattern } => {
            args.push(format!("--filter={pattern}"));
            if let Some(f) = file {
                args.push(f.display().to_string());
            }
        }
    }
    let tx = tx.clone();
    let _ = tx.send(TaskEvent::TestOutput(format!(
        "$ {program} {}",
        args.join(" ")
    )));
    let _ = tx.send(TaskEvent::TestsStarted(label.to_owned()));
    thread::spawn(move || {
        let interp = opts.interp.clone();
        let cmd = interp.command(&program, &args, &root, &env, &php_owned);
        let out = tx.clone();
        let status = stream_lines(cmd, move |l| {
            let _ = out.send(TaskEvent::TestOutput(l));
        });
        let results = std::fs::read_to_string(&report).ok().map(|x| {
            let mut r = parse_junit(&x, &root);
            if !interp.is_local() {
                for t in &mut r {
                    t.file = t
                        .file
                        .take()
                        .map(|f| interp.to_local(&f.to_string_lossy().replace('\\', "/")));
                }
            }
            r
        });
        let _ = std::fs::remove_file(&report);
        let coverage = opts.coverage.then(|| {
            let xml = std::fs::read_to_string(&clover).map_err(|_| {
                "no coverage report: is Xdebug or PCOV installed? (php -m)".to_owned()
            })?;
            let _ = std::fs::remove_file(&clover);
            parse_clover(&xml, &|n| interp.to_local(n))
                .ok_or_else(|| "unreadable coverage report".to_owned())
        });
        let _ = tx.send(TaskEvent::TestsFinished {
            status,
            results,
            coverage,
        });
    });
}

/// Parses a JUnit report written by PHPUnit or Pest.
pub fn parse_junit(xml: &str, root: &Path) -> Vec<TestCase> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    doc.descendants()
        .filter(|n| n.has_tag_name("testcase"))
        .map(|n| {
            let child = |tag: &str| n.children().find(|c| c.has_tag_name(tag));
            let (status, message) = if let Some(f) = child("failure") {
                (
                    TestStatus::Failed,
                    f.text().unwrap_or_default().trim().to_owned(),
                )
            } else if let Some(e) = child("error") {
                (
                    TestStatus::Error,
                    e.text().unwrap_or_default().trim().to_owned(),
                )
            } else if child("skipped").is_some() {
                (TestStatus::Skipped, String::new())
            } else {
                (TestStatus::Passed, String::new())
            };
            // Pest writes `path::description` in `file`.
            let file = n.attribute("file").map(|f| {
                let f = f.split("::").next().unwrap_or(f);
                let p = PathBuf::from(f);
                if p.is_absolute() { p } else { root.join(p) }
            });
            TestCase {
                name: n.attribute("name").unwrap_or("?").to_owned(),
                class: n
                    .attribute("class")
                    .or(n.attribute("classname"))
                    .unwrap_or("")
                    .to_owned(),
                file,
                line: n.attribute("line").and_then(|l| l.parse().ok()),
                status,
                message,
                time: n
                    .attribute("time")
                    .and_then(|t| t.parse().ok())
                    .unwrap_or(0.0),
            }
        })
        .collect()
}

/// The test method or Pest `it()`/`test()` description enclosing `byte`.
pub fn test_at(text: &str, byte: usize) -> Option<String> {
    let before = &text[..byte.min(text.len())];
    for line in before.lines().rev() {
        let t = line.trim_start();
        if let Some(rest) = t
            .split("function ")
            .nth(1)
            .filter(|_| t.contains("function "))
        {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                return Some(format!("{name}$"));
            }
        }
        for prefix in ["it(", "test("] {
            if let Some(rest) = t.strip_prefix(prefix) {
                let rest = rest.trim_start();
                let q = rest.chars().next().filter(|c| *c == '\'' || *c == '"')?;
                let desc: String = rest[1..].chars().take_while(|c| *c != q).collect();
                return Some(regex_escape(&desc));
            }
        }
    }
    None
}

fn regex_escape(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let special = "\\.+*?()|[]{}^$#&-~/".contains(c);
            special
                .then_some('\\')
                .into_iter()
                .chain(std::iter::once(c))
        })
        .collect()
}

impl TestState {
    pub fn finish(
        &mut self,
        status: String,
        results: Option<Vec<TestCase>>,
        coverage: Option<Result<Coverage, String>>,
    ) {
        self.running = false;
        match coverage {
            Some(Ok(c)) => {
                self.coverage = Some(c);
                self.show_coverage = true;
            }
            Some(Err(e)) => self.output.push(format!("Coverage: {e}")),
            None => {}
        }
        self.selected = None;
        match results {
            Some(r) => {
                let count = |s| r.iter().filter(|t| t.status == s).count();
                let failed = count(TestStatus::Failed) + count(TestStatus::Error);
                let time: f64 = r.iter().map(|t| t.time).sum();
                self.summary = format!(
                    "{} passed, {failed} failed, {} skipped ({time:.2}s)",
                    count(TestStatus::Passed),
                    count(TestStatus::Skipped)
                );
                self.show_output = r.is_empty();
                self.selected = r
                    .iter()
                    .position(|t| matches!(t.status, TestStatus::Failed | TestStatus::Error));
                self.results = r;
            }
            None => {
                self.summary = format!("No report ({status}): see the output");
                self.results.clear();
                self.show_output = true;
            }
        }
    }

    pub fn failed_filter(&self) -> Option<String> {
        let names: Vec<String> = self
            .results
            .iter()
            .filter(|t| matches!(t.status, TestStatus::Failed | TestStatus::Error))
            .map(|t| format!("{}$", regex_escape(&t.name)))
            .collect();
        (!names.is_empty()).then(|| names.join("|"))
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        current_file: Option<&Path>,
        at_cursor: Option<String>,
    ) -> Option<TestAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            let idle = !self.running;
            if ui.add_enabled(idle, egui::Button::new("▶ All")).clicked() {
                action = Some(TestAction::Run(TestScope::All));
            }
            if ui
                .add_enabled(idle && current_file.is_some(), egui::Button::new("▶ File"))
                .clicked()
                && let Some(f) = current_file
            {
                action = Some(TestAction::Run(TestScope::File(f.to_path_buf())));
            }
            if ui
                .add_enabled(
                    idle && at_cursor.is_some(),
                    egui::Button::new("▶ At cursor"),
                )
                .clicked()
                && let Some(p) = at_cursor.clone()
            {
                let file = current_file.map(Path::to_path_buf);
                action = Some(TestAction::Run(TestScope::Filter { file, pattern: p }));
            }
            let has_failed = self.failed_filter().is_some();
            if ui
                .add_enabled(idle && has_failed, egui::Button::new("↻ Failed"))
                .clicked()
            {
                action = Some(TestAction::RerunFailed);
            }
            if ui
                .add_enabled(idle, egui::Button::new("▶ With coverage"))
                .on_hover_text("All tests with line coverage (needs Xdebug or PCOV)")
                .clicked()
            {
                action = Some(TestAction::Coverage);
            }
            if self.coverage.is_some() {
                ui.checkbox(&mut self.show_coverage, "Coverage in gutter");
            }
            ui.separator();
            ui.checkbox(&mut self.show_passed, "Show passed");
            ui.checkbox(&mut self.show_output, "Output");
            if self.running {
                ui.spinner();
                ui.weak(format!("Running {}…", self.runner));
            } else {
                ui.weak(&self.summary);
            }
        });
        ui.separator();
        if self.show_output {
            crate::panels::lines(ui, &self.output, "test-output");
            return action;
        }
        ui.columns(2, |cols| {
            ScrollArea::vertical()
                .id_salt("tests")
                .auto_shrink([false, false])
                .show(&mut cols[0], |ui| {
                    let mut class = "";
                    for (i, t) in self.results.iter().enumerate() {
                        if t.status == TestStatus::Passed && !self.show_passed {
                            continue;
                        }
                        if t.class != class {
                            class = &t.class;
                            ui.label(RichText::new(class).strong());
                        }
                        let (icon, color) = match t.status {
                            TestStatus::Passed => ("✔", Color32::from_rgb(0x6a, 0xb0, 0x4c)),
                            TestStatus::Failed | TestStatus::Error => {
                                ("✖", Color32::from_rgb(0xd0, 0x5c, 0x5c))
                            }
                            TestStatus::Skipped => ("○", Color32::GRAY),
                        };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon).color(color));
                            let r = ui.selectable_label(self.selected == Some(i), &t.name);
                            if r.clicked() {
                                self.selected = Some(i);
                            }
                            if r.double_clicked()
                                && let (Some(f), Some(l)) = (&t.file, t.line)
                            {
                                action = Some(TestAction::Goto(f.clone(), l));
                            }
                            ui.weak(format!("{:.0} ms", t.time * 1000.0));
                        });
                    }
                    if self.results.is_empty() && !self.running {
                        ui.weak("No results yet.");
                    }
                });
            let ui = &mut cols[1];
            if self.selected.is_none()
                && let Some(cov) = &self.coverage
            {
                let (c, t) = cov
                    .files
                    .values()
                    .map(Coverage::summary)
                    .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
                ui.label(RichText::new(format!("Line coverage: {}", percent(c, t))).strong());
                ScrollArea::vertical().id_salt("coverage").show(ui, |ui| {
                    let mut files: Vec<_> = cov
                        .files
                        .iter()
                        .map(|(p, l)| (p, Coverage::summary(l)))
                        .collect();
                    files.sort_by(|a, b| (a.1.0 * b.1.1).cmp(&(b.1.0 * a.1.1)));
                    for (p, (c, t)) in files {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(percent(c, t)).monospace());
                            if ui
                                .link(p.file_name().map_or_else(
                                    || p.display().to_string(),
                                    |n| n.to_string_lossy().into_owned(),
                                ))
                                .on_hover_text(p.display().to_string())
                                .clicked()
                            {
                                action = Some(TestAction::Goto(
                                    p.clone(),
                                    cov.files[p]
                                        .iter()
                                        .find(|(_, n)| **n == 0)
                                        .map_or(1, |(l, _)| *l),
                                ));
                            }
                        });
                    }
                });
            }
            if let Some(t) = self.selected.and_then(|i| self.results.get(i)) {
                ui.label(RichText::new(format!("{}::{}", t.class, t.name)).strong());
                if let (Some(f), Some(l)) = (&t.file, t.line)
                    && ui.link(format!("{}:{l}", f.display())).clicked()
                {
                    action = Some(TestAction::Goto(f.clone(), l));
                }
                ScrollArea::both().id_salt("test-msg").show(ui, |ui| {
                    ui.label(
                        RichText::new(if t.message.is_empty() {
                            "OK"
                        } else {
                            &t.message
                        })
                        .monospace(),
                    );
                });
            }
        });
        action
    }
}

fn percent(covered: usize, total: usize) -> String {
    if total == 0 {
        "  n/a".into()
    } else {
        format!("{:>5.1}%", covered as f64 * 100.0 / total as f64)
    }
}

// ----- Composer -------------------------------------------------------------------

/// Script names from `composer.json`.
pub fn composer_scripts(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join("composer.json")) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    json["scripts"]
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

/// How to invoke Composer: the setting, else `composer.phar` in the project.
pub fn composer_command(root: &Path, configured: &str, php: &str) -> (String, Vec<String>) {
    let phar = root.join("composer.phar");
    if configured == "composer" && phar.is_file() {
        return (php.to_owned(), vec![phar.display().to_string()]);
    }
    (configured.to_owned(), Vec::new())
}

/// Runs `composer <args>` and streams its output to the Run tab.
pub fn run_composer(
    tx: &Sender<TaskEvent>,
    root: PathBuf,
    program: String,
    mut args: Vec<String>,
    extra: &[&str],
    interp: crate::interpreter::Interp,
    php: String,
) {
    args.extend(extra.iter().map(|s| (*s).to_owned()));
    args.push("--no-interaction".into());
    let tx = tx.clone();
    let _ = tx.send(TaskEvent::RunOutput(format!(
        "$ {program} {}",
        args.join(" ")
    )));
    thread::spawn(move || {
        let mut cmd = interp.command(&program, &args, &root, &[], &php);
        if interp.is_local() {
            cmd.envs(crate::apps::php_env(&root, &php));
        }
        cmd.stdin(Stdio::null());
        no_window(&mut cmd);
        let out = tx.clone();
        let status = stream_lines(cmd, move |l| {
            let _ = out.send(TaskEvent::RunOutput(l));
        });
        let _ = tx.send(TaskEvent::RunFinished(format!(
            "Process finished: {status}"
        )));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_phpunit_and_pest_reports() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites><testsuite name="default" tests="3">
  <testsuite name="Tests\UserTest" file="/p/tests/UserTest.php">
    <testcase name="testGreet" class="Tests\UserTest" file="/p/tests/UserTest.php" line="12" assertions="1" time="0.004"/>
    <testcase name="testFail" class="Tests\UserTest" file="/p/tests/UserTest.php" line="18" time="0.002">
      <failure type="PHPUnit\Framework\ExpectationFailedException">Failed asserting that 1 is 2.</failure>
    </testcase>
  </testsuite>
  <testcase name="it greets" file="tests/Feature/GreetTest.php::it greets" class="Tests\Feature\GreetTest" time="0.01"><skipped/></testcase>
</testsuite></testsuites>"#;
        let r = parse_junit(xml, Path::new("/p"));
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].status, TestStatus::Passed);
        assert_eq!(r[1].status, TestStatus::Failed);
        assert_eq!(r[1].line, Some(18));
        assert!(r[1].message.contains("1 is 2"));
        assert_eq!(r[2].status, TestStatus::Skipped);
        assert_eq!(
            r[2].file,
            Some(Path::new("/p").join("tests/Feature/GreetTest.php"))
        );
    }

    /// Runs a stand-in `vendor/bin/phpunit` with the real PHP interpreter.
    #[test]
    fn runs_the_project_runner_and_reads_its_report() {
        if std::process::Command::new("php")
            .arg("-v")
            .output()
            .is_err()
        {
            return; // no PHP on this machine
        }
        let root = std::env::temp_dir().join(format!("phorge-test-runner-{}", std::process::id()));
        std::fs::create_dir_all(root.join("vendor/bin")).unwrap();
        let script = r#"<?php
$log = null;
foreach ($argv as $a) { if (str_starts_with($a, '--log-junit=')) { $log = substr($a, 12); } }
echo "fake phpunit\n";
foreach ($argv as $a) { if (str_starts_with($a, '--coverage-clover=')) { file_put_contents(substr($a, 18), '<coverage><project><file name="' . __FILE__ . '"><line num="2" type="stmt" count="1"/><line num="3" type="stmt" count="0"/><line num="4" type="method" count="1"/></file></project></coverage>'); } }
echo getenv('XDEBUG_MODE'), "\n";
file_put_contents($log, '<testsuites><testsuite name="s"><testcase name="testOk" class="T" file="/t/T.php" line="3" time="0.1"/><testcase name="testBad" class="T" file="/t/T.php" line="7" time="0.1"><failure>boom</failure></testcase></testsuite></testsuites>');
exit(1);
"#;
        std::fs::write(root.join("vendor/bin/phpunit"), script).unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        run_tests(
            &tx,
            root.clone(),
            "php",
            TestScope::All,
            TestOptions {
                coverage: true,
                ..Default::default()
            },
        );
        let mut output = Vec::new();
        let (results, coverage) = loop {
            match rx
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("finished")
            {
                TaskEvent::TestOutput(l) => output.push(l),
                TaskEvent::TestsFinished {
                    results, coverage, ..
                } => break (results, coverage),
                _ => {}
            }
        };
        let _ = std::fs::remove_dir_all(&root);
        assert!(output.iter().any(|l| l == "fake phpunit"), "{output:?}");
        let results = results.expect("report");
        assert_eq!(results.len(), 2);
        assert_eq!(results[1].status, TestStatus::Failed);
        assert_eq!(results[1].message, "boom");
        assert!(output.iter().any(|l| l == "coverage"), "{output:?}");
        let cov = coverage.expect("asked").expect("report");
        let lines = cov.files.values().next().expect("one file");
        assert_eq!(Coverage::summary(lines), (1, 2));
    }

    #[test]
    fn finds_test_at_cursor() {
        let src = "class T {\n  public function testGreet(): void {\n    $x = 1;\n";
        assert_eq!(test_at(src, src.len()), Some("testGreet$".into()));
        let pest = "it('greets the user', function () {\n  expect(1)";
        assert_eq!(test_at(pest, pest.len()), Some("greets the user".into()));
    }
}
