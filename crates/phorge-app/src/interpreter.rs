//! Where PHP runs: on this machine, in a Docker (Compose) container, or on
//! a server over SSH. Commands built here translate project paths to the
//! interpreter's view and back.

use std::path::{Path, PathBuf};
use std::process::Command;

use phorge_config::InterpreterSettings;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Local,
    /// `docker compose exec <service>`.
    Compose(String),
    /// `docker exec <container>`.
    Docker(String),
    /// `ssh <host>`.
    Ssh(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Interp {
    pub kind: Kind,
    /// The project root on this machine.
    pub local_root: PathBuf,
    /// The project root inside the container / on the server.
    pub remote_root: String,
    /// PHP inside the container / on the server.
    pub php: String,
}

impl Interp {
    pub fn from_settings(s: &InterpreterSettings, root: Option<&Path>) -> Self {
        let kind = match s.kind.as_str() {
            "docker-compose" if !s.service.trim().is_empty() => {
                Kind::Compose(s.service.trim().to_owned())
            }
            "docker" if !s.container.trim().is_empty() => {
                Kind::Docker(s.container.trim().to_owned())
            }
            "ssh" if !s.host.trim().is_empty() => Kind::Ssh(s.host.trim().to_owned()),
            _ => Kind::Local,
        };
        Self {
            kind,
            local_root: root.map(Path::to_path_buf).unwrap_or_default(),
            remote_root: s.remote_root.trim().trim_end_matches('/').to_owned(),
            php: if s.php.trim().is_empty() {
                "php".into()
            } else {
                s.php.trim().to_owned()
            },
        }
    }

    pub fn is_local(&self) -> bool {
        self.kind == Kind::Local
    }

    pub fn label(&self) -> String {
        match &self.kind {
            Kind::Local => "local".into(),
            Kind::Compose(s) => format!("docker compose: {s}"),
            Kind::Docker(c) => format!("docker: {c}"),
            Kind::Ssh(h) => format!("ssh: {h}"),
        }
    }

    /// A local path under the project as the interpreter sees it.
    pub fn to_remote(&self, p: &Path) -> Option<String> {
        if self.is_local() {
            return None;
        }
        let rest = p.strip_prefix(&self.local_root).ok()?;
        let parts: Vec<String> = rest
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        Some(if parts.is_empty() {
            self.remote_root.clone()
        } else {
            format!("{}/{}", self.remote_root, parts.join("/"))
        })
    }

    /// An interpreter path (from tool output) as a local path.
    pub fn to_local(&self, p: &str) -> PathBuf {
        if !self.is_local()
            && let Some(rest) = p
                .strip_prefix(&self.remote_root)
                .filter(|r| r.is_empty() || r.starts_with('/'))
        {
            let mut local = self.local_root.clone();
            for part in rest.split('/').filter(|s| !s.is_empty()) {
                local.push(part);
            }
            return local;
        }
        PathBuf::from(p)
    }

    /// Maps an argument: a project path, or `--opt=<project path>`.
    pub fn map_arg(&self, a: &str) -> String {
        if self.is_local() {
            return a.to_owned();
        }
        if let Some(r) = self.to_remote(Path::new(a)) {
            return r;
        }
        if let Some((opt, val)) = a.split_once('=')
            && let Some(r) = self.to_remote(Path::new(val))
        {
            return format!("{opt}={r}");
        }
        a.to_owned()
    }

    /// Where tool reports go: a temp folder locally, else a folder in the
    /// project (shared with the container through the bind mount).
    pub fn report_dir(&self) -> PathBuf {
        if self.is_local() {
            std::env::temp_dir()
        } else {
            let d = self.local_root.join(".phorge");
            let _ = std::fs::create_dir_all(&d);
            // Keep it out of version control.
            let ignore = d.join(".gitignore");
            if !ignore.exists() {
                let _ = std::fs::write(ignore, "*\n");
            }
            d
        }
    }

    /// The program name to run: the local PHP executable becomes the
    /// interpreter's PHP.
    fn program<'a>(&'a self, program: &'a str, local_php: &str) -> &'a str {
        if !self.is_local() && (program == local_php || program == "php") {
            &self.php
        } else {
            program
        }
    }

    /// Builds the command that runs `program args` in `cwd` with `env`.
    pub fn command(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
        local_php: &str,
    ) -> Command {
        let prog = self.program(program, local_php).to_owned();
        let args: Vec<String> = args.iter().map(|a| self.map_arg(a)).collect();
        let rcwd = self
            .to_remote(cwd)
            .unwrap_or_else(|| self.remote_root.clone());
        match &self.kind {
            Kind::Local => {
                let mut c = Command::new(program);
                crate::toolchains::isolate_php_ini(&mut c, program);
                c.args(&args).current_dir(cwd).envs(env.iter().cloned());
                c
            }
            Kind::Compose(service) | Kind::Docker(service) => {
                let mut c = Command::new("docker");
                if matches!(self.kind, Kind::Compose(_)) {
                    c.args(["compose", "exec", "-T"]);
                } else {
                    c.args(["exec", "-i"]);
                }
                for (k, v) in env {
                    c.arg("-e").arg(format!("{k}={v}"));
                }
                c.args(["-w", &rcwd]).arg(service).arg(&prog).args(&args);
                // docker compose finds the compose file from here.
                c.current_dir(&self.local_root);
                c
            }
            Kind::Ssh(host) => {
                let mut line = format!("cd {} &&", sh_quote(&rcwd));
                for (k, v) in env {
                    line.push_str(&format!(" {k}={}", sh_quote(v)));
                }
                line.push(' ');
                line.push_str(&sh_quote(&prog));
                for a in &args {
                    line.push(' ');
                    line.push_str(&sh_quote(a));
                }
                let mut c = Command::new("ssh");
                c.args(["-o", "BatchMode=yes"]).arg(host).arg(line);
                c.current_dir(&self.local_root);
                c
            }
        }
    }
}

fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(c: &Command) -> Vec<String> {
        c.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn wraps_and_maps_paths() {
        let root = if cfg!(windows) {
            PathBuf::from(r"C:\work\shop")
        } else {
            PathBuf::from("/work/shop")
        };
        let s = InterpreterSettings {
            kind: "docker-compose".into(),
            service: "app".into(),
            remote_root: "/var/www/html/".into(),
            php: String::new(),
            ..InterpreterSettings::default()
        };
        let i = Interp::from_settings(&s, Some(&root));
        let script = root.join("vendor").join("bin").join("phpunit");
        let report = format!(
            "--log-junit={}",
            root.join(".phorge").join("j.xml").display()
        );
        let c = i.command(
            "C:/php/php.exe",
            &[
                script.display().to_string(),
                report,
                "--colors=never".into(),
            ],
            &root,
            &[("XDEBUG_MODE".into(), "coverage".into())],
            "C:/php/php.exe",
        );
        assert_eq!(c.get_program(), "docker");
        assert_eq!(
            args(&c),
            vec![
                "compose",
                "exec",
                "-T",
                "-e",
                "XDEBUG_MODE=coverage",
                "-w",
                "/var/www/html",
                "app",
                "php",
                "/var/www/html/vendor/bin/phpunit",
                "--log-junit=/var/www/html/.phorge/j.xml",
                "--colors=never"
            ]
        );
        assert_eq!(
            i.to_local("/var/www/html/tests/UserTest.php"),
            root.join("tests").join("UserTest.php")
        );
        assert_eq!(
            i.to_local("/usr/lib/x.php"),
            PathBuf::from("/usr/lib/x.php")
        );

        let s = InterpreterSettings {
            kind: "ssh".into(),
            host: "dev@box".into(),
            remote_root: "/srv/app".into(),
            ..InterpreterSettings::default()
        };
        let i = Interp::from_settings(&s, Some(&root));
        let c = i.command(
            "php",
            &["artisan".into(), "route:list".into()],
            &root.join("sub"),
            &[("A".into(), "x y".into())],
            "php",
        );
        assert_eq!(
            args(&c),
            vec![
                "-o",
                "BatchMode=yes",
                "dev@box",
                "cd /srv/app/sub && A='x y' php artisan route:list"
            ]
        );

        // An incomplete setting falls back to local.
        let i = Interp::from_settings(
            &InterpreterSettings {
                kind: "docker".into(),
                ..InterpreterSettings::default()
            },
            Some(&root),
        );
        assert!(i.is_local());
        assert_eq!(
            i.command("php", &["-v".into()], &root, &[], "php")
                .get_program(),
            "php"
        );
    }
}
