# Phorge

> **A personal experiment.** Phorge was built to test what AI coding assistants can do on a large, real project.
> It is for my own use, provided as is, with no support or stability promise. Read [About](docs/ABOUT.md) before
> relying on it.
>
> Guides: [User guide](docs/GUIDE.md) · [Plugins](docs/PLUGINS.md) · [Development](docs/DEVELOPMENT.md) ·
> License: [MIT](LICENSE)

A fast, fully customizable multi-language IDE written in Rust: PHP, JavaScript / TypeScript (React, Next.js), Python and Go, with Rust, Go web frameworks and more through plugins.

Phorge covers the core of a full IDE: editing, navigation, code intelligence, refactoring, testing, debugging, Git and a terminal.
Every part of the interface is configurable: themes, layout, fonts, behaviour and every key binding.

## Features

| Area | What you get |
|---|---|
| Editor | Custom widget: only visible lines are laid out, so large files stay fluid. Multiple carets (Alt+click, Ctrl+Alt+Up/Down), next/all occurrences (Alt+J, Ctrl+Alt+Shift+J), column selection (Alt+drag), undo/redo with typing grouping (Ctrl+Z, Ctrl+Shift+Z). Tree-sitter highlighting (incremental), smart Enter/Tab/Backspace, bracket and quote pairs, matching-bracket highlight, duplicate/delete/move line (Alt+Shift+Up/Down), toggle comment, all per caret. Code folding (gutter arrows, Ctrl+Shift+Minus / Plus, Alt+Shift+Minus / Plus for all) and soft wrap (Alt+Z) |
| Live templates | Tab after an abbreviation (`fore`, `pubf`, `__c`, `cls`, `@fore`, `html5`…) expands it; Tab / Shift+Tab walk the fields, mirrored fields change together. Ctrl+J lists them; ~40 built-ins for PHP, Blade, Twig and HTML, more in `templates.toml` |
| Templates | Blade (`.blade.php`), Twig and HTML highlighting: tags, attributes, directives, expressions, comments |
| Code intelligence | Completion (auto on `->`, `::`, `$`, `\` or Ctrl+Space), go to definition (F12 / Ctrl+Click), go to implementation (Ctrl+Alt+B), parameter hints (on `(` and `,`, Ctrl+Shift+Space), inlay hints, quick documentation (Ctrl+Q), live diagnostics, all through any PHP language server (Intelephense, Phpactor on Linux and macOS…) |
| Static analysis | PHPStan or Psalm (detected in `vendor/bin`) on save or on demand (Ctrl+Alt+Shift+A); findings appear inline and in Problems |
| Frameworks | Laravel and Symfony: Ctrl+Click on strings opens views, Twig templates, config keys, translations, `.env` entries, route names and controller actions. Framework panel (Alt+6): routes, Eloquent models with relations, Symfony services, and `artisan` / `bin/console` commands. WordPress: every hook's registrations and call sites, Ctrl+Click a hook to list its usages |
| Database | Database panel (Alt+3): schema browser, SQL console with history, results grid with sortable columns and a row filter; export results as CSV, JSON, SQL INSERTs or Markdown (copy or save). SQLite, MySQL/MariaDB and PostgreSQL through PHP's PDO; the project's `.env` connection is picked up automatically. Ctrl+Enter runs the statement at the caret in `.sql` files |
| Languages & Drivers | Settings > Languages & Drivers (or the status-bar version menu): install other PHP, Python, Go and Node versions with the package managers found here (uv, nvm, fnm, Volta, pyenv, `go run golang.org/dl`, winget, Scoop, Homebrew, apt, dnf, pacman); supported versions come from endoflife.date. Installs run in the terminal, so prompts (UAC, sudo, licences) work. Drivers: PHP extensions toggled in php.ini (or installed with apt / dnf / pacman / PECL), and database drivers and common packages for Node (npm / yarn / pnpm / bun), Python (pip, project `.venv` first) and Go (`go get`) |
| API export | Framework panel > Routes (Laravel, Symfony), Pages & API (Next.js) or a plugin framework's routes (Gin, Echo, Fiber, Chi, Axum, Actix, Rocket, Rails…) > **Export ▾**: Postman collection (v2.1, one folder per resource, `{{baseUrl}}` from `APP_URL`), OpenAPI 3 in YAML or JSON (tags, path parameters, JSON bodies), a `.http` file for the HTTP client, or a Markdown API reference. Only `/api` routes by default, all routes when there are none |
| Config, scripts, docs | Out of the box: TOML, YAML, INI / `.properties` / `.env`, nginx / Apache / Caddy configs, XML (`phpunit.xml.dist`, `.csproj`…), ignore files, Bash / sh / zsh and PowerShell scripts, Markdown: highlighting, Structure outline (headings, tables, keys, functions) and line comments. Markdown has a live preview (Editor / Split / Preview, code blocks coloured, tables, task lists; the project's images, links to project files open in the IDE) |
| Images | Viewer for PNG, JPEG, GIF, WebP, BMP, ICO and TIFF: zoom, pan, animations, transparency, reload on change. SVG opens as text with a live preview (Editor / Split / Preview) |
| On-demand language servers | A language server starts when you open a file it handles (PHP, TS/JS, Go, Python) and stops two minutes after its last such file is closed |
| Language versions | The status bar shows the PHP, Python, Go or Node version of the current file (nvm, fnm, Volta and Scoop Node installs are found too; npm scripts and plugins use the chosen Node); click it to switch between the installed versions Phorge finds (PATH, Scoop, WinGet, Laragon, XAMPP, WAMP, Herd, Homebrew, `py -0`, `~/sdk/go*`), browse for another, or set PHP's language level. Runs, tests, lint, plugins and the language servers (Intelephense, Pyright, gopls) follow the choice |
| Docker | Docker tool window: Compose files with each service's state and Up / Stop / Logs / Shell, whole-file up, down, restart, build, pull and logs; Dockerfiles with Build; containers (start, stop, restart, logs, shell, remove) and images (run, remove). Dockerfile, YAML and `.env` / INI highlighting; Dockerfile instruction and Compose key completion. Tools > Docker for the same from the palette |
| Deployment | Settings > Deployment (SSH): servers per project with remote folder, excludes and upload on save. Tools > Deployment: upload, download or compare the current file with the server's copy, upload the whole project (tar over ssh), SSH terminal in the remote folder. Key-based login with the system `ssh`, `scp` and `tar`; optional key file and extra ssh options (e.g. `-o ProxyJump=bastion`) |
| Interpreters | Run PHP, tests, Composer, console commands, lint and analysis locally, in Docker Compose / Docker, or over SSH, with paths mapped both ways (PHP > Check Interpreter) |
| Offline analysis | Live syntax errors and a structure outline (namespaces, classes, interfaces, traits, enums, methods, properties, constants) with no server needed |
| Find & replace | In-file find bar (Ctrl+F) and replace (Ctrl+H) with case, whole-word and regex options, `$1` capture groups, live match highlighting, "n of N", F3/Shift+F3. Project-wide replace from the Find panel, with a confirmation step |
| LSP actions | Quick fixes and code actions (Alt+Enter), reformat file (Ctrl+Alt+L, optional format on save), go to symbol in project (Ctrl+T or `#` in the palette, with an offline tree-sitter index as fallback) |
| Find references | Alt+F7 lists every usage (declaration included) grouped by file in a References panel; click to jump. Uses the language server, else local-variable scope analysis, else a whole-word project search, and the panel says which one was used |
| Rename | Shift+F6 renames through the language server across files (edits land in open, unsaved tabs for review). Without a server, local variables are renamed within their function using tree-sitter |
| Navigation | Command palette (Ctrl+Shift+P), go to file (Ctrl+P, fuzzy), recent files (Ctrl+E), go to symbol (Ctrl+R), go to line (Ctrl+G), back / forward (Ctrl+Alt+Left / Right) |
| Project | `.gitignore`-aware project tree, hidden folders (`vendor`, `node_modules`, …); right-click to create files (with `sub/folder/name.ext` paths) and folders, rename, duplicate, cut / copy / paste, delete (to the Recycle Bin / Trash, or permanently) or reveal them; drag rows onto folders to move them; open tabs follow renames and moves. Local history keeps a version of each file at every save (and before a permanent delete): compare, restore, or bring back deleted files (File > Local History); find in files with regex, case and whole-word options (runs in the background). Saved (☆) and recent projects in the project switcher and on the start screen; opening another project asks whether to use this window or a new one (Settings > Appearance > Layout to always pick one) |
| PHP | Run the current file (Ctrl+Shift+F10) with streamed output, `php -l` lint on save with inline errors |
| Debugger | Built-in Xdebug client (DBGp, no adapter needed): breakpoints (gutter click, Ctrl+F8) with conditions (Ctrl+Shift+F8), Debug File (Shift+F9), resume F9, step over F8, into F7, out Shift+F8, call stack, variables loaded on demand, watches and evaluate expression. Path mappings for Docker and remote servers; also accepts web requests while listening |
| Tests | PHPUnit and Pest (Alt+8): run all, current file, test at cursor (Ctrl+Alt+T), rerun failed; results tree with jump to the failing line. Line coverage (Xdebug or PCOV) in the gutter and per file |
| Several apps in one project | One folder with, say, two Next.js sites, a Symfony API and a Go service: each app is found and listed in the **Apps** panel with its own port, terminal, ▶ / ⏹ and link. **Run all** starts them together. Framework views, Composer, tests and language servers work in the app of the open file |
| Run configurations | Named scripts, test runs and commands with arguments, environment, interpreter and working directory; Run menu, palette, Shift+F10 reruns the last |
| Composer | `composer.json` scripts, install / update / dump-autoload, output streamed to the Run panel |
| Git | Change markers in the gutter, status, unified or side-by-side diff, stage / unstage / revert individual hunks, commit (Alt+9, Ctrl+K), branches (switch / create), pull, push (Ctrl+Shift+K), fetch, log with commit details, blame annotations (Alt+Shift+B), changed words marked in side-by-side diffs, compare a file with any branch or revision, file history. Merge conflicts: tinted in the editor with accept ours / theirs / both. Via the `git` CLI |
| Terminal | Real pseudo-terminal (ConPTY on Windows) with a VT100 emulator, colours and scrollback (Alt+F12) |
| JavaScript & TypeScript | Highlighting, outline, syntax errors and Go to Symbol for JS, JSX, TS and TSX; CSS and JSON highlighting. Completion, navigation and rename through `typescript-language-server` (or any server per file type) |
| Go | Highlighting, outline and Go to Symbol for `.go` files; completion, navigation, rename and diagnostics through `gopls` (started automatically). The Go plugin adds go run / test / vet / mod tidy, gofmt and snippets (`iferr`, `fn`, `st`, `tt`, `hf`…). Try `examples/go-demo` |
| Python | Highlighting, outline (classes, methods, functions, module variables) and Go to Symbol; completion, types and navigation through Pyright (`npm install -g pyright`). The Python plugin adds run file, pytest, venv, pip, Ruff / Black and snippets (`main`, `def`, `dc`, `test`…). Try `examples/python-demo` |
| React & Next.js | Detected from `package.json`. Framework panel: Next.js pages and API routes, React components, npm / pnpm / yarn / bun scripts. Ctrl+Click on imports (with tsconfig aliases) and components. Snippets via the React and Next.js plugins |
| Plugins | Plugin Manager (Plugins > Manage Plugins) with bundled React, Next.js, Theme Pack and High Contrast plugins. TOML plugins that wrap external tools (placeholders, stdin, five output modes, key bindings, on-save hooks), and sandboxed WebAssembly plugins that run inside the IDE with their own panels |
| AI assistant | AI panel (Alt+2). With an **account**: runs the official Claude Code or Codex command line in the panel, which handles the sign-in itself, linked to the IDE over MCP (open files, selection, problems, open a file). With an **API key** (kept in the system's credential store): a chat with Claude, OpenAI or a compatible local server that reads and searches the project and shows each edit as a diff, each command and each MCP call for approval, and takes images (file, clipboard or current tab). Tools from your own MCP servers, local or remote |
| Workflow | Problems panel, session restore, atomic saves (CRLF preserved), trim whitespace / final newline on save, unsaved-changes guard |
| Customization | Live settings window, `settings.toml` hot reload (edit it inside Phorge), TOML theme files, fully rebindable keymap, movable and toggleable panels, interface zoom, fonts, corner radius |

## Getting started

Requirements: Rust (stable). On Windows either the MSVC build tools or the GNU toolchain with MinGW (`scoop install rustup mingw`, then `rustup default stable-x86_64-pc-windows-gnu`).

```sh
cargo run --release -p phorge -- path/to/your/php-project
```

For code intelligence, install a PHP language server. Intelephense is the default:

```sh
npm install -g intelephense
```

To use Phpactor instead (Linux and macOS: it needs PHP's `posix` extension, which Windows lacks), set this in `settings.toml`:

```toml
[lsp]
command = "phpactor"
args = ["language-server"]
```

## Customizing

Open **Settings → Settings** (Ctrl+,) for the visual editor, or **Settings → Edit settings.toml** to edit the file inside Phorge. Saved changes apply immediately.
The file lives in the platform config directory (`%APPDATA%\phorge\Phorge\config` on Windows, `~/.config/phorge` on Linux, `~/Library/Application Support/dev.phorge.Phorge` on macOS).
Every key is optional:

```toml
theme = "Midnight"

[editor]
font_size = 15.0
tab_size = 4
ruler_column = 120

[ui]
scale = 1.1
project_panel_side = "right"
show_structure_panel = false
corner_radius = 0

[php]
executable = "C:/php/php.exe"

[project]
excluded_dirs = ["vendor", "node_modules", "var"]

[terminal]
shell = "pwsh -NoLogo"

[debug]
port = 9003

[ai]
assistant = "claude-api"          # claude-code, codex, claude-api or openai-api
claude_model = "claude-opus-5-6"
# openai_base_url = "http://localhost:11434/v1"   # a local server instead of OpenAI

[[ai.mcp_servers]]                # tools for the API chats
name = "docs"
command = "npx"
args = ["-y", "some-mcp-server"]

# Docker / remote servers: server path -> local folder (relative to the project)
[[debug.path_mappings]]
remote = "/var/www/html"
local = "."

# Run PHP in a container (or kind = "docker" + container, "ssh" + host)
[interpreter]
kind = "docker-compose"
service = "app"
remote_root = "/var/www/html"

[[database.connections]]
name = "local MySQL"
driver = "mysql"          # mysql, pgsql or sqlite
database = "shop"
user = "root"
password_env = "SHOP_DB_PASSWORD"

# Language servers for other file types (TypeScript is configured by default):
# npm install -g typescript typescript-language-server
[[lsp.servers]]
name = "CSS"
command = "vscode-css-language-server"
args = ["--stdio"]
extensions = ["css", "scss"]

[plugins]
disabled = ["sort-lines"]   # installed but turned off

[[run.configurations]]
name = "Unit tests"
kind = "tests"            # script, tests or command
args = "--testsuite unit"
env = ["APP_ENV=testing"]

# Rebind any command (ids are listed in the command palette source,
# crates/phorge-app/src/commands.rs). An empty string unbinds.
[keymap]
"palette.open" = "Ctrl+Shift+A"
"navigate.definition" = "Ctrl+B"
"editor.delete_line" = ""
```

**Live templates:** add or override them in `templates.toml` next to `settings.toml`. Bodies use the
LSP snippet syntax (`$1`, `${1:default}`, `${1|a,b|}`, `$0`; `\$` for a literal dollar) and the variables
`$TM_FILENAME_BASE`, `$TM_FILENAME`, `$TM_DIRECTORY` and `$NAMESPACE` (from the PSR-4 map):

```toml
[[template]]
abbr = "dbg"
description = "dump with label"
context = "php"            # php, blade, twig, html, or any (comma-separated)
body = "dump('${1:label}', ${2:\\$var});$0"
```

**Themes:** drop a `.toml` file into the `themes/` folder next to `settings.toml` (**Settings → Open themes folder**).
A starter `my-theme.toml` is created on first run. Colours are `#rrggbb` or `#rrggbbaa`, and syntax keys are
`keyword function type variable property constant string number comment operator tag namespace`.

## Debugging with Xdebug

Install the [Xdebug extension](https://xdebug.org/docs/install) (`php -m` must list it). Then:

- **Scripts:** Debug File (Shift+F9) runs the current file with Xdebug enabled and Phorge listening.
- **Breakpoints:** Ctrl+F8 or a gutter click; Ctrl+Shift+F8 adds a condition (edit it in the Debug panel). Conditional breakpoints show a `?`.
- **Watches and evaluation:** type an expression in the Debug panel, or add the selection with Debug > Add Selection to Watches.
- **Docker / remote servers:** set `[[debug.path_mappings]]` (or in Settings) so server paths map to your files.
- **Web requests:** Run > Start/Stop Listening, then trigger Xdebug from the browser (`xdebug.start_with_request=yes`, or the `XDEBUG_TRIGGER` cookie with `xdebug.start_with_request=trigger`). Phorge listens on `127.0.0.1:9003` (`[debug] port`).

## Plugins

A plugin is a folder in the `plugins/` directory next to `settings.toml` (**Plugins > Open Plugins Folder**) containing a `plugin.toml`.
See `examples/plugins/` (sort lines, PHP CS Fixer, JSON pretty-printing):

```toml
name = "PHP CS Fixer"

[[commands]]
id = "fix"
title = "Fix current file"
run = "php vendor/bin/php-cs-fixer fix {file} --quiet"
files = "*.php"            # only offered for matching files
save_before = true
output = "reload"          # panel | replace_selection | replace_file | notify | reload
input = "none"             # none | selection | file (sent to stdin)
keybinding = "Ctrl+Alt+F"

[[on_save]]
pattern = "*.php"
command = "fix"
```

The command line runs in the platform shell from the project root. Placeholders: `{file}` `{dir}` `{project}` `{plugin}` `{line}` `{column}` `{selection}` `{word}`, and the chosen interpreters `{php}` `{python}` `{go}` `{node}` (paths and text are quoted for you).
Plugin commands appear in the palette and the Plugins menu. Their key bindings can be overridden in `[keymap]` like any other command.

**WebAssembly plugins** run inside Phorge (the wasmi interpreter, sandboxed: no file, network or clock access, and an
instruction budget per call). Add `wasm = "plugin.wasm"` (or a `.wat` text file) to `plugin.toml`; commands without
`run` and `[[panels]]` are handled by the module, which exchanges small JSON messages with Phorge: it answers commands
with text to insert or replace, a notification or output, and draws panels from headings, text, buttons and links.
The ABI is documented in `crates/phorge-app/src/wasm.rs`; `examples/plugins/wasm-counter` is a complete example.
Copy an example folder into your plugins folder to try it.

Plugins can also contribute **themes**, **live templates** and **language servers** — no code needed:

```toml
name = "My Theme"
themes = ["themes/midnight.toml"]          # same format as user themes
templates = ["templates.toml"]             # same format as templates.toml
[[language_servers]]
name = "Vue"
command = "vue-language-server"
args = ["--stdio"]
extensions = ["vue"]
```

**Plugins > Manage Plugins** lists installed plugins (turn each one on or off) and installs the plugins bundled with
Phorge in one click: **Go** (go run / test / vet, gofmt, snippets), **Python** (run, pytest, venv, Ruff / Black,
snippets), **React** (component and hook snippets, Prettier, ESLint, npm scripts), **Next.js** (page, layout,
route handler, server action and metadata snippets; next dev / build / lint), **Rust** (highlighting, icons and
snippets, cargo check / build / run / test / clippy / fmt, rust-analyzer; Axum, Actix Web, Rocket, Leptos and Tauri
detected with their dev commands), **Go Web Frameworks** (Gin, Echo, Fiber, Chi, Gorilla Mux, Beego and Buffalo
detected; Air live reload, swag docs, handler / router / middleware snippets), **Theme Pack** (Dracula, Nord, Gruvbox Dark,
One Dark, Tokyo Night, Catppuccin Mocha and Latte, Solarized Light) and **High Contrast** (dark and light). Their
sources are in `plugins/`.

### Community plugins

Plugins can also add **icon packs**, **languages** (keyword highlighting, comment marker, file icon) and
**frameworks** (detection by files or Composer / npm / pip / Go / gem packages, a console and commands shown only in
matching projects). **Plugins > Manage Plugins > Community** installs a plugin from a Git URL, a `.zip` / `.tar.gz`
or a folder. It first shows everything the plugin would run, and installed plugins can be updated or uninstalled
from there. It also browses community indexes and creates a starter plugin. The guide for authors is
[docs/PLUGINS.md](docs/PLUGINS.md); `community/` holds example plugins (Ruby & Rails, CakePHP, Vivid Icons, Sunset
Theme) and an example index.

## Architecture

A Cargo workspace of small crates with one-way dependencies. Only the app crate knows about the UI:

```
phorge-core    documents, multi-selection edit engine + undo, position maths, project tree, search
phorge-syntax  tree-sitter PHP (incremental parse, highlights, outline, errors), Blade/Twig/HTML lexer
phorge-config  settings / themes / keymap / plugin manifests, TOML persistence, hot-reload detection
phorge-lsp     async JSON-RPC LSP client over stdio (channels, never blocks the UI)
phorge-debug   Xdebug client speaking DBGp over TCP, on its own thread
phorge-ai      Claude / OpenAI chats with tools, MCP client, the IDE's own MCP server
phorge-app     egui/eframe desktop app: editor widget, panels, terminal, Git, tests, plugins
```

Design choices:

- **Use the real tools.** Git, Composer, PHPUnit/Pest and plugins run the actual command-line tools; the terminal is a real PTY; the debugger talks to Xdebug directly.
- **No PHP semantics reimplemented.** Deep intelligence is delegated to mature language servers through LSP, so any server works. Tree-sitter provides instant, offline highlighting and structure.
- **Commands are data.** Menus, the palette and the keymap all dispatch the same command ids, so every action is rebindable and discoverable.
- **The UI thread never blocks.** LSP traffic, search, linting and running PHP happen on threads and report back through channels.
- **Edits are reviewable.** Rename and replace change open editor buffers (unsaved), and only files that are not open are written, atomically. Overlapping or invalid edits are rejected as a whole.
- **Errors are reported, not fatal.** A broken theme, keymap entry or settings file shows a message, and the IDE keeps working.
- `unsafe` is forbidden workspace-wide, clippy runs clean, and the core logic is unit-tested (`cargo test --workspace`).

To check the LSP client against a real server:

```sh
cargo run -p phorge-lsp --example smoke -- intelephense examples/demo-project examples/demo-project/index.php 11 18
```

## Several apps in one project

Open the folder that holds them all. Phorge looks (4 levels deep) for `package.json` scripts (Next.js, Vite, Nuxt,
Astro, Angular, Node), Symfony, Laravel, WordPress, plain PHP, Go, Rust, Django, FastAPI, Flask and Docker Compose
files. The **Apps** panel lists what it found:

- **▶ Run all** starts every ticked app, and so does the toolbar's ▶ when it shows *All apps*. Nothing starts by itself.
- Ports come from the dev script, then the Dockerfile's `EXPOSE`, then the framework's default; two apps never get the
  same one. A port taken by another program is reported.
- **⚙ > How it runs…** changes the command (`{port}` stands for the port), port and environment. This is saved in
  `settings.toml` (`[[run.apps]]`), not in the project.
- A Compose file that builds images (usually the deployment one) and an app that a Compose file already runs are left
  out of *Run all*; tick them to include them.
- `.ini` files in an app's `.php/` folder are read on top of php.ini (extra extensions, for example).
- Apps stop when the project or Phorge closes.

With a Docker or SSH interpreter, the remote path stands for the opened folder, not for one of its apps.

## Frameworks

Phorge recognises Laravel (`artisan`), Symfony (`bin/console`) and WordPress (a site, plugin or theme). Ctrl+Click or F12
on a string then follows it: `view('users.index')` and `@include` to the Blade file, `'base.html.twig'` to the template,
`route('users.index')` to the controller, `config('app.name')`, `__('messages.welcome')`, `env('APP_KEY')`, and
`'App\Http\Controllers\UserController@index'`. The framework panel (Alt+6) lists routes (`route:list` /
`debug:router`; without `vendor/`, Laravel routes are read from `routes/*.php`), Eloquent models with their tables and
relations, Symfony services and console commands. For WordPress it lists every hook with where it is registered and
fired. Try `examples/laravel-demo` (with a SQLite database for the Database panel) and `examples/wordpress-plugin`.

## React and Next.js

Open a folder whose `package.json` depends on `react` or `next` (it can also be a Laravel app with a React front end).
The framework panel (Alt+6) then lists the Next.js pages and route handlers (App and Pages routers, with their HTTP
methods), the React components of `.jsx` / `.tsx` files and the `package.json` scripts, run with the project's package
manager. Ctrl+Click on an import opens the file, following `paths` aliases such as `@/*` in `tsconfig.json` /
`jsconfig.json`. For completion, type information and rename, install TypeScript once (`npm install -g typescript`):
with TypeScript 7 Phorge uses its built-in server (`tsc --lsp --stdio`); with older versions also install
`typescript-language-server`. The project's own `node_modules/typescript` wins over the global one. Phorge starts the
server when you open a JS / TS file. Install the React
and Next.js plugins from Plugins > Manage Plugins for snippets (`rfc`, `us`, `ue`, `npage`, `nget`, …). Try
`examples/next-demo`.

## Database

The Database panel (Alt+3) runs SQL through PHP's PDO, so it supports whatever drivers your PHP has (`php -m`: `pdo_sqlite`,
`pdo_mysql`, `pdo_pgsql`). Add connections in Settings > Database; a Laravel `DB_*` or Symfony `DATABASE_URL` in the
project's `.env` is added automatically. Prefer `password_env` over storing a password in `settings.toml`.

When the project uses a Docker / Compose or SSH interpreter, the `.env` connection is opened from there (so a host like
`db`, a Compose service, resolves, and the container's PDO drivers are used). Tick **Connect from the project
interpreter** to do the same for a connection you add.

## Roadmap

Natural next steps:

1. Profiler (Xdebug snapshots) and a flame graph
2. Remote development: edit files on the server, not just run there
3. Plugin API: editor decorations and completion providers for WebAssembly plugins

## Building releases

```powershell
./scripts/build-windows.ps1            # dist/phorge-<version>-windows-x64.zip (+ setup.exe with Inno Setup)
```

```bash
scripts/build-linux.sh --install-deps  # dist/phorge-<version>-linux-x86_64.tar.gz, .deb, AppImage (with appimagetool)
```

Both build `cargo build --release --locked` for the current machine (`-Target` / `--target` to cross-compile) and write a `.sha256` next to each archive. Phorge is a single binary (plugins, themes and assets are embedded). The Linux tarball has `install.sh` (`PREFIX=~/.local` by default) and `uninstall.sh`.
The tarball and AppImage use the system's graphics libraries: on X11 that includes `libxkbcommon-x11` (Debian / Ubuntu:
`libxkbcommon-x11-0`), which the `.deb` installs for you.

## License

MIT, see [LICENSE](LICENSE). Phorge is an independent experiment and is not affiliated with JetBrains or any other
IDE vendor.
