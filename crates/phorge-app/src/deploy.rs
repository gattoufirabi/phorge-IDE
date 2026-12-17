//! Deployment over SSH: upload / download files, compare with the server's
//! copy and sync the whole project (tar piped through `ssh`). Uses the
//! system's `ssh`, `scp` and `tar`; login must be key-based (BatchMode).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use phorge_config::DeployServer;

/// The server for a project: its own servers first, then global ones.
pub fn server_for<'a>(
    servers: &'a [DeployServer],
    root: Option<&Path>,
) -> Option<&'a DeployServer> {
    let own = |s: &&DeployServer| {
        !s.project.is_empty() && root.is_some_and(|r| same_dir(Path::new(&s.project), r))
    };
    servers
        .iter()
        .filter(|s| !s.host.trim().is_empty())
        .find(own)
        .or_else(|| {
            servers
                .iter()
                .find(|s| s.project.is_empty() && !s.host.trim().is_empty())
        })
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

/// `/`-separated path of `file` inside `root`.
pub fn relative(root: &Path, file: &Path) -> Option<String> {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let rel = canon(file)
        .strip_prefix(canon(root))
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    (!rel.is_empty()).then_some(rel)
}

pub fn remote_file(s: &DeployServer, rel: &str) -> String {
    format!("{}/{rel}", s.remote_path.trim_end_matches('/'))
}

/// Whether an exclude pattern covers `rel`: the same path, a folder above
/// it, or (for single names) any path segment.
pub fn excluded(s: &DeployServer, rel: &str) -> bool {
    s.excludes
        .iter()
        .map(|e| e.trim().trim_matches('/'))
        .any(|e| {
            !e.is_empty()
                && (rel == e
                    || rel.starts_with(&format!("{e}/"))
                    || (!e.contains('/') && rel.split('/').any(|seg| seg == e)))
        })
}

fn ssh_opts(s: &DeployServer, port_flag: &str) -> Vec<String> {
    let mut v: Vec<String> = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15"]
        .map(str::to_owned)
        .to_vec();
    if s.port != 0 {
        v.push(port_flag.into());
        v.push(s.port.to_string());
    }
    v.extend(key_and_extra_opts(s));
    v
}

/// `-i <key> -o IdentitiesOnly=yes` and the user's extra options.
fn key_and_extra_opts(s: &DeployServer) -> Vec<String> {
    let mut v = Vec::new();
    let key = s.identity_file.trim();
    if !key.is_empty() {
        v.extend([
            "-i".into(),
            key.to_owned(),
            "-o".into(),
            "IdentitiesOnly=yes".into(),
        ]);
    }
    v.extend(s.ssh_options.split_whitespace().map(str::to_owned));
    v
}

/// Single-quotes for the remote POSIX shell.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn run(mut cmd: Command) -> Result<String, String> {
    crate::tasks::no_window(&mut cmd);
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {:?}: {e}", cmd.get_program()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.trim().lines().last().unwrap_or("failed").to_owned())
    }
}

fn ssh(s: &DeployServer, remote_cmd: &str) -> Result<String, String> {
    let mut cmd = Command::new("ssh");
    cmd.args(ssh_opts(s, "-p"))
        .arg(s.host.trim())
        .arg(remote_cmd);
    run(cmd)
}

fn scp(s: &DeployServer, from: &str, to: &str) -> Result<String, String> {
    let mut cmd = Command::new("scp");
    cmd.args(ssh_opts(s, "-P")).arg("-q").arg(from).arg(to);
    run(cmd)
}

fn remote_spec(s: &DeployServer, path: &str) -> String {
    format!("{}:{path}", s.host.trim())
}

/// Uploads one file (creating its folder on the server).
pub fn upload(s: &DeployServer, local: &Path, rel: &str) -> Result<String, String> {
    if excluded(s, rel) {
        return Err(format!("{rel} is excluded from deployment"));
    }
    let remote = remote_file(s, rel);
    if let Some((dir, _)) = remote.rsplit_once('/')
        && !dir.is_empty()
    {
        ssh(s, &format!("mkdir -p {}", sh_quote(dir)))?;
    }
    scp(s, &local.display().to_string(), &remote_spec(s, &remote))?;
    Ok(format!("Uploaded {rel} to {}", s.name))
}

/// Downloads one file over `dest`.
pub fn download(s: &DeployServer, rel: &str, dest: &Path) -> Result<String, String> {
    let tmp = temp_copy_path(dest);
    scp(
        s,
        &remote_spec(s, &remote_file(s, rel)),
        &tmp.display().to_string(),
    )?;
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
    Ok(format!("Downloaded {rel} from {}", s.name))
}

fn temp_copy_path(near: &Path) -> PathBuf {
    let name = near
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    near.with_file_name(format!(".{name}.phorge-download"))
}

/// A unified diff from the server's copy to the local file.
pub fn compare(s: &DeployServer, local: &Path, rel: &str) -> Result<String, String> {
    let dir = std::env::temp_dir().join("phorge-remote");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = rel.replace('/', "_");
    let remote_copy = dir.join(&name);
    scp(
        s,
        &remote_spec(s, &remote_file(s, rel)),
        &remote_copy.display().to_string(),
    )?;
    let mut cmd = Command::new("git");
    cmd.args([
        "diff",
        "--no-index",
        "--src-prefix=remote/",
        "--dst-prefix=local/",
        "--",
    ])
    .arg(&remote_copy)
    .arg(local);
    crate::tasks::no_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("cannot run git: {e}"))?;
    let _ = std::fs::remove_file(&remote_copy);
    // `git diff --no-index` exits 1 when the files differ.
    match out.status.code() {
        Some(0) => Ok(format!("{rel} is the same on {}.", s.name)),
        Some(1) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        _ => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
    }
}

/// `tar` to pack the project: Windows' own bsdtar when present (Git's GNU
/// tar misreads `C:` paths).
pub(crate) fn tar_program() -> PathBuf {
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot")
    {
        let p = PathBuf::from(root).join("System32").join("tar.exe");
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("tar")
}

pub fn tar_args(s: &DeployServer) -> Vec<String> {
    let mut args = vec!["-czf".to_owned(), "-".into()];
    for e in s.excludes.iter().map(|e| e.trim().trim_matches('/')) {
        if !e.is_empty() {
            args.push(format!("--exclude={e}"));
        }
    }
    args.push(".".into());
    args
}

/// Uploads the whole project: `tar | ssh "tar -x"` (no shell, so binary
/// data is never mangled).
pub fn upload_project(s: &DeployServer, root: &Path) -> Result<String, String> {
    let mut tar = Command::new(tar_program());
    tar.args(tar_args(s))
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::tasks::no_window(&mut tar);
    let mut tar = tar.spawn().map_err(|e| format!("cannot run tar: {e}"))?;
    let out = tar.stdout.take().ok_or("no tar output")?;
    let dir = sh_quote(s.remote_path.trim_end_matches('/'));
    let mut ssh = Command::new("ssh");
    ssh.args(ssh_opts(s, "-p"))
        .arg(s.host.trim())
        .arg(format!("mkdir -p {dir} && tar -xzf - -C {dir}"))
        .stdin(Stdio::from(out))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::tasks::no_window(&mut ssh);
    let ssh_out = ssh.output().map_err(|e| format!("cannot run ssh: {e}"))?;
    let tar_out = tar.wait_with_output().map_err(|e| e.to_string())?;
    if !tar_out.status.success() {
        return Err(format!(
            "tar: {}",
            String::from_utf8_lossy(&tar_out.stderr).trim()
        ));
    }
    if !ssh_out.status.success() {
        let e = String::from_utf8_lossy(&ssh_out.stderr);
        return Err(e.trim().lines().last().unwrap_or("ssh failed").to_owned());
    }
    Ok(format!(
        "Uploaded the project to {}:{}",
        s.name, s.remote_path
    ))
}

/// A terminal line opening a shell in the remote folder.
pub fn shell_line(s: &DeployServer, quote: impl Fn(&str) -> String) -> String {
    let port = if s.port != 0 {
        format!(" -p {}", s.port)
    } else {
        String::new()
    };
    let remote = format!(
        "cd {} && exec $SHELL -l",
        sh_quote(s.remote_path.trim_end_matches('/'))
    );
    let opts: String = key_and_extra_opts(s)
        .iter()
        .map(|o| format!(" {}", quote(o)))
        .collect();
    format!("ssh -t{port}{opts} {} {}", s.host.trim(), quote(&remote))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> DeployServer {
        DeployServer {
            host: "deploy@example.test".into(),
            remote_path: "/srv/app/".into(),
            ..DeployServer::default()
        }
    }

    #[test]
    fn excludes_paths_folders_and_names() {
        let s = server();
        assert!(excluded(&s, ".git/config"));
        assert!(excluded(&s, "packages/a/node_modules/x.js"));
        assert!(excluded(&s, ".env"));
        assert!(!excluded(&s, "src/env.php"));
        assert!(!excluded(&s, "public/index.php"));
        assert_eq!(
            remote_file(&s, "public/index.php"),
            "/srv/app/public/index.php"
        );
    }

    #[test]
    fn picks_the_project_server_first() {
        let root = std::env::temp_dir();
        let global = DeployServer {
            name: "global".into(),
            ..server()
        };
        let own = DeployServer {
            name: "own".into(),
            project: root.display().to_string(),
            ..server()
        };
        let all = [global.clone(), own];
        assert_eq!(
            server_for(&all, Some(&root)).map(|s| s.name.as_str()),
            Some("own")
        );
        assert_eq!(
            server_for(&all, Some(Path::new("/elsewhere"))).map(|s| s.name.as_str()),
            Some("global")
        );
        assert!(server_for(&[DeployServer::default()], None).is_none());
    }

    #[test]
    fn builds_commands() {
        let s = DeployServer {
            port: 2222,
            ..server()
        };
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert!(tar_args(&s).contains(&"--exclude=node_modules".to_owned()));
        assert_eq!(
            shell_line(&s, |x| format!("\"{x}\"")),
            "ssh -t -p 2222 deploy@example.test \"cd '/srv/app' && exec $SHELL -l\""
        );
        let k = DeployServer {
            identity_file: "C:/keys/deploy".into(),
            ssh_options: " -o ProxyJump=bastion ".into(),
            ..s
        };
        let opts = ssh_opts(&k, "-P");
        assert_eq!(
            &opts[4..],
            [
                "-P",
                "2222",
                "-i",
                "C:/keys/deploy",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "ProxyJump=bastion"
            ]
        );
        assert!(shell_line(&k, str::to_owned).starts_with(
            "ssh -t -p 2222 -i C:/keys/deploy -o IdentitiesOnly=yes -o ProxyJump=bastion deploy@"
        ));
    }

    /// End to end against a real SSH server. `PHORGE_SSH_TEST` holds
    /// `user@host port key-file known-hosts-file remote-dir`.
    #[test]
    #[ignore]
    fn live_ssh_server() {
        let Ok(spec) = std::env::var("PHORGE_SSH_TEST") else {
            return;
        };
        let f: Vec<&str> = spec.split_whitespace().collect();
        let s = DeployServer {
            name: "live".into(),
            host: f[0].into(),
            port: f[1].parse().unwrap(),
            identity_file: f[2].into(),
            ssh_options: format!(
                "-o UserKnownHostsFile={} -o StrictHostKeyChecking=accept-new",
                f[3]
            ),
            remote_path: f[4].into(),
            ..DeployServer::default()
        };
        let root = std::env::temp_dir().join(format!("phorge-live-ssh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["src/Http", "vendor/pkg", "node_modules/x"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("src/Http/Home.php"), "<?php\necho 'v1';\n").unwrap();
        std::fs::write(root.join("vendor/pkg/a.php"), "x").unwrap();
        std::fs::write(root.join("node_modules/x/i.js"), "x").unwrap();
        std::fs::write(root.join(".env"), "SECRET=1").unwrap();
        std::fs::write(root.join("it's here.txt"), "quoted").unwrap();
        ssh(
            &s,
            &format!("rm -rf {0} && mkdir -p {0}", sh_quote(&s.remote_path)),
        )
        .unwrap();

        // Whole project: excludes stay home.
        upload_project(&s, &root).unwrap();
        let listing = ssh(
            &s,
            &format!("cd {} && find . -type f | sort", sh_quote(&s.remote_path)),
        )
        .unwrap();
        assert_eq!(
            listing.trim(),
            "./it's here.txt\n./src/Http/Home.php",
            "{listing}"
        );

        // One file: unchanged, then edited locally and compared.
        let home = root.join("src/Http/Home.php");
        assert!(
            compare(&s, &home, "src/Http/Home.php")
                .unwrap()
                .contains("is the same")
        );
        std::fs::write(&home, "<?php\necho 'v2';\n").unwrap();
        let diff = compare(&s, &home, "src/Http/Home.php").unwrap();
        assert!(
            diff.contains("-echo 'v1';") && diff.contains("+echo 'v2';"),
            "{diff}"
        );
        upload(&s, &home, "src/Http/Home.php").unwrap();
        assert!(
            compare(&s, &home, "src/Http/Home.php")
                .unwrap()
                .contains("is the same")
        );

        // New nested folder is created on upload; excluded files refuse.
        let deep = root.join("src/New/Deep.php");
        std::fs::create_dir_all(deep.parent().unwrap()).unwrap();
        std::fs::write(&deep, "<?php // deep").unwrap();
        upload(&s, &deep, "src/New/Deep.php").unwrap();
        assert!(upload(&s, &root.join(".env"), ".env").is_err());

        // Download replaces the local copy with the server's.
        ssh(
            &s,
            &format!(
                "echo server > {}/src/New/Deep.php",
                sh_quote(&s.remote_path)
            ),
        )
        .unwrap();
        download(&s, "src/New/Deep.php", &deep).unwrap();
        assert_eq!(std::fs::read_to_string(&deep).unwrap().trim(), "server");
        assert!(!root.join("src/New/.Deep.php.phorge-download").exists());

        ssh(&s, &format!("rm -rf {}", sh_quote(&s.remote_path))).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Packs a project the way upload_project does and checks the excludes.
    #[test]
    fn tar_skips_excluded_folders() {
        let dir = std::env::temp_dir().join(format!("phorge-tar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        std::fs::write(dir.join("src/a.php"), "<?php").unwrap();
        std::fs::write(dir.join("node_modules/x/i.js"), "x").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        let Ok(out) = Command::new(tar_program())
            .args(tar_args(&server()))
            .current_dir(&dir)
            .output()
        else {
            return; // no tar here
        };
        assert!(out.status.success());
        let archive = dir.with_extension("tgz");
        std::fs::write(&archive, &out.stdout).unwrap();
        let list = Command::new(tar_program())
            .arg("-tzf")
            .arg(&archive)
            .output()
            .unwrap();
        let list = String::from_utf8_lossy(&list.stdout);
        assert!(list.contains("src/a.php"), "{list}");
        assert!(!list.contains("node_modules"), "{list}");
        assert!(!list.contains(".env"), "{list}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&archive);
    }
}
