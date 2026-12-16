# Phorge

A fast, fully customizable PHP IDE written in Rust.

Phorge covers the core of a PHP IDE: editing, navigation, code intelligence, running and linting.
Every part of the interface is configurable: themes, layout, fonts, behaviour and every key binding.

## Features

| Area | What you get |
|---|---|
| Editor | Tree-sitter syntax highlighting (incremental), line numbers, current-line highlight, right-margin guide, soft wrap, smart Enter auto-indent, Tab/Shift+Tab, bracket and quote auto-closing with selection wrapping, duplicate/delete line, toggle comment |
| Code intelligence | Completion (auto on `->`, `::`, `$`, `\` or Ctrl+Space), go to definition (F12 / Ctrl+Click), quick documentation (Ctrl+Q), live diagnostics, all through any PHP language server (Intelephense, Phpactor…) |
| Offline analysis | Live syntax errors and a structure outline (namespaces, classes, interfaces, traits, enums, methods, properties, constants) with no server needed |
| Find & replace | In-file find bar (Ctrl+F) and replace (Ctrl+H) with case, whole-word and regex options, `$1` capture groups, live match highlighting, "n of N", F3/Shift+F3. Project-wide replace from the Find panel, with a confirmation step |
| Find references | Alt+F7 lists every usage (declaration included) grouped by file in a References panel; click to jump. Uses the language server, else local-variable scope analysis, else a whole-word project search, and the panel says which one was used |
| Rename | Shift+F6 renames through the language server across files (edits land in open, unsaved tabs for review). Without a server, local variables are renamed within their function using tree-sitter |
| Navigation | Command palette (Ctrl+Shift+P), go to file (Ctrl+P, fuzzy), go to symbol (Ctrl+R), go to line (Ctrl+G) |
| Project | `.gitignore`-aware project tree, hidden folders (`vendor`, `node_modules`, …), find in files with regex, case and whole-word options (runs in the background) |
| PHP | Run the current file (Ctrl+Shift+F10) with streamed output, `php -l` lint on save with inline errors |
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
word_wrap = false

[ui]
scale = 1.1
project_panel_side = "right"
show_structure_panel = false
corner_radius = 0

[php]
executable = "C:/php/php.exe"

[project]
excluded_dirs = ["vendor", "node_modules", "var"]

# Rebind any command (ids are listed in the command palette source,
# crates/phorge-app/src/commands.rs). An empty string unbinds.
[keymap]
"palette.open" = "Ctrl+Shift+A"
"navigate.definition" = "Ctrl+B"
"editor.delete_line" = ""
```

**Themes:** drop a `.toml` file into the `themes/` folder next to `settings.toml` (**Settings → Open themes folder**).
A starter `my-theme.toml` is created on first run. Colours are `#rrggbb` or `#rrggbbaa`, and syntax keys are
`keyword function type variable property constant string number comment operator tag namespace`.

## Architecture

A Cargo workspace of small crates with one-way dependencies. Only the app crate knows about the UI:

```
phorge-core    documents, UTF-8/UTF-16 position maths, project tree, fuzzy match, search
phorge-syntax  tree-sitter PHP: incremental parse, highlight spans, outline, syntax errors
phorge-config  settings / themes / keymap models, TOML persistence, hot-reload detection
phorge-lsp     async JSON-RPC LSP client over stdio (channels, never blocks the UI)
phorge-app     egui/eframe desktop app: editor widget, panels, palette, settings UI
```

Design choices:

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

## Roadmap

Natural next steps, roughly in order of value:

1. Rope-backed custom editor widget (multi-cursor, very large files, column selection)
2. Code actions, formatting and workspace symbols through LSP
3. Integrated terminal, Git panel (gitoxide), and Xdebug via DAP
4. PHPUnit / Pest test runner, Composer scripts panel
5. Plugin system (WASM components), Blade/Twig grammars
