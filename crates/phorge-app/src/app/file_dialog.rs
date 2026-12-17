//! Native file dialogs. In test builds every dialog answers "cancelled"
//! without opening a window, so headless UI tests never block on — or show —
//! a real dialog.

use std::path::{Path, PathBuf};

pub(crate) struct FileDialog(rfd::FileDialog);

impl FileDialog {
    pub(crate) fn new() -> Self {
        Self(rfd::FileDialog::new())
    }
    pub(crate) fn set_file_name(self, name: impl Into<String>) -> Self {
        Self(self.0.set_file_name(name))
    }
    pub(crate) fn set_title(self, title: impl Into<String>) -> Self {
        Self(self.0.set_title(title))
    }
    pub(crate) fn set_directory<P: AsRef<Path>>(self, dir: P) -> Self {
        Self(self.0.set_directory(dir))
    }
    pub(crate) fn add_filter(self, name: impl Into<String>, ext: &[impl ToString]) -> Self {
        Self(self.0.add_filter(name, ext))
    }
    pub(crate) fn save_file(self) -> Option<PathBuf> {
        if cfg!(test) { None } else { self.0.save_file() }
    }
    pub(crate) fn pick_file(self) -> Option<PathBuf> {
        if cfg!(test) { None } else { self.0.pick_file() }
    }
    pub(crate) fn pick_folder(self) -> Option<PathBuf> {
        if cfg!(test) {
            None
        } else {
            self.0.pick_folder()
        }
    }
}
