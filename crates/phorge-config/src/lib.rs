//! User configuration: settings, themes and key bindings, all stored as
//! human-editable TOML in the platform config directory and hot-reloaded.

mod keymap;
pub mod plugins;
mod settings;
mod store;
pub mod templates;
mod theme;

pub use keymap::{Keymap, Shortcut, default_keymap};
pub use plugins::{
    Detect, FileIconRule, FolderIconRule, FrameworkDef, IconPack, IconStyle, LanguageDef, PanelDef,
    Plugin, PluginCommand, PluginInput, PluginManifest, PluginOutput, RouteField, RouteSource,
    SaveHook, glob_match, load_icon_pack, load_plugins,
};
pub use settings::{
    AiSettings, AppSettings, Assistant, DatabaseSettings, DbConnection, DebugSettings,
    DeployServer, DeploySettings, EditorSettings, InterpreterSettings, LanguageServer, LspSettings,
    McpServerSettings, PanelSide, PathMapping, PhpSettings, PluginSettings, ProjectSettings,
    RunConfiguration, RunSettings, Settings, TerminalSettings, ToolchainSettings, UiSettings,
};
pub use store::{ConfigError, ConfigStore, load_theme_file};
pub use templates::{Template, builtin_templates, extend_templates, load_templates};
pub use theme::{Color, Theme, UiColors, builtin_themes};
