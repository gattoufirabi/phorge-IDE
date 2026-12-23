//! The "Update Phorge" window: download, verify, then install on restart.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::Context;

use super::PhorgeApp;
use crate::tasks::TaskEvent;
use crate::updates::{self, Method};

#[derive(Default)]
pub(super) enum Step {
    #[default]
    Offer,
    Downloading {
        file: PathBuf,
        cancel: Arc<AtomicBool>,
    },
    Ready(PathBuf),
    Failed(String),
}

#[derive(Default)]
pub(super) struct Updater {
    pub(super) open: bool,
    pub(super) step: Step,
    pub(super) method: Option<Method>,
    /// Install once Phorge has closed.
    pub(super) on_exit: bool,
}

impl PhorgeApp {
    pub(super) fn open_updater(&mut self) {
        if matches!(self.updater.step, Step::Offer) {
            self.updater.method = updates::method();
        }
        self.updater.open = true;
    }

    pub(super) fn update_window(&mut self, ctx: &Context) {
        if !self.updater.open {
            return;
        }
        let Some(release) = self.update.clone() else {
            return;
        };
        let installable = self
            .updater
            .method
            .as_ref()
            .and_then(|m| release.installable(m));
        let (mut open, mut later) = (true, false);
        let (mut download, mut restart) = (false, false);
        egui::Window::new("Update Phorge")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(format!(
                    "Phorge {} is available. This is version {}.",
                    release.version, self.version
                ));
                ui.hyperlink_to("What's new", &release.page);
                ui.add_space(8.0);
                match &self.updater.step {
                    Step::Offer | Step::Failed(_) => {
                        if let Step::Failed(e) = &self.updater.step {
                            ui.colored_label(ui.visuals().error_fg_color, format!("Failed: {e}"));
                            ui.add_space(4.0);
                        }
                        if installable.is_none() {
                            ui.weak(
                                "This copy of Phorge cannot update itself: download the new \
                                 version and replace it.",
                            );
                        }
                        ui.horizontal(|ui| {
                            if let Some(d) = installable {
                                let size = d.size as f64 / 1_048_576.0;
                                download = ui.button(format!("Download ({size:.1} MB)")).clicked();
                            }
                            if ui.button("Open in the browser").clicked() {
                                let url =
                                    release.download.as_ref().map_or(&release.page, |d| &d.url);
                                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                            }
                            later = ui.button("Later").clicked();
                        });
                    }
                    Step::Downloading { file, cancel } => {
                        let got = std::fs::metadata(file).map_or(0, |m| m.len());
                        let all = installable.map_or(0, |d| d.size).max(1);
                        ui.add(
                            egui::ProgressBar::new((got as f32 / all as f32).min(1.0))
                                .show_percentage(),
                        );
                        if ui.button("Cancel").clicked() {
                            cancel.store(true, Ordering::Relaxed);
                        }
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(200));
                    }
                    Step::Ready(_) => {
                        ui.label("Downloaded, and its checksum is right.");
                        ui.weak(
                            "Phorge closes, installs the new version and opens again. Save \
                             your work in its other windows first: they may close too. The system \
                             may ask for your permission.",
                        );
                        ui.horizontal(|ui| {
                            restart = ui.button("Restart and update").clicked();
                            later = ui.button("Later").clicked();
                        });
                    }
                }
            });
        let sha = installable.cloned();
        if let (true, Some(d)) = (download, sha) {
            let file = self.store.updates_dir().join(format!(
                "phorge-update-{}{}",
                std::process::id(),
                if cfg!(windows) { "-setup.exe" } else { "" }
            ));
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, ctx) = (self.tasks_tx.clone(), ctx.clone());
            let (to, stop) = (file.clone(), cancel.clone());
            std::thread::spawn(move || {
                let done = updates::fetch(&d, &to, &stop).map(|()| to);
                let _ = tx.send(TaskEvent::UpdateReady(done));
                ctx.request_repaint();
            });
            self.updater.step = Step::Downloading { file, cancel };
        }
        if restart {
            self.updater.on_exit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.updater.open = open && !later;
    }

    pub(super) fn on_update_ready(&mut self, done: Result<PathBuf, String>) {
        self.updater.step = match done {
            Ok(file) => {
                self.updater.open = true;
                Step::Ready(file)
            }
            Err(e) if e == "cancelled" => Step::Offer,
            Err(e) => Step::Failed(e),
        };
    }

    /// Called last, when Phorge closes.
    pub(super) fn install_update(&self) {
        if let Step::Downloading { cancel, .. } = &self.updater.step {
            cancel.store(true, Ordering::Relaxed);
        }
        if !self.updater.on_exit {
            return;
        }
        let (Step::Ready(file), Some(method), Some(release)) =
            (&self.updater.step, &self.updater.method, &self.update)
        else {
            return;
        };
        let sha = release
            .installable(method)
            .and_then(|d| d.sha256.as_deref());
        if let Err(e) = updates::install(method, file, sha.unwrap_or_default()) {
            log::error!("update: {e}");
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Phorge was not updated")
                .set_description(e)
                .show();
        }
    }
}
