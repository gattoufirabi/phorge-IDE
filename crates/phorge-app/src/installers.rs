//! Installing language versions and PHP drivers from the IDE: which
//! package managers this machine has, the command each one needs for a
//! given version, the versions still supported (endoflife.date), and
//! turning PHP extensions on and off in `php.ini`.
//!
//! Nothing here installs anything: it builds the commands, which the IDE
//! types into its terminal so the user sees them and can answer prompts
//! (UAC, `sudo`, licence agreements).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::toolchains::Tool;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Manager {
    Winget,
    Scoop,
    /// nvm-windows, or nvm (sh) elsewhere.
    Nvm,
    Fnm,
    Volta,
    Pyenv,
    Uv,
    /// `go install golang.org/dl/goX.Y.Z` (needs any Go already).
    GoDl,
    Brew,
    Apt,
    Dnf,
    Pacman,
}

impl Manager {
    pub fn name(self) -> &'static str {
        match self {
            Manager::Winget => "winget",
            Manager::Scoop => "Scoop",
            Manager::Nvm => "nvm",
            Manager::Fnm => "fnm",
            Manager::Volta => "Volta",
            Manager::Pyenv => "pyenv",
            Manager::Uv => "uv",
            Manager::GoDl => "go install golang.org/dl",
            Manager::Brew => "Homebrew",
            Manager::Apt => "apt",
            Manager::Dnf => "dnf",
            Manager::Pacman => "pacman",
        }
    }

    const ALL: [Manager; 12] = [
        Manager::Winget,
        Manager::Scoop,
        Manager::Nvm,
        Manager::Fnm,
        Manager::Volta,
        Manager::Pyenv,
        Manager::Uv,
        Manager::GoDl,
        Manager::Brew,
        Manager::Apt,
        Manager::Dnf,
        Manager::Pacman,
    ];

    fn program(self) -> &'static str {
        match self {
            Manager::Winget => "winget",
            Manager::Scoop => "scoop",
            Manager::Nvm => "nvm",
            Manager::Fnm => "fnm",
            Manager::Volta => "volta",
            Manager::Pyenv => "pyenv",
            Manager::Uv => "uv",
            Manager::GoDl => "go",
            Manager::Brew => "brew",
            Manager::Apt => "apt-get",
            Manager::Dnf => "dnf",
            Manager::Pacman => "pacman",
        }
    }
}

fn on_path(program: &str) -> bool {
    let (finder, args): (&str, Vec<&str>) = if cfg!(windows) {
        ("where", vec![program])
    } else {
        ("sh", vec!["-c", "command -v \"$0\"", program])
    };
    let mut cmd = Command::new(finder);
    cmd.args(args);
    crate::tasks::no_window(&mut cmd);
    cmd.output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
}

/// The package managers installed here.
pub fn available_managers() -> Vec<Manager> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default();
    Manager::ALL
        .into_iter()
        .filter(|m| {
            match m {
                // nvm (sh) is a shell function, not a program.
                Manager::Nvm if !cfg!(windows) => std::env::var_os("NVM_DIR")
                    .map_or_else(|| home.join(".nvm"), PathBuf::from)
                    .join("nvm.sh")
                    .is_file(),
                Manager::Winget | Manager::Scoop if !cfg!(windows) => false,
                Manager::Apt | Manager::Dnf | Manager::Pacman if cfg!(windows) => false,
                m => on_path(m.program()),
            }
        })
        .collect()
}

/// One way to install a version: the manager and the commands to type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    pub manager: Manager,
    pub commands: Vec<String>,
    /// Shown under the button ("installs the latest 8.x only"…).
    pub note: Option<&'static str>,
}

impl Recipe {
    /// The commands as one line for `shell` (`&` for cmd.exe, `;` for
    /// PowerShell and sh).
    pub fn line(&self, shell: &str) -> String {
        let sep = if shell.to_lowercase().contains("cmd") {
            " & "
        } else {
            "; "
        };
        self.commands.join(sep)
    }
}

const WINGET_FLAGS: &str = "-e --accept-package-agreements --accept-source-agreements";

/// How each available manager installs `version` of `tool`. `version` is
/// a release line ("8.3", "3.12", "22") or a full version ("1.23.4");
/// `full` is the full latest version of that line when known.
pub fn recipes(tool: Tool, line: &str, full: Option<&str>, managers: &[Manager]) -> Vec<Recipe> {
    let full_v = full.unwrap_or(line);
    let nodot = line.replace('.', "");
    let major = line.split('.').next().unwrap_or(line);
    let r = |manager, commands: Vec<String>, note| Recipe {
        manager,
        commands,
        note,
    };
    let mut out = Vec::new();
    for &m in managers {
        let recipe = match (tool, m) {
            (Tool::Php, Manager::Winget) => {
                Some(r(m, vec![format!("winget install --id PHP.PHP.{line} {WINGET_FLAGS}")], None))
            }
            (Tool::Php, Manager::Scoop) => Some(r(
                m,
                vec!["scoop bucket add versions".into(), format!("scoop install versions/php{nodot}")],
                Some("The newest PHP may only be in the main bucket: `scoop install php`."),
            )),
            (Tool::Php, Manager::Brew) => Some(r(
                m,
                vec!["brew tap shivammathur/php".into(), format!("brew install shivammathur/php/php@{line}")],
                None,
            )),
            (Tool::Php, Manager::Apt) => Some(r(
                m,
                vec![
                    "sudo add-apt-repository -y ppa:ondrej/php".into(),
                    "sudo apt-get update".into(),
                    format!("sudo apt-get install -y php{line}-cli php{line}-mbstring php{line}-xml php{line}-curl"),
                ],
                Some("Uses the ondrej/php PPA (Ubuntu); on Debian add packages.sury.org first."),
            )),
            (Tool::Php, Manager::Dnf) => Some(r(
                m,
                vec![
                    "sudo dnf install -y https://rpms.remirepo.net/fedora/remi-release-$(rpm -E %fedora).rpm".into(),
                    format!("sudo dnf module reset -y php; sudo dnf module install -y php:remi-{line}"),
                ],
                Some("Uses the Remi repository (Fedora)."),
            )),
            (Tool::Php, Manager::Pacman) => {
                Some(r(m, vec!["sudo pacman -S --needed php".into()], Some("Arch only packages the latest PHP.")))
            }
            (Tool::Python, Manager::Uv) => Some(r(m, vec![format!("uv python install {line}")], None)),
            (Tool::Python, Manager::Winget) => {
                Some(r(m, vec![format!("winget install --id Python.Python.{line} {WINGET_FLAGS}")], None))
            }
            (Tool::Python, Manager::Pyenv) => Some(r(m, vec![format!("pyenv install {full_v}")], None)),
            (Tool::Python, Manager::Scoop) => Some(r(
                m,
                vec!["scoop bucket add versions".into(), format!("scoop install versions/python{nodot}")],
                None,
            )),
            (Tool::Python, Manager::Brew) => Some(r(m, vec![format!("brew install python@{line}")], None)),
            (Tool::Python, Manager::Apt) => Some(r(
                m,
                vec![
                    "sudo add-apt-repository -y ppa:deadsnakes/ppa".into(),
                    "sudo apt-get update".into(),
                    format!("sudo apt-get install -y python{line} python{line}-venv"),
                ],
                Some("Uses the deadsnakes PPA (Ubuntu)."),
            )),
            (Tool::Python, Manager::Dnf) => Some(r(m, vec![format!("sudo dnf install -y python{line}")], None)),
            (Tool::Node, Manager::Nvm) => Some(r(m, vec![format!("nvm install {full_v}")], None)),
            (Tool::Node, Manager::Fnm) => Some(r(m, vec![format!("fnm install {full_v}")], None)),
            (Tool::Node, Manager::Volta) => Some(r(
                m,
                vec![format!("volta install node@{full_v}")],
                Some("Volta also makes it the default Node."),
            )),
            (Tool::Node, Manager::Brew) => Some(r(m, vec![format!("brew install node@{major}")], None)),
            (Tool::Node, Manager::Apt) => Some(r(
                m,
                vec![
                    format!("curl -fsSL https://deb.nodesource.com/setup_{major}.x | sudo -E bash -"),
                    "sudo apt-get install -y nodejs".into(),
                ],
                Some("Uses NodeSource; replaces the system Node."),
            )),
            (Tool::Go, Manager::GoDl) if full.is_some() || line.matches('.').count() == 2 => Some(r(
                m,
                vec![format!("go install golang.org/dl/go{full_v}@latest"), format!("go{full_v} download")],
                Some("Installs into ~/sdk, next to your current Go."),
            )),
            (Tool::Go, Manager::Brew) => Some(r(m, vec![format!("brew install go@{line}")], None)),
            (Tool::Go, Manager::Winget) => {
                Some(r(m, vec![format!("winget install --id GoLang.Go {WINGET_FLAGS}")], Some("Installs the latest Go only.")))
            }
            _ => None,
        };
        out.extend(recipe);
    }
    // Version managers first: they keep several versions side by side.
    out.sort_by_key(|r| {
        [
            Manager::Uv,
            Manager::Nvm,
            Manager::Fnm,
            Manager::Volta,
            Manager::Pyenv,
            Manager::GoDl,
            Manager::Winget,
            Manager::Scoop,
            Manager::Brew,
            Manager::Apt,
            Manager::Dnf,
            Manager::Pacman,
        ]
        .iter()
        .position(|m| *m == r.manager)
    });
    out
}

/// A supported release line: "8.3" with its latest version and end of life.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub line: String,
    pub latest: Option<String>,
    pub eol: Option<String>,
    pub lts: bool,
}

fn endoflife_product(tool: Tool) -> &'static str {
    match tool {
        Tool::Php => "php",
        Tool::Python => "python",
        Tool::Go => "go",
        Tool::Node => "nodejs",
    }
}

/// Built-in lines, for when the network is unavailable.
pub fn fallback_releases(tool: Tool) -> Vec<Release> {
    let lines: &[&str] = match tool {
        Tool::Php => &["8.4", "8.3", "8.2", "8.1"],
        Tool::Python => &["3.13", "3.12", "3.11", "3.10"],
        Tool::Go => &["1.24", "1.23"],
        Tool::Node => &["24", "22", "20"],
    };
    lines
        .iter()
        .map(|l| Release {
            line: (*l).into(),
            latest: None,
            eol: None,
            lts: tool == Tool::Node,
        })
        .collect()
}

/// Supported release lines from endoflife.date's JSON (`today` as
/// `YYYY-MM-DD`): lines whose end of life is still ahead.
pub fn parse_releases(json: &str, today: &str) -> Vec<Release> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(json)
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|it| {
            let line = it["cycle"].as_str()?.to_owned();
            let eol = match &it["eol"] {
                serde_json::Value::String(d) => Some(d.clone()),
                serde_json::Value::Bool(true) => return None,
                _ => None,
            };
            if eol.as_deref().is_some_and(|d| d < today) {
                return None;
            }
            let lts = match &it["lts"] {
                serde_json::Value::Bool(b) => *b,
                serde_json::Value::String(d) => d.as_str() <= today,
                _ => false,
            };
            Some(Release {
                line,
                latest: it["latest"].as_str().map(str::to_owned),
                eol,
                lts,
            })
        })
        .collect()
}

fn today() -> String {
    // Days since 1970 -> civil date (Howard Hinnant's algorithm).
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Supported releases of `tool`, from endoflife.date (falls back to a
/// built-in list). Blocking: call it off the UI thread.
pub fn fetch_releases(tool: Tool) -> Vec<Release> {
    let url = format!(
        "https://endoflife.date/api/{}.json",
        endoflife_product(tool)
    );
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "8", &url]);
    crate::tasks::no_window(&mut cmd);
    let fetched = cmd
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_releases(&String::from_utf8_lossy(&o.stdout), &today()))
        .unwrap_or_default();
    if fetched.is_empty() {
        fallback_releases(tool)
    } else {
        fetched
    }
}

// ---------------------------------------------------------------- drivers

/// Extensions people usually need, database drivers first.
pub const COMMON_EXTENSIONS: [&str; 18] = [
    "pdo_mysql",
    "mysqli",
    "pdo_pgsql",
    "pgsql",
    "pdo_sqlite",
    "sqlite3",
    "pdo_sqlsrv",
    "sqlsrv",
    "redis",
    "mongodb",
    "intl",
    "mbstring",
    "gd",
    "zip",
    "curl",
    "openssl",
    "fileinfo",
    "xdebug",
];

fn php(exe: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(exe);
    // Startup warnings would otherwise be mixed into the answer.
    cmd.args(["-d", "display_startup_errors=0"]).args(args);
    crate::tasks::no_window(&mut cmd);
    let o = cmd.output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The loaded php.ini of a PHP, if any.
pub fn php_ini(exe: &str) -> Option<PathBuf> {
    php(exe, &["-r", "echo php_ini_loaded_file();"])
        .map(PathBuf::from)
        .filter(|p| p.is_file())
}

/// Where a php.ini would go for a PHP that has none (next to php.exe on
/// Windows), and the template to start it from.
pub fn php_ini_template(exe: &str) -> Option<(PathBuf, PathBuf)> {
    let dir = Path::new(&php_binary(exe)?).parent()?.to_path_buf();
    ["php.ini-development", "php.ini-production"]
        .iter()
        .map(|t| dir.join(t))
        .find(|t| t.is_file())
        .map(|t| (dir.join("php.ini"), t))
}

/// The PHP executable's real path (without loading any ini).
fn php_binary(exe: &str) -> Option<String> {
    php(exe, &["-n", "-r", "echo PHP_BINARY;"])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Loaded extensions, lower-case.
pub fn loaded_extensions(exe: &str) -> Vec<String> {
    php(exe, &["-m"])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('[') && !l.contains([':', '=']))
        .map(|l| match l.to_lowercase().replace(' ', "_").as_str() {
            "zend_opcache" => "opcache".to_owned(),
            other => other.to_owned(),
        })
        .collect()
}

/// Whether a PHP also reads extra ini files (Debian / Ubuntu `conf.d`),
/// where extensions are usually enabled instead of php.ini.
pub fn php_scans_ini_dir(exe: &str) -> bool {
    php(exe, &["-r", "echo php_ini_scanned_files() ? 1 : 0;"]).is_some_and(|s| s.trim() == "1")
}

/// The first startup warning a PHP prints (an extension built for
/// another PHP version…), and why, when it is `PHP_INI_SCAN_DIR` pointing
/// into another PHP's folder (Scoop sets it machine-wide).
pub fn startup_warning(exe: &str) -> Option<String> {
    let mut cmd = Command::new(exe);
    cmd.arg("-v");
    crate::tasks::no_window(&mut cmd);
    let o = cmd.output().ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let warning = text
        .lines()
        .find(|l| l.contains("Warning") || l.contains("Fatal"))?
        .trim()
        .to_owned();
    let dir = php_binary(exe).and_then(|b| {
        Path::new(&b)
            .parent()
            .map(|p| p.display().to_string().to_lowercase())
    });
    let scan = std::env::var("PHP_INI_SCAN_DIR").unwrap_or_default();
    let foreign = !scan.trim().is_empty()
        && dir.as_ref().is_some_and(|d| {
            !scan
                .split(if cfg!(windows) { ';' } else { ':' })
                .any(|s| !s.is_empty() && s.to_lowercase().starts_with(d.as_str()))
        });
    Some(if foreign {
        format!(
            "{warning}\n\nPHP_INI_SCAN_DIR is set to {scan}, so this PHP also loads another PHP's ini files and extensions. Clear that environment variable (Scoop sets it) or switch back to that PHP."
        )
    } else {
        warning
    })
}

/// Extension DLLs / .so files this PHP ships with.
pub fn bundled_extensions(exe: &str) -> Vec<String> {
    let Some(dir) = php(exe, &["-r", "echo ini_get('extension_dir');"]) else {
        return Vec::new();
    };
    let mut dir = PathBuf::from(dir.trim());
    if dir.is_relative() {
        if let Some(bin) = php_binary(exe) {
            dir = Path::new(&bin).parent().unwrap_or(Path::new("")).join(dir);
        }
    }
    let mut v: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            let n = n.strip_suffix(".dll").or_else(|| n.strip_suffix(".so"))?;
            Some(n.strip_prefix("php_").unwrap_or(n).to_owned())
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Whether an ini line is `extension=<name>` (any of `name`, `php_name.dll`,
/// `name.so`, quoted), commented out or not. Returns whether it is active.
fn extension_line(line: &str, name: &str) -> Option<bool> {
    let t = line.trim();
    let (active, rest) = match t.strip_prefix(';') {
        Some(r) => (false, r.trim_start()),
        None => (true, t),
    };
    let key = if name == "xdebug" || name == "opcache" {
        "zend_extension"
    } else {
        "extension"
    };
    let (k, v) = rest.split_once('=')?;
    if !k.trim().eq_ignore_ascii_case(key) {
        return None;
    }
    let v = v.trim().trim_matches(['"', '\'']).to_lowercase();
    let file = v.rsplit(['/', '\\']).next().unwrap_or(&v);
    let base = file
        .strip_suffix(".dll")
        .or_else(|| file.strip_suffix(".so"))
        .unwrap_or(file);
    let base = base.strip_prefix("php_").unwrap_or(base);
    (base == name).then_some(active)
}

/// php.ini text with extension `name` turned on or off: uncomments the
/// real `;extension=name` line (not an example inside a comment block),
/// comments active ones, or adds a line. Also sets `extension_dir` on
/// Windows, where a fresh php.ini leaves it commented out. None when
/// turning off an extension php.ini does not enable (it comes from another
/// ini file, e.g. Debian's conf.d).
pub fn set_extension(ini: &str, name: &str, on: bool) -> Option<String> {
    let nl = if ini.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = ini.lines().map(str::to_owned).collect();
    let matches: Vec<(usize, bool)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| extension_line(l, name).map(|a| (i, a)))
        .collect();
    if on {
        // An active line, else the canonical `;extension=x` (no space after
        // the `;`: lines like `;   extension=x` are documentation examples).
        let target = matches
            .iter()
            .find(|(_, a)| *a)
            .or_else(|| {
                matches.iter().find(|(i, _)| {
                    !lines[*i]
                        .trim_start()
                        .trim_start_matches(';')
                        .starts_with(char::is_whitespace)
                })
            })
            .or_else(|| matches.first())
            .map(|(i, _)| *i);
        match target {
            Some(i) => {
                lines[i] = lines[i]
                    .trim()
                    .trim_start_matches(';')
                    .trim_start()
                    .to_owned()
            }
            None => {
                let key = if name == "xdebug" || name == "opcache" {
                    "zend_extension"
                } else {
                    "extension"
                };
                lines.push(format!("{key}={name}"));
            }
        }
        // Duplicates: only one active line.
        for (i, active) in &matches {
            if *active && Some(*i) != target {
                lines[*i] = format!(";{}", lines[*i].trim());
            }
        }
    } else {
        let active: Vec<usize> = matches
            .iter()
            .filter(|(_, a)| *a)
            .map(|(i, _)| *i)
            .collect();
        if active.is_empty() {
            return None;
        }
        for i in active {
            lines[i] = format!(";{}", lines[i].trim());
        }
    }
    if on && cfg!(windows) {
        let has_dir = lines
            .iter()
            .any(|l| l.trim_start().starts_with("extension_dir"));
        if !has_dir {
            if let Some(l) = lines.iter_mut().find(|l| {
                let t = l.trim();
                t.starts_with(';')
                    && t.trim_start_matches(';')
                        .trim_start()
                        .starts_with("extension_dir")
                    && t.contains("\"ext\"")
            }) {
                *l = "extension_dir = \"ext\"".into();
            } else {
                lines.push("extension_dir = \"ext\"".into());
            }
        }
    }
    let mut out = lines.join(nl);
    out.push_str(nl);
    Some(out)
}

/// The command that installs a driver a PHP does not ship with (Linux and
/// macOS packages, or PECL); None on Windows, where it is a DLL to download.
pub fn extension_install(name: &str, php_line: &str, managers: &[Manager]) -> Option<String> {
    extension_install_on(name, php_line, managers, cfg!(windows))
}

fn extension_install_on(
    name: &str,
    php_line: &str,
    managers: &[Manager],
    windows: bool,
) -> Option<String> {
    let pkg = match name {
        "pdo_mysql" | "mysqli" => "mysql",
        "pdo_pgsql" | "pgsql" => "pgsql",
        "pdo_sqlite" | "sqlite3" => "sqlite3",
        "pdo_sqlsrv" | "sqlsrv" if !windows => {
            return Some(format!("sudo pecl install {name}"));
        }
        n => n,
    };
    if windows {
        // Windows extensions are DLLs to download, not packages.
        return None;
    }
    if managers.contains(&Manager::Apt) {
        return Some(format!("sudo apt-get install -y php{php_line}-{pkg}"));
    }
    if managers.contains(&Manager::Dnf) {
        let pkg = match pkg {
            "mysql" => "mysqlnd",
            "sqlite3" => "pdo",
            p => p,
        };
        return Some(format!("sudo dnf install -y php-{pkg}"));
    }
    if managers.contains(&Manager::Pacman) {
        return Some(match pkg {
            "pgsql" => "sudo pacman -S --needed php-pgsql".into(),
            "sqlite3" => "sudo pacman -S --needed php-sqlite".into(),
            "redis" | "xdebug" | "mongodb" | "intl" | "gd" => {
                format!("sudo pacman -S --needed php-{pkg}")
            }
            _ => return None,
        });
    }
    matches!(
        name,
        "redis" | "xdebug" | "mongodb" | "pdo_sqlsrv" | "sqlsrv"
    )
    .then(|| format!("pecl install {name}"))
}

// ------------------------------------------------------------------ shells

/// How the terminal's shell wants arguments quoted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    PowerShell,
    Cmd,
    Sh,
}

impl ShellKind {
    pub fn of(shell: &str) -> Self {
        let s = shell.to_lowercase();
        let name = s.rsplit(['/', '\\']).next().unwrap_or(&s);
        if name.starts_with("cmd") {
            ShellKind::Cmd
        } else if name.starts_with("powershell") || name.starts_with("pwsh") {
            ShellKind::PowerShell
        } else {
            ShellKind::Sh
        }
    }

    /// One literal argument.
    pub fn quote(self, s: &str) -> String {
        match self {
            ShellKind::PowerShell => format!("'{}'", s.replace('\'', "''")),
            ShellKind::Cmd => format!("\"{s}\""),
            ShellKind::Sh => format!("'{}'", s.replace('\'', "'\\''")),
        }
    }

    /// A program path to run (PowerShell needs `&` before a quoted path).
    pub fn program(self, path: &str) -> String {
        if !path.contains([' ', '\'', '$', '`', '&', '(', ')']) {
            return path.to_owned();
        }
        match self {
            ShellKind::PowerShell => format!("& {}", self.quote(path)),
            k => k.quote(path),
        }
    }

    /// `cd <dir>` followed by the separator for the next command.
    pub fn cd_then(self, dir: &Path) -> String {
        let d = dir.display().to_string();
        match self {
            ShellKind::Cmd => format!("cd /d {} & ", self.quote(&d)),
            k => format!("cd {}; ", k.quote(&d)),
        }
    }
}

// ------------------------------------------------- packages (Node, Python, Go)

/// A database driver / client library for Node, Python or Go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Package {
    /// What it is for ("MySQL", "PostgreSQL"…).
    pub label: &'static str,
    /// npm package, pip distribution or Go module path.
    pub name: &'static str,
    /// Python: the module to import to tell whether it is installed.
    pub import: &'static str,
}

const fn pkg(label: &'static str, name: &'static str, import: &'static str) -> Package {
    Package {
        label,
        name,
        import,
    }
}

/// Common drivers per language, databases first.
pub fn common_packages(tool: Tool) -> &'static [Package] {
    const NODE: [Package; 10] = [
        pkg("MySQL / MariaDB", "mysql2", ""),
        pkg("PostgreSQL", "pg", ""),
        pkg("SQLite", "better-sqlite3", ""),
        pkg("SQL Server", "mssql", ""),
        pkg("MongoDB", "mongodb", ""),
        pkg("Redis", "ioredis", ""),
        pkg("ORM: Prisma", "prisma", ""),
        pkg("ORM: Drizzle", "drizzle-orm", ""),
        pkg("Query builder: Knex", "knex", ""),
        pkg("Env files", "dotenv", ""),
    ];
    const PYTHON: [Package; 10] = [
        pkg("MySQL / MariaDB", "PyMySQL", "pymysql"),
        pkg("PostgreSQL", "psycopg[binary]", "psycopg"),
        pkg("SQL Server", "pyodbc", "pyodbc"),
        pkg("Oracle", "oracledb", "oracledb"),
        pkg("MongoDB", "pymongo", "pymongo"),
        pkg("Redis", "redis", "redis"),
        pkg("ORM: SQLAlchemy", "SQLAlchemy", "sqlalchemy"),
        pkg("HTTP: requests", "requests", "requests"),
        pkg("Env files", "python-dotenv", "dotenv"),
        pkg("Tests: pytest", "pytest", "pytest"),
    ];
    const GO: [Package; 9] = [
        pkg("MySQL / MariaDB", "github.com/go-sql-driver/mysql", ""),
        pkg("PostgreSQL", "github.com/jackc/pgx/v5", ""),
        pkg("SQLite (pure Go)", "modernc.org/sqlite", ""),
        pkg("SQL Server", "github.com/microsoft/go-mssqldb", ""),
        pkg("MongoDB", "go.mongodb.org/mongo-driver/v2", ""),
        pkg("Redis", "github.com/redis/go-redis/v9", ""),
        pkg("ORM: GORM", "gorm.io/gorm", ""),
        pkg("SQL helpers: sqlx", "github.com/jmoiron/sqlx", ""),
        pkg("Env files", "github.com/joho/godotenv", ""),
    ];
    match tool {
        Tool::Node => &NODE,
        Tool::Python => &PYTHON,
        Tool::Go => &GO,
        Tool::Php => &[],
    }
}

/// Which of `pkgs` a project already has: package.json dependencies (Node)
/// or go.mod requirements (Go). Python is checked with `python_installed`.
pub fn project_has(tool: Tool, root: &Path, pkgs: &[Package]) -> Vec<bool> {
    match tool {
        Tool::Node => {
            let json: serde_json::Value = std::fs::read_to_string(root.join("package.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            pkgs.iter()
                .map(|p| {
                    ["dependencies", "devDependencies"]
                        .iter()
                        .any(|k| json[k].get(p.name).is_some())
                })
                .collect()
        }
        Tool::Go => {
            let gomod = std::fs::read_to_string(root.join("go.mod")).unwrap_or_default();
            pkgs.iter()
                .map(|p| {
                    gomod
                        .split_whitespace()
                        .any(|w| w == p.name || w.starts_with(&format!("{}/", p.name)))
                })
                .collect()
        }
        _ => vec![false; pkgs.len()],
    }
}

/// Which of `pkgs` the Python interpreter can import (one process).
pub fn python_installed(python: &str, pkgs: &[Package]) -> Vec<bool> {
    let mods: Vec<String> = pkgs.iter().map(|p| format!("'{}'", p.import)).collect();
    let script = format!(
        "import importlib.util as u\nfor m in [{}]: print(1 if u.find_spec(m) else 0)",
        mods.join(",")
    );
    let mut cmd = Command::new(python);
    cmd.args(["-c", &script]);
    crate::tasks::no_window(&mut cmd);
    let out = cmd
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let mut v: Vec<bool> = out.lines().map(|l| l.trim() == "1").collect();
    v.resize(pkgs.len(), false);
    v
}

/// The command adding `pkg` to a project: the project's own package
/// manager (npm / yarn / pnpm / bun), `go get`, or pip for the chosen
/// Python (a project `.venv` wins).
pub fn package_install(
    tool: Tool,
    pkg: &Package,
    root: &Path,
    python: &str,
    shell: &str,
) -> Option<String> {
    let kind = ShellKind::of(shell);
    let q = |s: &str| {
        if s.contains(['[', ' ', '$', '\'', '"']) {
            kind.quote(s)
        } else {
            s.to_owned()
        }
    };
    match tool {
        Tool::Node => Some(match crate::js::package_manager(root) {
            "yarn" => format!("yarn add {}", pkg.name),
            "pnpm" => format!("pnpm add {}", pkg.name),
            "bun" => format!("bun add {}", pkg.name),
            _ => format!("npm install {}", pkg.name),
        }),
        Tool::Go => Some(format!("go get {}@latest", pkg.name)),
        Tool::Python => {
            let venv = if cfg!(windows) {
                root.join(".venv").join("Scripts").join("python.exe")
            } else {
                root.join(".venv").join("bin").join("python")
            };
            let py = if venv.is_file() {
                venv.display().to_string()
            } else {
                python.to_owned()
            };
            let py = kind.program(&py);
            Some(format!("{py} -m pip install {}", q(pkg.name)))
        }
        Tool::Php => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipes_per_manager() {
        let all = [
            Manager::Winget,
            Manager::Scoop,
            Manager::Apt,
            Manager::GoDl,
            Manager::Nvm,
            Manager::Uv,
        ];
        let php = recipes(Tool::Php, "8.2", Some("8.2.27"), &all);
        assert_eq!(
            php[0].commands,
            [
                "winget install --id PHP.PHP.8.2 -e --accept-package-agreements --accept-source-agreements"
            ]
        );
        assert_eq!(php[1].commands[1], "scoop install versions/php82");
        assert_eq!(php[2].manager, Manager::Apt);
        assert!(php[2].commands[2].starts_with("sudo apt-get install -y php8.2-cli"));
        assert_eq!(php.len(), 3);

        let go = recipes(Tool::Go, "1.23", Some("1.23.4"), &all);
        let go: Vec<_> = go
            .into_iter()
            .filter(|r| r.manager == Manager::GoDl)
            .collect();
        assert_eq!(
            go[0].commands,
            [
                "go install golang.org/dl/go1.23.4@latest",
                "go1.23.4 download"
            ]
        );
        assert_eq!(
            go[0].line("pwsh"),
            "go install golang.org/dl/go1.23.4@latest; go1.23.4 download"
        );
        assert_eq!(
            go[0].line("cmd.exe"),
            "go install golang.org/dl/go1.23.4@latest & go1.23.4 download"
        );
        // No full version known: go dl needs one.
        assert!(recipes(Tool::Go, "1.23", None, &[Manager::GoDl]).is_empty());

        let node = recipes(Tool::Node, "22", Some("22.12.0"), &all);
        assert_eq!(node[0].commands, ["nvm install 22.12.0"]);
        let py = recipes(Tool::Python, "3.12", None, &all);
        assert_eq!(
            py.iter().map(|r| r.manager).collect::<Vec<_>>(),
            [Manager::Uv, Manager::Winget, Manager::Scoop, Manager::Apt]
        );
    }

    #[test]
    fn releases_skip_end_of_life() {
        let json = r#"[
            {"cycle":"8.4","latest":"8.4.2","eol":"2028-12-31","lts":false},
            {"cycle":"8.0","latest":"8.0.30","eol":"2023-11-26"},
            {"cycle":"22","latest":"22.12.0","eol":"2027-04-30","lts":"2024-10-29"},
            {"cycle":"23","latest":"23.5.0","eol":"2025-06-01","lts":false},
            {"cycle":"1.23","latest":"1.23.4","eol":false}
        ]"#;
        let r = parse_releases(json, "2024-12-20");
        let lines: Vec<&str> = r.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(lines, ["8.4", "22", "23", "1.23"]);
        assert!(r[1].lts && !r[2].lts);
        assert_eq!(r[3].latest.as_deref(), Some("1.23.4"));
        assert!(today().starts_with("20"));
    }

    #[test]
    fn extensions_toggle_in_php_ini() {
        let ini = ";extension_dir = \"ext\"\r\n;extension=pdo_mysql\r\nextension=curl\r\n;zend_extension=xdebug\r\n";
        let on = set_extension(ini, "pdo_mysql", true).unwrap();
        assert!(on.contains("\r\nextension=pdo_mysql\r\n"), "{on}");
        if cfg!(windows) {
            assert!(on.starts_with("extension_dir = \"ext\"\r\n"), "{on}");
        }
        let off = set_extension(ini, "curl", false).unwrap();
        assert!(off.contains(";extension=curl"));
        let x = set_extension(ini, "xdebug", true).unwrap();
        assert!(x.contains("\r\nzend_extension=xdebug\r\n"));
        // Not in the file: appended.
        let added = set_extension("[PHP]\n", "intl", true).unwrap();
        // Turning off what php.ini does not enable: nothing to do.
        assert!(set_extension(ini, "intl", false).is_none());
        // The documentation example is skipped for the real line.
        let doc = ";   extension=mysqli\n;extension=mysqli\n";
        assert!(
            set_extension(doc, "mysqli", true)
                .unwrap()
                .starts_with(";   extension=mysqli\nextension=mysqli\n")
        );
        assert!(added.contains("\nextension=intl\n"));
        // Old style names are recognised.
        assert_eq!(
            extension_line("extension=php_pdo_pgsql.dll", "pdo_pgsql"),
            Some(true)
        );
        assert_eq!(
            extension_line("; extension = \"/usr/lib/php/redis.so\"", "redis"),
            Some(false)
        );
        assert_eq!(extension_line("extension=pdo_mysql", "mysqli"), None);
    }

    #[test]
    fn driver_packages() {
        assert_eq!(
            extension_install_on("pdo_pgsql", "8.3", &[Manager::Apt], false).as_deref(),
            Some("sudo apt-get install -y php8.3-pgsql")
        );
        // Windows extensions are DLLs, not packages.
        assert_eq!(
            extension_install_on("pdo_pgsql", "8.3", &[Manager::Apt], true),
            None
        );
        assert_eq!(extension_install_on("sqlsrv", "8.3", &[], true), None);
        assert_eq!(
            extension_install_on("mysqli", "8.3", &[Manager::Dnf], false).as_deref(),
            Some("sudo dnf install -y php-mysqlnd")
        );
        assert_eq!(
            extension_install_on("sqlsrv", "8.3", &[Manager::Apt], false).as_deref(),
            Some("sudo pecl install sqlsrv")
        );
    }

    #[test]
    fn packages_per_language() {
        let dir = std::env::temp_dir().join(format!("phorge-pkgs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"dependencies":{"pg":"^8"},"devDependencies":{"prisma":"^6"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("go.mod"),
            "module x\nrequire (\n\tgithub.com/jackc/pgx/v5 v5.7.0\n)\n",
        )
        .unwrap();
        let node = common_packages(Tool::Node);
        let has = project_has(Tool::Node, &dir, node);
        assert_eq!(
            node.iter()
                .zip(&has)
                .filter(|(_, h)| **h)
                .map(|(p, _)| p.name)
                .collect::<Vec<_>>(),
            ["pg", "prisma"]
        );
        let go = common_packages(Tool::Go);
        let has = project_has(Tool::Go, &dir, go);
        assert_eq!(
            go.iter()
                .zip(&has)
                .filter(|(_, h)| **h)
                .map(|(p, _)| p.name)
                .collect::<Vec<_>>(),
            ["github.com/jackc/pgx/v5"]
        );
        assert_eq!(
            package_install(Tool::Node, &node[0], &dir, "python", "pwsh").as_deref(),
            Some("npm install mysql2")
        );
        assert_eq!(
            package_install(Tool::Go, &go[0], &dir, "python", "pwsh").as_deref(),
            Some("go get github.com/go-sql-driver/mysql@latest")
        );
        let py = common_packages(Tool::Python);
        assert_eq!(
            package_install(Tool::Python, &py[1], &dir, "python", "powershell.exe").as_deref(),
            Some("python -m pip install 'psycopg[binary]'")
        );
        let spaced = "C:\\Program Files\\Python\\python.exe";
        assert_eq!(
            package_install(Tool::Python, &py[1], &dir, spaced, "cmd.exe").as_deref(),
            Some("\"C:\\Program Files\\Python\\python.exe\" -m pip install \"psycopg[binary]\"")
        );
        assert_eq!(
            package_install(Tool::Python, &py[1], &dir, spaced, "pwsh").as_deref(),
            Some("& 'C:\\Program Files\\Python\\python.exe' -m pip install 'psycopg[binary]'")
        );
        assert_eq!(
            ShellKind::Sh.cd_then(Path::new("/home/a b")),
            "cd '/home/a b'; "
        );
        std::fs::remove_dir_all(&dir).unwrap();
        // The interpreter running the build has no psycopg necessarily, but
        // the answer has one entry per package.
        assert_eq!(python_installed("python", py).len(), py.len());
    }

    #[test]
    #[ignore = "prints what this machine has (reads endoflife.date)"]
    fn print_machine() {
        let m = available_managers();
        println!("managers: {m:?}");
        for t in Tool::ALL {
            let r = fetch_releases(t);
            println!(
                "{}: {:?}",
                t.name(),
                r.iter()
                    .map(|r| format!("{} {:?} {:?}", r.line, r.latest, r.eol))
                    .collect::<Vec<_>>()
            );
            if let Some(first) = r.first() {
                for rec in recipes(t, &first.line, first.latest.as_deref(), &m) {
                    println!(
                        "   {} -> {}",
                        rec.manager.name(),
                        rec.line("powershell.exe")
                    );
                }
            }
        }
        for exe in [
            "php",
            "C:/Users/MSI/AppData/Local/Microsoft/WinGet/Packages/PHP.PHP.8.4_Microsoft.Winget.Source_8wekyb3d8bbwe/php.exe",
        ] {
            println!(
                "{exe}: ini {:?} template {:?}",
                php_ini(exe),
                php_ini_template(exe)
            );
            println!("  loaded {:?}", loaded_extensions(exe));
            println!("  bundled {:?}", bundled_extensions(exe));
            println!("  warning {:?}", startup_warning(exe));
        }
        println!(
            "python pkgs {:?}",
            python_installed("python", common_packages(Tool::Python))
        );
    }
}
