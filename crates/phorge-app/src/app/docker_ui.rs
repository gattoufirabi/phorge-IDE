//! The Docker tool window: Compose files and their services, containers,
//! images and Dockerfiles. Compose, builds, logs and shells run in the
//! terminal so their output stays visible.

use std::path::{Path, PathBuf};

use egui::{Color32, RichText, ScrollArea, Ui};

use super::PhorgeApp;
use crate::docker::{self, Quick, Snapshot};
use crate::panels::BottomTab;

#[derive(Default)]
pub(super) struct DockerState {
    snapshot: Option<Snapshot>,
    loading: bool,
    /// Compose files and Dockerfiles of the open project, and its root.
    files: Option<(PathBuf, Vec<PathBuf>, Vec<PathBuf>)>,
    /// A remove waiting for a second click.
    confirm: Option<Quick>,
    filter: String,
}

pub enum DockerEvent {
    Snapshot(Snapshot),
    Done(Result<String, String>),
}

const GREEN: Color32 = Color32::from_rgb(0x5f, 0xb0, 0x5f);

impl PhorgeApp {
    pub(super) fn docker_refresh(&mut self) {
        if self.docker.loading {
            return;
        }
        self.docker.loading = true;
        self.docker.files = None;
        let tx = self.tasks_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::tasks::TaskEvent::Docker(DockerEvent::Snapshot(
                docker::snapshot(),
            )));
        });
    }

    pub(super) fn on_docker(&mut self, ev: DockerEvent) {
        match ev {
            DockerEvent::Snapshot(s) => {
                self.docker.loading = false;
                self.docker.snapshot = Some(s);
            }
            DockerEvent::Done(r) => {
                match r {
                    Ok(m) => self.notify(m),
                    Err(e) => self.notify(format!("Docker: {e}")),
                }
                self.docker_refresh();
            }
        }
    }

    fn docker_quick(&mut self, q: Quick) {
        let tx = self.tasks_tx.clone();
        std::thread::spawn(move || {
            let r = q.run().map(|()| q.label());
            let _ = tx.send(crate::tasks::TaskEvent::Docker(DockerEvent::Done(r)));
        });
    }

    fn project_root(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|p| p.root.clone())
    }

    fn docker_files(&mut self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let Some(root) = self.project_root() else {
            return (Vec::new(), Vec::new());
        };
        if self.docker.files.as_ref().is_none_or(|(r, ..)| *r != root) {
            let (c, d) = docker::project_files(&root);
            self.docker.files = Some((root, c, d));
        }
        let (_, c, d) = self.docker.files.clone().unwrap_or_default();
        (c, d)
    }

    fn quote(&self, s: &str) -> String {
        let shell = crate::terminal::default_shell(&self.settings.terminal.shell);
        crate::installers::ShellKind::of(&shell).quote(s)
    }

    /// `docker compose -f <file> <args>` in the file's folder.
    pub(super) fn compose(&mut self, file: &Path, args: &str) {
        let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let line = format!("docker compose -f {} {args}", self.quote(&name));
        self.run_in_terminal(line, dir);
    }

    /// `docker build` for a Dockerfile, tagged after its folder.
    pub(super) fn docker_build(&mut self, file: &Path) {
        let root = self.project_root().unwrap_or_default();
        let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        let tag = docker::image_name(file, &root);
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let line = format!("docker build -t {tag} -f {} .", self.quote(&name));
        self.run_in_terminal(line, dir);
    }

    fn docker_terminal(&mut self, line: String) {
        let cwd = self.project_root().unwrap_or_default();
        self.run_in_terminal(line, cwd);
    }

    /// The compose file of the active document or the project's first one.
    pub(super) fn current_compose_file(&mut self) -> Option<PathBuf> {
        let active = self
            .docs
            .get(self.active)
            .and_then(|d| d.doc.path.clone())
            .filter(|p| {
                p.file_name().is_some_and(|n| {
                    phorge_syntax::ConfigLang::is_compose_file(&n.to_string_lossy())
                })
            });
        active.or_else(|| self.docker_files().0.into_iter().next())
    }

    /// The active Dockerfile or the project's first one.
    pub(super) fn current_dockerfile(&mut self) -> Option<PathBuf> {
        let active = self
            .docs
            .get(self.active)
            .and_then(|d| d.doc.path.clone())
            .filter(|p| {
                p.file_name().is_some_and(|n| {
                    phorge_syntax::ConfigLang::from_file_name(&n.to_string_lossy())
                        == Some(phorge_syntax::ConfigLang::Dockerfile)
                })
            });
        active.or_else(|| self.docker_files().1.into_iter().next())
    }

    /// Runs a `docker.*` command; false if the id is not one.
    pub(super) fn docker_command(&mut self, id: &str) -> bool {
        match id {
            "view.docker" => {
                self.settings.ui.show_bottom_panel = true;
                self.bottom_tab = BottomTab::Docker;
            }
            "docker.refresh" => self.docker_refresh(),
            "docker.compose_up"
            | "docker.compose_down"
            | "docker.compose_logs"
            | "docker.compose_build" => match self.current_compose_file() {
                Some(f) => {
                    let args = match id {
                        "docker.compose_up" => "up -d",
                        "docker.compose_down" => "down",
                        "docker.compose_build" => "build",
                        _ => "logs -f --tail 200",
                    };
                    self.compose(&f, args);
                }
                None => self.notify("No Compose file in this project.".into()),
            },
            "docker.build" => match self.current_dockerfile() {
                Some(f) => self.docker_build(&f),
                None => self.notify("No Dockerfile in this project.".into()),
            },
            _ => return false,
        }
        true
    }

    pub(super) fn docker_tab(&mut self, ui: &mut Ui) {
        if self.docker.snapshot.is_none() && !self.docker.loading {
            self.docker_refresh();
        }
        let (compose_files, dockerfiles) = self.docker_files();
        let snap = self.docker.snapshot.clone();
        let mut quick: Option<Quick> = None;
        let mut term: Option<String> = None;
        let mut compose: Option<(PathBuf, String)> = None;
        let mut build: Option<PathBuf> = None;
        let mut open: Option<PathBuf> = None;

        ui.horizontal(|ui| {
            match snap.as_ref().map(|s| &s.engine) {
                Some(Ok(v)) => {
                    ui.label(RichText::new(format!("● {v}")).color(GREEN));
                }
                Some(Err(e)) => {
                    ui.colored_label(ui.visuals().warn_fg_color, e);
                    if let Some(exe) = docker_desktop()
                        && ui.button("Start Docker Desktop").clicked()
                    {
                        let _ = std::process::Command::new(exe).spawn();
                    }
                }
                None => {
                    ui.weak("Checking Docker…");
                }
            }
            if self.docker.loading {
                ui.spinner();
            }
            if ui.button("⟳").on_hover_text("Refresh").clicked() {
                self.docker.files = None;
                self.docker_refresh();
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.docker.filter)
                    .hint_text("Filter")
                    .desired_width(140.0),
            );
        });
        ui.separator();
        let filter = self.docker.filter.to_lowercase();
        let shown = |s: &str| filter.is_empty() || s.to_lowercase().contains(&filter);
        let root = self.project_root().unwrap_or_default();
        let rel = |p: &Path| {
            p.strip_prefix(&root)
                .unwrap_or(p)
                .display()
                .to_string()
                .replace('\\', "/")
        };
        let containers = snap
            .as_ref()
            .map(|s| s.containers.clone())
            .unwrap_or_default();

        ScrollArea::vertical()
            .id_salt("docker")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // ----- Compose -----
                egui::CollapsingHeader::new(RichText::new("Compose").strong())
                    .default_open(true)
                    .show(ui, |ui| {
                        if compose_files.is_empty() {
                            ui.weak("No compose.yaml / docker-compose.yml in this project.");
                        }
                        for f in &compose_files {
                            let text = std::fs::read_to_string(f).unwrap_or_default();
                            let project = docker::compose_project(f, &text);
                            ui.horizontal(|ui| {
                                if ui.link(rel(f)).clicked() {
                                    open = Some(f.clone());
                                }
                                for (label, args, tip) in [
                                    ("▶ Up", "up -d", "docker compose up -d"),
                                    ("■ Down", "down", "docker compose down"),
                                    ("⟳ Restart", "restart", "docker compose restart"),
                                    ("🔨 Build", "build", "docker compose build"),
                                    ("⬇ Pull", "pull", "docker compose pull"),
                                    ("📜 Logs", "logs -f --tail 200", "docker compose logs -f"),
                                ] {
                                    if ui.small_button(label).on_hover_text(tip).clicked() {
                                        compose = Some((f.clone(), args.to_owned()));
                                    }
                                }
                            });
                            for svc in docker::compose_services(&text) {
                                let c = containers
                                    .iter()
                                    .find(|c| c.project == project && c.service == svc);
                                ui.horizontal(|ui| {
                                    ui.add_space(16.0);
                                    let (dot, color) = match c {
                                        Some(c) if c.running() => ("●", GREEN),
                                        Some(_) => ("●", ui.visuals().weak_text_color()),
                                        None => ("○", ui.visuals().weak_text_color()),
                                    };
                                    ui.label(RichText::new(dot).color(color));
                                    ui.label(RichText::new(&svc).monospace());
                                    if let Some(c) = c {
                                        ui.weak(&c.status);
                                        if !c.ports.is_empty() {
                                            ui.weak(short_ports(&c.ports));
                                        }
                                    }
                                    let running = c.is_some_and(docker::Container::running);
                                    if running {
                                        if ui.small_button("■").on_hover_text("Stop").clicked() {
                                            compose = Some((f.clone(), format!("stop {svc}")));
                                        }
                                        if ui.small_button("Shell").clicked() {
                                            compose = Some((f.clone(), format!("exec {svc} sh")));
                                        }
                                    } else if ui.small_button("▶").on_hover_text("Up").clicked() {
                                        compose = Some((f.clone(), format!("up -d {svc}")));
                                    }
                                    if ui.small_button("Logs").clicked() {
                                        compose =
                                            Some((f.clone(), format!("logs -f --tail 200 {svc}")));
                                    }
                                });
                            }
                        }
                    });

                // ----- Dockerfiles -----
                egui::CollapsingHeader::new(RichText::new("Dockerfiles").strong())
                    .default_open(true)
                    .show(ui, |ui| {
                        if dockerfiles.is_empty() {
                            ui.weak("No Dockerfile in this project.");
                        }
                        for f in &dockerfiles {
                            ui.horizontal(|ui| {
                                if ui.link(rel(f)).clicked() {
                                    open = Some(f.clone());
                                }
                                let tag = docker::image_name(f, &root);
                                if ui
                                    .small_button("🔨 Build")
                                    .on_hover_text(format!("docker build -t {tag}"))
                                    .clicked()
                                {
                                    build = Some(f.clone());
                                }
                            });
                        }
                    });

                let Some(snap) = snap.as_ref().filter(|s| s.engine.is_ok()) else {
                    return;
                };

                // ----- Containers -----
                egui::CollapsingHeader::new(
                    RichText::new(format!("Containers ({})", snap.containers.len())).strong(),
                )
                .default_open(true)
                .show(ui, |ui| {
                    egui::Grid::new("docker-containers")
                        .striped(true)
                        .num_columns(5)
                        .show(ui, |ui| {
                            for c in snap
                                .containers
                                .iter()
                                .filter(|c| shown(&c.name) || shown(&c.image))
                            {
                                let color = if c.running() {
                                    GREEN
                                } else {
                                    ui.visuals().weak_text_color()
                                };
                                ui.label(RichText::new("●").color(color));
                                ui.label(RichText::new(&c.name).monospace());
                                ui.weak(&c.image);
                                ui.weak(format!("{}  {}", c.status, short_ports(&c.ports)));
                                ui.horizontal(|ui| {
                                    if c.running() {
                                        if ui.small_button("■").on_hover_text("Stop").clicked() {
                                            quick = Some(Quick::Stop(c.name.clone()));
                                        }
                                        if ui.small_button("⟳").on_hover_text("Restart").clicked()
                                        {
                                            quick = Some(Quick::Restart(c.name.clone()));
                                        }
                                        if ui.small_button("Shell").clicked() {
                                            term = Some(format!("docker exec -it {} sh", c.name));
                                        }
                                    } else if ui.small_button("▶").on_hover_text("Start").clicked()
                                    {
                                        quick = Some(Quick::Start(c.name.clone()));
                                    }
                                    if ui.small_button("Logs").clicked() {
                                        term =
                                            Some(format!("docker logs -f --tail 200 {}", c.name));
                                    }
                                    let rm = Quick::RemoveContainer(c.name.clone());
                                    if self.docker.confirm.as_ref() == Some(&rm) {
                                        if ui
                                            .small_button(
                                                RichText::new("Confirm remove")
                                                    .color(ui.visuals().error_fg_color),
                                            )
                                            .clicked()
                                        {
                                            quick = Some(rm);
                                        }
                                    } else if ui.small_button("🗑").on_hover_text("Remove").clicked()
                                    {
                                        self.docker.confirm = Some(rm);
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });

                // ----- Images -----
                egui::CollapsingHeader::new(
                    RichText::new(format!("Images ({})", snap.images.len())).strong(),
                )
                .default_open(false)
                .show(ui, |ui| {
                    egui::Grid::new("docker-images")
                        .striped(true)
                        .num_columns(4)
                        .show(ui, |ui| {
                            for i in snap.images.iter().filter(|i| shown(&i.reference())) {
                                ui.label(RichText::new(i.reference()).monospace());
                                ui.weak(&i.size);
                                ui.weak(&i.created);
                                ui.horizontal(|ui| {
                                    if ui
                                        .small_button("▶ Run")
                                        .on_hover_text("docker run --rm -it")
                                        .clicked()
                                    {
                                        term =
                                            Some(format!("docker run --rm -it {}", i.reference()));
                                    }
                                    let rm = Quick::RemoveImage(i.reference());
                                    if self.docker.confirm.as_ref() == Some(&rm) {
                                        if ui
                                            .small_button(
                                                RichText::new("Confirm remove")
                                                    .color(ui.visuals().error_fg_color),
                                            )
                                            .clicked()
                                        {
                                            quick = Some(rm);
                                        }
                                    } else if ui.small_button("🗑").on_hover_text("Remove").clicked()
                                    {
                                        self.docker.confirm = Some(rm);
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
            });

        if let Some(q) = quick {
            self.docker.confirm = None;
            self.docker_quick(q);
        }
        if let Some(line) = term {
            self.docker_terminal(line);
        }
        if let Some((f, args)) = compose {
            self.compose(&f, &args);
        }
        if let Some(f) = build {
            self.docker_build(&f);
        }
        if let Some(f) = open {
            self.open_file(&f);
        }
    }
}

/// `0.0.0.0:8080->80/tcp, [::]:8080->80/tcp` → `8080→80`.
fn short_ports(ports: &str) -> String {
    let mut seen = Vec::new();
    for p in ports.split(", ") {
        let Some((host, cont)) = p.split_once("->") else {
            continue;
        };
        let host = host.rsplit(':').next().unwrap_or(host);
        let cont = cont.split('/').next().unwrap_or(cont);
        let s = format!("{host}→{cont}");
        if !seen.contains(&s) {
            seen.push(s);
        }
    }
    seen.join(" ")
}

/// Docker Desktop's executable, when installed (Windows).
fn docker_desktop() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let base = std::env::var_os("ProgramFiles").map(PathBuf::from)?;
    let exe = base
        .join("Docker")
        .join("Docker")
        .join("Docker Desktop.exe");
    exe.is_file().then_some(exe)
}

#[cfg(test)]
mod tests {
    #[test]
    fn shortens_port_lists() {
        assert_eq!(
            super::short_ports("0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, 9000/tcp"),
            "8080→80"
        );
    }
}
