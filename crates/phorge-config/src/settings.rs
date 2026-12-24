use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Every field has a default, so a user file only needs the keys it changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Name of the active theme (built-in or a file in `themes/`).
    pub theme: String,
    pub editor: EditorSettings,
    pub ui: UiSettings,
    pub php: PhpSettings,
    pub lsp: LspSettings,
    pub project: ProjectSettings,
    pub terminal: TerminalSettings,
    pub debug: DebugSettings,
    pub run: RunSettings,
    pub database: DatabaseSettings,
    /// Python and Go executables (PHP's is `php.executable`).
    pub toolchains: ToolchainSettings,
    pub interpreter: InterpreterSettings,
    /// Servers to upload the project to over SSH.
    pub deploy: DeploySettings,
    pub plugins: PluginSettings,
    /// The AI assistant: accounts, models and MCP servers.
    pub ai: AiSettings,
    /// Overrides of the default key bindings: command id -> shortcut,
    /// e.g. `"palette.open" = "Ctrl+Shift+A"`. An empty string unbinds.
    pub keymap: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "Phorge Dark".into(),
            editor: EditorSettings::default(),
            ui: UiSettings::default(),
            php: PhpSettings::default(),
            lsp: LspSettings::default(),
            project: ProjectSettings::default(),
            terminal: TerminalSettings::default(),
            debug: DebugSettings::default(),
            run: RunSettings::default(),
            database: DatabaseSettings::default(),
            toolchains: ToolchainSettings::default(),
            interpreter: InterpreterSettings::default(),
            deploy: DeploySettings::default(),
            plugins: PluginSettings::default(),
            ai: AiSettings::default(),
            keymap: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditorSettings {
    pub font_size: f32,
    pub tab_size: usize,
    pub insert_spaces: bool,
    pub line_numbers: bool,
    pub highlight_current_line: bool,
    pub word_wrap: bool,
    pub auto_close_brackets: bool,
    pub trim_trailing_whitespace_on_save: bool,
    pub ensure_final_newline_on_save: bool,
    /// Reformat PHP files through the language server before saving.
    pub format_on_save: bool,
    /// Parameter names / types from the language server, shown inline.
    pub inlay_hints: bool,
    /// Column at which to draw a vertical guide (0 = off). PSR-12 suggests 120.
    pub ruler_column: usize,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            font_size: 14.0,
            tab_size: 4,
            insert_spaces: true,
            line_numbers: true,
            highlight_current_line: true,
            word_wrap: false,
            auto_close_brackets: true,
            trim_trailing_whitespace_on_save: true,
            ensure_final_newline_on_save: true,
            format_on_save: false,
            inlay_hints: true,
            ruler_column: 120,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelSide {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiSettings {
    /// Global zoom factor of the whole interface.
    pub scale: f32,
    pub font_size: f32,
    pub show_project_panel: bool,
    pub project_panel_side: PanelSide,
    pub project_panel_width: f32,
    pub show_structure_panel: bool,
    pub structure_panel_side: PanelSide,
    pub structure_panel_width: f32,
    pub show_ai_panel: bool,
    pub ai_panel_width: f32,
    pub show_bottom_panel: bool,
    /// Old fixed height in points; kept so existing settings files load.
    pub bottom_panel_height: f32,
    /// Height the bottom tool window opens at, as a share of the window
    /// (0.25 = a quarter). Dragging resizes it until it is closed again.
    pub bottom_panel_ratio: f32,
    pub show_status_bar: bool,
    pub show_menu_bar: bool,
    /// The old layout: a full menu bar and a row of panel tabs, instead of
    /// the compact toolbar and the tool-window stripe.
    pub classic_layout: bool,
    /// Corner radius of widgets, in points (0 = square, flat look).
    pub corner_radius: u8,
    /// Restore the previously opened project at startup.
    pub reopen_last_project: bool,
    /// Where another project opens: "ask", "current" or "new" (window).
    pub open_project_in: String,
    /// File icons: the name of a plugin's icon pack; empty: built-in.
    pub icon_pack: String,
    /// The main menus behind a ☰ button instead of a menu bar on top.
    pub compact_menu: bool,
    /// Ask GitHub for a newer Phorge release at startup.
    pub check_updates: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            scale: 1.0,
            font_size: 13.0,
            show_project_panel: true,
            project_panel_side: PanelSide::Left,
            project_panel_width: 260.0,
            show_structure_panel: true,
            show_ai_panel: false,
            ai_panel_width: 440.0,
            structure_panel_side: PanelSide::Right,
            structure_panel_width: 220.0,
            show_bottom_panel: true,
            bottom_panel_height: 180.0,
            bottom_panel_ratio: 0.25,
            show_status_bar: true,
            show_menu_bar: true,
            classic_layout: false,
            corner_radius: 4,
            reopen_last_project: true,
            open_project_in: "ask".into(),
            icon_pack: String::new(),
            compact_menu: false,
            check_updates: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalSettings {
    /// Shell command with arguments; empty = PowerShell on Windows, $SHELL elsewhere.
    pub shell: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DebugSettings {
    /// Port Phorge listens on for Xdebug (xdebug.client_port).
    pub port: u16,
    /// Server path prefix -> local folder (relative to the project), for
    /// Docker, Vagrant or remote servers.
    pub path_mappings: Vec<PathMapping>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PathMapping {
    pub remote: String,
    pub local: String,
}

impl Default for DebugSettings {
    fn default() -> Self {
        Self {
            port: 9003,
            path_mappings: Vec::new(),
        }
    }
}

/// Where PHP, tests, Composer and console commands run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InterpreterSettings {
    /// "local", "docker-compose", "docker" or "ssh".
    pub kind: String,
    /// Docker Compose service name.
    pub service: String,
    /// Docker container name or id.
    pub container: String,
    /// SSH destination, e.g. `deploy@dev.example.com`.
    pub host: String,
    /// The project root inside the container or on the server.
    pub remote_root: String,
    /// PHP inside the container or on the server.
    pub php: String,
}

impl Default for InterpreterSettings {
    fn default() -> Self {
        Self {
            kind: "local".into(),
            service: String::new(),
            container: String::new(),
            host: String::new(),
            remote_root: "/var/www/html".into(),
            php: "php".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeploySettings {
    pub servers: Vec<DeployServer>,
}

/// A remote copy of a project, reached with `ssh` / `scp` (key-based login).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeployServer {
    pub name: String,
    /// The local project folder it mirrors; empty: any project.
    pub project: String,
    /// `user@host` or a `~/.ssh/config` alias.
    pub host: String,
    /// 0: the SSH default (22).
    pub port: u16,
    /// Folder on the server that matches the project root.
    pub remote_path: String,
    /// Paths (relative, `/`-separated) never uploaded.
    pub excludes: Vec<String>,
    /// Upload each file when it is saved.
    pub upload_on_save: bool,
    /// Private key file (`ssh -i`); empty: the agent / default keys.
    pub identity_file: String,
    /// Extra options for ssh and scp, e.g. `-o ProxyJump=bastion`.
    pub ssh_options: String,
}

impl Default for DeployServer {
    fn default() -> Self {
        Self {
            name: "New server".into(),
            project: String::new(),
            host: String::new(),
            port: 0,
            remote_path: "/var/www/html".into(),
            excludes: vec![
                ".git".into(),
                "node_modules".into(),
                "vendor".into(),
                ".env".into(),
                ".phorge".into(),
            ],
            upload_on_save: false,
            identity_file: String::new(),
            ssh_options: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatabaseSettings {
    /// Database connections (the project's `.env` one is added
    /// automatically for Laravel and Symfony).
    pub connections: Vec<DbConnection>,
    /// Rows fetched per query.
    pub row_limit: usize,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            connections: Vec::new(),
            row_limit: 500,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DbConnection {
    pub name: String,
    /// PDO driver: "sqlite", "mysql" or "pgsql".
    pub driver: String,
    pub host: String,
    /// 0: the driver's default.
    pub port: u16,
    /// Database name, or the file for SQLite (relative: project root).
    pub database: String,
    pub user: String,
    /// Stored in plain text: prefer `password_env`.
    pub password: String,
    /// Name of an environment variable holding the password.
    pub password_env: String,
    /// A full PDO DSN; overrides driver, host, port and database.
    pub dsn: String,
    /// Connect from the project interpreter (Docker / SSH) instead of the
    /// local PHP, so hosts like `db` (a Compose service) resolve.
    pub via_interpreter: bool,
}

impl Default for DbConnection {
    fn default() -> Self {
        Self {
            name: "New connection".into(),
            driver: "mysql".into(),
            host: "127.0.0.1".into(),
            port: 0,
            database: String::new(),
            user: String::new(),
            password: String::new(),
            password_env: String::new(),
            dsn: String::new(),
            via_interpreter: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunSettings {
    /// Named ways to run something (Run menu, palette, Shift+F10 reruns
    /// the last one).
    pub configurations: Vec<RunConfiguration>,
    /// Changes to how detected apps run (Apps panel > ⚙).
    /// Left out when empty: older versions refuse a setting they do not know.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<AppSettings>,
}

/// How a detected app runs, when it differs from what Phorge found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    /// The app's folder (with `#…` for a second thing to run in it).
    pub id: String,
    /// The command line, `{port}` standing for the port (empty: detected).
    pub command: String,
    /// 0: detected.
    pub port: u16,
    /// `KEY=value` entries added to the environment.
    pub env: Vec<String>,
    /// Part of "Run all" (unset: Phorge decides).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_all: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunConfiguration {
    pub name: String,
    /// "script" (a PHP file), "tests" (the project's test runner) or
    /// "command" (a shell command line).
    pub kind: String,
    /// Script path, or the command line (relative paths: project root).
    pub target: String,
    /// Arguments: after the script, or for the test runner.
    pub args: String,
    /// `KEY=value` entries added to the environment.
    pub env: Vec<String>,
    /// PHP interpreter for this configuration (empty: `[php] executable`).
    pub php: String,
    /// Working directory relative to the project (empty: the root).
    pub cwd: String,
}

impl Default for RunConfiguration {
    fn default() -> Self {
        Self {
            name: "New configuration".into(),
            kind: "script".into(),
            target: String::new(),
            args: String::new(),
            env: Vec::new(),
            php: String::new(),
            cwd: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhpSettings {
    /// PHP CLI used to run scripts and lint (`php -l`).
    pub executable: String,
    pub lint_on_save: bool,
    /// Composer command (a `composer.phar` in the project is used otherwise).
    pub composer: String,
    /// Static analyser: "auto" (vendor/bin/phpstan or psalm), "phpstan",
    /// "psalm" or "none".
    pub analyzer: String,
    pub analyze_on_save: bool,
    /// PHP version the language server checks against ("8.2"); empty: the
    /// interpreter's own version.
    pub language_level: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolchainSettings {
    pub python: String,
    pub go: String,
    /// Node.js; its folder goes first on the PATH of npm scripts and
    /// plugin commands, so `npm` / `npx` follow it.
    pub node: String,
}

impl Default for ToolchainSettings {
    fn default() -> Self {
        Self {
            python: if cfg!(windows) { "python" } else { "python3" }.into(),
            go: "go".into(),
            node: "node".into(),
        }
    }
}

impl Default for PhpSettings {
    fn default() -> Self {
        Self {
            executable: "php".into(),
            lint_on_save: true,
            composer: "composer".into(),
            analyzer: "auto".into(),
            analyze_on_save: true,
            language_level: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LspSettings {
    pub enabled: bool,
    /// Any PHP language server speaking LSP over stdio:
    /// `intelephense --stdio`, `phpactor language-server`, ...
    pub command: String,
    pub args: Vec<String>,
    /// Passed verbatim as `initializationOptions` (e.g. licence key, storage path).
    pub initialization_options: Option<toml::Table>,
    /// Servers for other languages, started when a matching file is opened.
    pub servers: Vec<LanguageServer>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PluginSettings {
    /// Plugin folder names that are installed but turned off.
    pub disabled: Vec<String>,
    /// Community plugin indexes: URLs or local paths of `index.toml` files.
    pub indexes: Vec<String>,
}

/// API keys are not here: they are in the system's credential store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiSettings {
    pub assistant: Assistant,
    /// Claude Code and Codex, the CLIs that use a Claude or ChatGPT account.
    pub claude_code_command: String,
    pub codex_command: String,
    pub claude_model: String,
    /// Reasoning effort of the Claude model; empty: its default.
    pub claude_effort: String,
    pub openai_model: String,
    pub openai_effort: String,
    /// Another server speaking the OpenAI Responses API, such as Ollama's
    /// `http://localhost:11434/v1`; empty: OpenAI.
    pub openai_base_url: String,
    /// MCP servers whose tools the API chats can use.
    pub mcp_servers: Vec<McpServerSettings>,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            assistant: Assistant::default(),
            claude_code_command: "claude".into(),
            codex_command: "codex".into(),
            claude_model: "claude-opus-5-6".into(),
            claude_effort: "medium".into(),
            openai_model: "gpt-6.3-astra".into(),
            openai_effort: String::new(),
            openai_base_url: String::new(),
            mcp_servers: Vec::new(),
        }
    }
}

/// What the AI panel runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Assistant {
    #[default]
    ClaudeCode,
    Codex,
    ClaudeApi,
    OpenaiApi,
}

/// A local MCP server (`command`) or a remote one (`url`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpServerSettings {
    pub name: String,
    pub enabled: bool,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub url: String,
    /// Environment variable holding the token of a remote server.
    pub token_env: String,
}

impl Default for McpServerSettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: String::new(),
            token_env: String::new(),
        }
    }
}

/// A language server for files other than PHP (JavaScript, TypeScript, CSS…).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LanguageServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// File extensions it handles, without the dot.
    pub extensions: Vec<String>,
    pub initialization_options: Option<toml::Table>,
    pub enabled: bool,
}

impl Default for LanguageServer {
    fn default() -> Self {
        Self {
            name: String::new(),
            command: String::new(),
            args: vec!["--stdio".into()],
            extensions: Vec::new(),
            initialization_options: None,
            enabled: true,
        }
    }
}

impl LanguageServer {
    /// `npm i -g typescript typescript-language-server`
    pub fn typescript() -> Self {
        Self {
            name: "TypeScript".into(),
            command: "typescript-language-server".into(),
            extensions: ["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"]
                .map(String::from)
                .to_vec(),
            ..Self::default()
        }
    }

    /// `go install golang.org/x/tools/gopls@latest`
    pub fn gopls() -> Self {
        Self {
            name: "Go".into(),
            command: "gopls".into(),
            args: Vec::new(),
            extensions: vec!["go".into()],
            ..Self::default()
        }
    }

    /// Servers Phorge knows out of the box (a settings entry with the same
    /// name replaces one, e.g. to turn it off).
    /// `npm install -g pyright` (or `pip install pyright`)
    pub fn pyright() -> Self {
        Self {
            name: "Python".into(),
            command: "pyright-langserver".into(),
            extensions: vec!["py".into(), "pyi".into()],
            ..Self::default()
        }
    }

    pub fn builtin() -> Vec<Self> {
        vec![Self::typescript(), Self::gopls(), Self::pyright()]
    }

    pub fn handles(&self, path: &std::path::Path) -> bool {
        path.extension().is_some_and(|e| {
            let e = e.to_string_lossy();
            self.extensions.iter().any(|x| x.eq_ignore_ascii_case(&e))
        })
    }
}

impl Default for LspSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            command: "intelephense".into(),
            args: vec!["--stdio".into()],
            initialization_options: None,
            servers: vec![LanguageServer::typescript()],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectSettings {
    /// Directory names hidden from the project tree (search still honours .gitignore).
    pub excluded_dirs: Vec<String>,
    pub max_files: usize,
    pub search_extensions: Vec<String>,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            excluded_dirs: ["vendor", "node_modules", ".idea", ".phpunit.cache", "var"]
                .map(String::from)
                .to_vec(),
            max_files: 50_000,
            search_extensions: Vec::new(),
        }
    }
}
