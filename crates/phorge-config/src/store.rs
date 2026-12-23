use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use directories::ProjectDirs;

use crate::{Settings, Theme, builtin_themes};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("no configuration directory available on this system")]
    NoConfigDir,
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("cannot serialise settings: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Owns the config directory layout:
///
/// ```text
/// <config>/settings.toml   user settings (only overrides are required)
/// <config>/themes/*.toml   extra themes
/// <data>/state.toml        app state such as the last project (not user-facing)
/// ```
#[derive(Debug, Clone)]
pub struct ConfigStore {
    config_dir: PathBuf,
    data_dir: PathBuf,
    loaded_mtime: Option<SystemTime>,
}

impl ConfigStore {
    /// The platform config folders, or `$PHORGE_CONFIG_DIR/{config,data}`
    /// when that is set (portable installs, tests).
    pub fn new() -> Result<Self, ConfigError> {
        if let Some(dir) = std::env::var_os("PHORGE_CONFIG_DIR").filter(|d| !d.is_empty()) {
            let dir = PathBuf::from(dir);
            return Ok(Self::at(&dir.join("config"), &dir.join("data")));
        }
        let dirs = ProjectDirs::from("dev", "phorge", "Phorge").ok_or(ConfigError::NoConfigDir)?;
        Ok(Self::at(dirs.config_dir(), dirs.data_dir()))
    }

    /// A store rooted elsewhere (tests, portable installs).
    pub fn at(config_dir: &Path, data_dir: &Path) -> Self {
        Self {
            config_dir: config_dir.into(),
            data_dir: data_dir.into(),
            loaded_mtime: None,
        }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.toml")
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.config_dir.join("themes")
    }

    /// User live templates (see [`crate::templates`]).
    pub fn templates_path(&self) -> PathBuf {
        self.config_dir.join("templates.toml")
    }

    /// Local history: earlier versions of edited files.
    pub fn history_dir(&self) -> PathBuf {
        self.data_dir.join("history")
    }

    /// Files that link AI assistants to the running IDE.
    pub fn ai_dir(&self) -> PathBuf {
        self.data_dir.join("ai")
    }

    /// Downloaded updates of Phorge.
    pub fn updates_dir(&self) -> PathBuf {
        self.data_dir.join("updates")
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.config_dir.join("plugins")
    }

    /// Loads settings, creating a documented default file on first run.
    pub fn load_settings(&mut self) -> Result<Settings, ConfigError> {
        let path = self.settings_path();
        if !path.exists() {
            self.write_default_files()?;
        }
        let text = read(&path)?;
        self.loaded_mtime = mtime(&path);
        toml::from_str(&text).map_err(|e| ConfigError::Parse {
            path,
            source: Box::new(e),
        })
    }

    pub fn save_settings(&mut self, settings: &Settings) -> Result<(), ConfigError> {
        let path = self.settings_path();
        let body = toml::to_string_pretty(settings)?;
        write(&path, &format!("{HEADER}\n{body}"))?;
        self.loaded_mtime = mtime(&path);
        Ok(())
    }

    /// True when settings.toml changed on disk since the last load/save.
    pub fn settings_changed_on_disk(&self) -> bool {
        mtime(&self.settings_path()) != self.loaded_mtime
    }

    /// Built-in themes followed by user themes; user themes with the same
    /// name replace built-ins. Broken theme files are reported, not fatal.
    pub fn load_themes(&self) -> (Vec<Theme>, Vec<String>) {
        let mut themes = builtin_themes();
        let mut errors = Vec::new();
        let Ok(entries) = fs::read_dir(self.themes_dir()) else {
            return (themes, errors);
        };
        for path in entries.flatten().map(|e| e.path()) {
            if path.extension().is_none_or(|e| e != "toml") {
                continue;
            }
            let parsed = read(&path).and_then(|t| {
                toml::from_str::<Theme>(&t).map_err(|e| ConfigError::Parse {
                    path: path.clone(),
                    source: Box::new(e),
                })
            });
            match parsed {
                Ok(theme) => {
                    themes.retain(|t| t.name != theme.name);
                    themes.push(theme);
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        (themes, errors)
    }

    pub fn load_state(&self) -> toml::Table {
        read(&self.data_dir.join("state.toml"))
            .ok()
            .and_then(|t| t.parse().ok())
            .unwrap_or_default()
    }

    pub fn save_state(&self, state: &toml::Table) -> Result<(), ConfigError> {
        write(&self.data_dir.join("state.toml"), &state.to_string())
    }

    fn write_default_files(&mut self) -> Result<(), ConfigError> {
        self.save_settings(&Settings::default())?;
        // Ship one theme as a starting point for customisation.
        let example = builtin_themes().remove(0);
        let mut example = example;
        example.name = "My Theme".into();
        let body = toml::to_string_pretty(&example)?;
        write(
            &self.themes_dir().join("my-theme.toml"),
            &format!(
                "# Copy and edit me, then set `theme = \"My Theme\"` in settings.toml.\n{body}"
            ),
        )
    }
}

const HEADER: &str = "\
# Phorge settings. Changes are applied live when the file is saved.
# Every key is optional: delete what you do not want to override.
# Key bindings: add a [keymap] table, e.g.  \"palette.open\" = \"Ctrl+Shift+A\"
";

/// One theme file (themes folder or a plugin's).
pub fn load_theme_file(path: &Path) -> Result<Theme, String> {
    let text = read(path).map_err(|e| e.to_string())?;
    toml::from_str::<Theme>(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn read(path: &Path) -> Result<String, ConfigError> {
    fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.into(),
        source,
    })
}

fn write(path: &Path, text: &str) -> Result<(), ConfigError> {
    let io = |source| ConfigError::Io {
        path: path.into(),
        source,
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io)?;
    }
    fs::write(path, text).map_err(io)
}

fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_creates_files_and_partial_settings_parse() {
        let base = std::env::temp_dir().join(format!("phorge-cfg-{}", std::process::id()));
        let mut store = ConfigStore::at(&base.join("cfg"), &base.join("data"));
        let s = store.load_settings().unwrap();
        assert_eq!(s, Settings::default());
        let (themes, errors) = store.load_themes();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(themes.iter().any(|t| t.name == "My Theme"));

        fs::write(
            store.settings_path(),
            "theme = \"Midnight\"\n[editor]\nfont_size = 16.0\n",
        )
        .unwrap();
        let s = store.load_settings().unwrap();
        assert_eq!(
            (s.theme.as_str(), s.editor.font_size, s.editor.tab_size),
            ("Midnight", 16.0, 4)
        );

        fs::write(store.settings_path(), "[editor]\nfont_sise = 1\n").unwrap();
        assert!(matches!(
            store.load_settings(),
            Err(ConfigError::Parse { .. })
        ));
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn colors_round_trip() {
        let c: crate::Color = "#1e1f2280".parse().unwrap();
        assert_eq!(c.to_string(), "#1e1f2280");
        assert!("1e1f22".parse::<crate::Color>().is_err());
    }
}
