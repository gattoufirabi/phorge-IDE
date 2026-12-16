# Phorge

A fast, fully customizable PHP IDE written in Rust.

Phorge covers the core of a PHP IDE: editing, navigation, code intelligence, refactoring, testing, debugging, Git and a terminal.
Every part of the interface is configurable: themes, layout, fonts, behaviour and every key binding.

## Features

| Area | What you get |
|---|---|
| Editor | Custom widget: only visible lines are laid out, so large files stay fluid. Multiple carets (Alt+click, Ctrl+Alt+Up/Down), next/all occurrences (Alt+J, Ctrl+Alt+Shift+J), column selection (Alt+drag), undo/redo with typing grouping (Ctrl+Z, Ctrl+Shift+Z). Tree-sitter highlighting (incremental), smart Enter/Tab/Backspace, bracket and quote pairs, matching-bracket highlight, duplicate/delete/move line (Alt+Shift+Up/Down), toggle comment, all per caret. Code folding (gutter arrows, Ctrl+Shift+Minus / Plus, Alt+Shift+Minus / Plus for all) and soft wrap (Alt+Z) |
| Live templates | Tab after an abbreviation (`fore`, `pubf`, `__c`, `cls`, `@fore`, `html5`…) expands it; Tab / Shift+Tab walk the fields, mirrored fields change together. Ctrl+J lists them; ~40 built-ins for PHP, Blade, Twig and HTML, more in `templates.toml` |
| Templates | Blade (`.blade.php`), Twig and HTML highlighting: tags, attributes, directives, expressions, comments |
| Code intelligence | Completion (auto on `->`, `::`, `$`, `\` or Ctrl+Space), go to definition (F12 / Ctrl+Click), go to implementation (Ctrl+Alt+B), parameter hints (on `(` and `,`, Ctrl+Shift+Space), inlay hints, quick documentation (Ctrl+Q), live diagnostics, all through any PHP language server (Intelephense, Phpactor…) |
| Static analysis | PHPStan or Psalm (detected in `vendor/bin`) on save or on demand (Ctrl+Alt+Shift+A); findings appear inline and in Problems |
| Laravel & Symfony | Ctrl+Click on strings opens views, Twig templates, config keys, translations, `.env` entries and controller actions. Framework panel (Alt+6): routes (click to open the controller) and `artisan` / `bin/console` commands |
| Offline analysis | Live syntax errors and a structure outline (namespaces, classes, interfaces, traits, enums, methods, properties, constants) with no server needed |
| Find & replace | In-file find bar (Ctrl+F) and replace (Ctrl+H) with case, whole-word and regex options, `$1` capture groups, live match highlighting, "n of N", F3/Shift+F3. Project-wide replace from the Find panel, with a confirmation step |
| LSP actions | Quick fixes and code actions (Alt+Enter), reformat file (Ctrl+Alt+L, optional format on save), go to symbol in project (Ctrl+T or `#` in the palette, with an offline tree-sitter index as fallback) |
| Find references | Alt+F7 lists every usage (declaration included) grouped by file in a References panel; click to jump. Uses the language server, else local-variable scope analysis, else a whole-word project search, and the panel says which one was used |
| Rename | Shift+F6 renames through the language server across files (edits land in open, unsaved tabs for review). Without a server, local variables are renamed within their function using tree-sitter |
| Navigation | Command palette (Ctrl+Shift+P), go to file (Ctrl+P, fuzzy), recent files (Ctrl+E), go to symbol (Ctrl+R), go to line (Ctrl+G), back / forward (Ctrl+Alt+Left / Right) |
| Project | `.gitignore`-aware project tree, hidden folders (`vendor`, `node_modules`, …), find in files with regex, case and whole-word options (runs in the background) |
| PHP | Run the current file (Ctrl+Shift+F10) with streamed output, `php -l` lint on save with inline errors |
| Debugger | Built-in Xdebug client (DBGp, no adapter needed): breakpoints (gutter click, Ctrl+F8) with conditions (Ctrl+Shift+F8), Debug File (Shift+F9), resume F9, step over F8, into F7, out Shift+F8, call stack, variables loaded on demand, watches and evaluate expression. Path mappings for Docker and remote servers; also accepts web requests while listening |
| Tests | PHPUnit and Pest (Alt+8): run all, current file, test at cursor (Ctrl+Alt+T), rerun failed; results tree with jump to the failing line |
| Composer | `composer.json` scripts, install / update / dump-autoload, output streamed to the Run panel |
| Git | Change markers in the gutter, status, per-file diff, stage/unstage, commit (Alt+9, Ctrl+K), branches (switch / create), pull, push (Ctrl+Shift+K), fetch, log with commit details, blame annotations (Alt+Shift+B), via the `git` CLI |
| Terminal | Real pseudo-terminal (ConPTY on Windows) with a VT100 emulator, colours and scrollback (Alt+F12) |
| Plugins | TOML plugins that wrap external tools: commands with placeholders, stdin, five output modes, key bindings and on-save hooks |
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

To use Phpactor instead, set this in `settings.toml`:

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

# Docker / remote servers: server path -> local folder (relative to the project)
[[debug.path_mappings]]
remote = "/var/www/html"
local = "."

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

The command line runs in the platform shell from the project root. Placeholders: `{file}` `{dir}` `{project}` `{plugin}` `{line}` `{column}` `{selection}` `{word}` (paths and text are quoted for you).
Plugin commands appear in the palette and the Plugins menu. Their key bindings can be overridden in `[keymap]` like any other command.

## Architecture

A Cargo workspace of small crates with one-way dependencies. Only the app crate knows about the UI:

```
phorge-core    documents, multi-selection edit engine + undo, position maths, project tree, search
phorge-syntax  tree-sitter PHP (incremental parse, highlights, outline, errors), Blade/Twig/HTML lexer
phorge-config  settings / themes / keymap / plugin manifests, TOML persistence, hot-reload detection
phorge-lsp     async JSON-RPC LSP client over stdio (channels, never blocks the UI)
phorge-debug   Xdebug client speaking DBGp over TCP, on its own thread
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

## Laravel and Symfony

Phorge recognises a Laravel project (an `artisan` file) or a Symfony one (`bin/console`). Ctrl+Click or F12 on a string
then follows it: `view('users.index')` and `@include` to the Blade file, `'base.html.twig'` to the template,
`config('app.name')`, `__('messages.welcome')`, `env('APP_KEY')`, and `'App\Http\Controllers\UserController@index'`.
The framework panel (Alt+6) lists routes (`route:list` / `debug:router`; without `vendor/`, Laravel routes are read from
`routes/*.php`) and console commands, which run in the Run panel. Try it with `examples/laravel-demo`.

## Roadmap

Natural next steps:

1. Side-by-side diff with merge-conflict resolution; partial (hunk) staging
2. Test coverage in the gutter; run configurations (env, arguments, interpreters)
3. Database tools (connections, query console, schema browser)
4. Remote interpreters and Docker (run, tests and Composer in a container)
5. WASM plugins for in-process extensions (UI contributions, custom panels)
6. More frameworks: Laravel route names / Eloquent models, Symfony services, WordPress hooks
