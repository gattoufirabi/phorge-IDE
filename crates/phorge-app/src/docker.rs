//! Docker: containers, images, Compose files and Dockerfiles of a project,
//! read through the `docker` CLI. Long-running actions (compose up, build,
//! logs, shells) go to the terminal; quick ones run here.

use std::path::{Path, PathBuf};
use std::process::Command;

use phorge_syntax::ConfigLang;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    /// `running`, `exited`, `created`, `paused`…
    pub state: String,
    /// `Up 3 minutes`, `Exited (0) 2 hours ago`.
    pub status: String,
    pub ports: String,
    /// Compose project and service labels, if started by Compose.
    pub project: String,
    pub service: String,
}

impl Container {
    pub fn running(&self) -> bool {
        self.state == "running"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub repository: String,
    pub tag: String,
    pub id: String,
    pub size: String,
    pub created: String,
}

impl Image {
    /// `repo:tag`, or the id for dangling images.
    pub fn reference(&self) -> String {
        if self.repository == "<none>" {
            self.id.clone()
        } else if self.tag == "<none>" {
            self.repository.clone()
        } else {
            format!("{}:{}", self.repository, self.tag)
        }
    }
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    /// `Docker 27.3.1`, or why Docker cannot be used.
    pub engine: Result<String, String>,
    pub containers: Vec<Container>,
    pub images: Vec<Image>,
}

fn docker(args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("docker");
    cmd.args(args);
    crate::tasks::no_window(&mut cmd);
    let out = cmd
        .output()
        .map_err(|_| "Docker is not installed (no `docker` command).".to_owned())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(explain(&String::from_utf8_lossy(&out.stderr)))
    }
}

/// A short reason from a `docker` error.
fn explain(stderr: &str) -> String {
    let s = stderr.trim();
    if s.contains("dockerDesktopLinuxEngine")
        || s.contains("Is the docker daemon running")
        || s.contains("error during connect")
        || s.contains("Cannot connect to the Docker daemon")
    {
        return "The Docker engine is not running.".into();
    }
    s.lines().next().unwrap_or("docker failed").to_owned()
}

/// Reads the engine version, containers and images (blocking).
pub fn snapshot() -> Snapshot {
    let engine = docker(&["version", "--format", "{{.Server.Version}}"])
        .map(|v| format!("Docker {}", v.trim()));
    if engine.is_err() {
        return Snapshot {
            engine,
            containers: Vec::new(),
            images: Vec::new(),
        };
    }
    let containers = docker(&[
        "ps",
        "-a",
        "--format",
        "{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.State}}\t{{.Status}}\t{{.Ports}}\t{{.Label \"com.docker.compose.project\"}}\t{{.Label \"com.docker.compose.service\"}}",
    ])
    .map(|t| parse_containers(&t))
    .unwrap_or_default();
    let images = docker(&[
        "images",
        "--format",
        "{{.Repository}}\t{{.Tag}}\t{{.ID}}\t{{.Size}}\t{{.CreatedSince}}",
    ])
    .map(|t| parse_images(&t))
    .unwrap_or_default();
    Snapshot {
        engine,
        containers,
        images,
    }
}

pub fn parse_containers(text: &str) -> Vec<Container> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 6).then(|| Container {
                id: f[0].into(),
                name: f[1].into(),
                image: f[2].into(),
                state: f[3].into(),
                status: f[4].into(),
                ports: f[5].into(),
                project: f.get(6).copied().unwrap_or_default().into(),
                service: f.get(7).copied().unwrap_or_default().into(),
            })
        })
        .collect()
}

pub fn parse_images(text: &str) -> Vec<Image> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 5).then(|| Image {
                repository: f[0].into(),
                tag: f[1].into(),
                id: f[2].into(),
                size: f[3].into(),
                created: f[4].into(),
            })
        })
        .collect()
}

/// A quick container or image action; returns an error message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quick {
    Start(String),
    Stop(String),
    Restart(String),
    RemoveContainer(String),
    RemoveImage(String),
}

impl Quick {
    pub fn run(&self) -> Result<(), String> {
        let args: Vec<&str> = match self {
            Self::Start(id) => vec!["start", id],
            Self::Stop(id) => vec!["stop", id],
            Self::Restart(id) => vec!["restart", id],
            Self::RemoveContainer(id) => vec!["rm", "-f", id],
            Self::RemoveImage(id) => vec!["rmi", id],
        };
        docker(&args).map(|_| ())
    }

    pub fn label(&self) -> String {
        match self {
            Self::Start(n) => format!("Started {n}"),
            Self::Stop(n) => format!("Stopped {n}"),
            Self::Restart(n) => format!("Restarted {n}"),
            Self::RemoveContainer(n) => format!("Removed container {n}"),
            Self::RemoveImage(n) => format!("Removed image {n}"),
        }
    }
}

/// Compose files and Dockerfiles in the project (root and two levels down,
/// skipping dependency folders).
pub fn project_files(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut compose, mut dockerfiles) = (Vec::new(), Vec::new());
    walk(root, 0, &mut |p| {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if ConfigLang::is_compose_file(&name) {
            compose.push(p.to_path_buf());
        } else if ConfigLang::from_file_name(&name) == Some(ConfigLang::Dockerfile) {
            dockerfiles.push(p.to_path_buf());
        }
    });
    compose.sort();
    dockerfiles.sort();
    (compose, dockerfiles)
}

fn walk(dir: &Path, depth: usize, f: &mut dyn FnMut(&Path)) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            let skip = name.as_deref().is_some_and(|n| {
                n.starts_with('.')
                    || matches!(n, "vendor" | "node_modules" | "target" | "dist" | "build")
            });
            if depth < 2 && !skip {
                walk(&p, depth + 1, f);
            }
        } else {
            f(&p);
        }
    }
}

/// Service names of a Compose file: the keys right under `services:`.
pub fn compose_services(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_services = false;
    let mut indent: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let lead = line.len() - trimmed.len();
        if lead == 0 {
            in_services = trimmed.trim_end() == "services:";
            indent = None;
            continue;
        }
        if !in_services {
            continue;
        }
        let level = *indent.get_or_insert(lead);
        if lead == level
            && let Some(key) = trimmed.strip_suffix(':').or_else(|| {
                trimmed
                    .split_once(": ")
                    .map(|(k, _)| k)
                    .or_else(|| trimmed.split_once(':').map(|(k, _)| k))
            })
        {
            let key = key.trim().trim_matches(['"', '\'']);
            if !key.is_empty() {
                out.push(key.to_owned());
            }
        }
    }
    out
}

/// The Compose project name Docker gives a file: its folder, lowercased,
/// keeping only `a-z0-9_-` (unless `name:` sets one).
pub fn compose_project(file: &Path, text: &str) -> String {
    if let Some(name) = text
        .lines()
        .find_map(|l| l.strip_prefix("name:"))
        .map(|n| n.trim().trim_matches(['"', '\'']))
        .filter(|n| !n.is_empty())
    {
        return name.to_owned();
    }
    file.parent()
        .and_then(Path::file_name)
        .map(|n| {
            n.to_string_lossy()
                .to_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                .collect()
        })
        .unwrap_or_default()
}

/// An image name for a Dockerfile: `<folder>` or `<folder>-<suffix>` for
/// `Dockerfile.<suffix>` / `<suffix>.Dockerfile`.
pub fn image_name(dockerfile: &Path, root: &Path) -> String {
    let folder = dockerfile
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(root);
    let base: String = folder
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| "app".into())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = dockerfile
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let suffix = name
        .strip_prefix("dockerfile.")
        .or_else(|| name.strip_suffix(".dockerfile"))
        .unwrap_or("");
    if suffix.is_empty() {
        base
    } else {
        format!("{base}-{suffix}")
    }
}

/// Common Compose keys, offered as completions in Compose files.
pub const COMPOSE_KEYS: [&str; 30] = [
    "services",
    "volumes",
    "networks",
    "configs",
    "secrets",
    "image",
    "build",
    "context",
    "dockerfile",
    "command",
    "entrypoint",
    "environment",
    "env_file",
    "ports",
    "expose",
    "depends_on",
    "restart",
    "healthcheck",
    "working_dir",
    "user",
    "labels",
    "container_name",
    "profiles",
    "extra_hosts",
    "deploy",
    "logging",
    "platform",
    "condition",
    "target",
    "args",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_tables() {
        let c = parse_containers(
            "abc\tweb-1\tnginx:1.27\trunning\tUp 3 minutes\t0.0.0.0:8080->80/tcp\tshop\tweb\n\
             def\told\tphp:8.3\texited\tExited (0) 2 hours ago\t\t\t\n",
        );
        assert_eq!(c.len(), 2);
        assert!(c[0].running());
        assert_eq!(c[0].service, "web");
        assert!(!c[1].running());
        let i = parse_images(
            "nginx\t1.27\tsha1\t190MB\t2 weeks ago\n<none>\t<none>\tsha2\t1MB\t1 day ago\n",
        );
        assert_eq!(i[0].reference(), "nginx:1.27");
        assert_eq!(i[1].reference(), "sha2");
    }

    #[test]
    fn reads_compose_services_and_project() {
        let yaml = "name: \"shop\"\nservices:\n  # the app\n  app:\n    image: php\n    ports:\n      - 80:80\n  db:\n    image: mysql\nvolumes:\n  data:\n";
        assert_eq!(compose_services(yaml), ["app", "db"]);
        assert_eq!(compose_project(Path::new("x/compose.yaml"), yaml), "shop");
        assert_eq!(
            compose_project(Path::new("/w/My App/compose.yaml"), "services: {}\n"),
            "myapp"
        );
    }

    #[test]
    fn names_images_after_folder_and_suffix() {
        let root = Path::new("/w/shop");
        assert_eq!(image_name(&root.join("Dockerfile"), root), "shop");
        assert_eq!(
            image_name(&root.join("docker/Dockerfile.worker"), root),
            "docker-worker"
        );
        assert_eq!(image_name(&root.join("api.Dockerfile"), root), "shop-api");
    }

    #[test]
    fn explains_a_stopped_engine() {
        assert_eq!(
            explain(
                "error during connect: Get \"http://%2F%2F.%2Fpipe%2FdockerDesktopLinuxEngine/v1.47/version\""
            ),
            "The Docker engine is not running."
        );
    }

    /// End to end against a running copy of `examples/demo-project`
    /// (`docker compose up -d --build` in the folder named by
    /// `PHORGE_DOCKER_DEMO`): the panel snapshot, quick actions, the
    /// Compose interpreter and the database bridge run in the container.
    #[test]
    #[ignore]
    fn live_demo_stack() {
        let Ok(dir) = std::env::var("PHORGE_DOCKER_DEMO") else {
            return;
        };
        let root = std::path::PathBuf::from(dir);
        let snap = snapshot();
        assert!(snap.engine.is_ok(), "{:?}", snap.engine);
        let text = std::fs::read_to_string(root.join("compose.yaml")).unwrap();
        let project = compose_project(&root.join("compose.yaml"), &text);
        let ours: Vec<&Container> = snap
            .containers
            .iter()
            .filter(|c| c.project == project)
            .collect();
        let mut services: Vec<&str> = ours.iter().map(|c| c.service.as_str()).collect();
        services.sort_unstable();
        assert_eq!(services, ["app", "db", "web"], "{ours:?}");
        assert!(ours.iter().all(|c| c.running()), "{ours:?}");
        let web = ours.iter().find(|c| c.service == "web").unwrap();
        assert!(web.ports.contains("8080"), "{}", web.ports);

        // Quick actions: stop, then start the web container.
        Quick::Stop(web.id.clone()).run().unwrap();
        assert!(
            !snapshot()
                .containers
                .iter()
                .any(|c| c.id == web.id && c.running())
        );
        Quick::Start(web.id.clone()).run().unwrap();
        assert!(
            snapshot()
                .containers
                .iter()
                .any(|c| c.id == web.id && c.running())
        );

        // PHP through the Compose interpreter, with paths mapped.
        let interp = crate::interpreter::Interp::from_settings(
            &phorge_config::InterpreterSettings {
                kind: "docker-compose".into(),
                service: "app".into(),
                remote_root: "/var/www/html".into(),
                ..Default::default()
            },
            Some(&root),
        );
        let out = interp
            .command(
                "php",
                &["-r".into(), "echo PHP_VERSION, ' ', getcwd();".into()],
                &root.join("src"),
                &[],
                "php",
            )
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.starts_with("8.3.") && out.ends_with("/var/www/html/src"),
            "{out}"
        );

        // The database bridge in the container reaches MySQL as `db`.
        let conn = phorge_config::DbConnection {
            name: "demo".into(),
            driver: "mysql".into(),
            host: "db".into(),
            database: "demo".into(),
            user: "root".into(),
            password: "secret".into(),
            via_interpreter: true,
            ..Default::default()
        };
        let conn = crate::database::resolve(&conn, Some(&root), &interp);
        let q = |sql: &str| crate::database::call("php", &conn, "query", sql, 10);
        // MySQL takes a while to accept connections after a fresh start.
        let mut ready = q("select 1");
        for _ in 0..60 {
            if ready.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
            ready = q("select 1");
        }
        ready.unwrap();
        q("drop table if exists phorge_probe").unwrap();
        q("create table phorge_probe (id int primary key, name varchar(20))").unwrap();
        q("insert into phorge_probe values (1, 'Ada'), (2, 'Linus')").unwrap();
        let r =
            crate::database::parse_query(&q("select name from phorge_probe order by id").unwrap());
        assert_eq!(
            r.rows,
            vec![vec![Some("Ada".into())], vec![Some("Linus".into())]]
        );
        let tables = crate::database::parse_tables(
            &crate::database::call("php", &conn, "schema", "", 0).unwrap(),
        );
        assert!(
            tables
                .iter()
                .any(|t| t.name == "phorge_probe" && t.columns.len() == 2)
        );
        q("drop table phorge_probe").unwrap();
    }
}
