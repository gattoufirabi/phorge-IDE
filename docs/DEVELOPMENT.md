# Developing Phorge

> Phorge is a personal experiment in AI-assisted coding (see [About](ABOUT.md)). These notes explain how the code is
> organized, for anyone reading or changing it.

## Build and run

```sh
cargo run -p phorge -- path/to/project          # debug build
cargo run --release -p phorge                   # release build
```

Requirements: Rust stable (edition 2024). On Windows, use the MSVC build tools, or the GNU toolchain with MinGW.

## Check your changes

```sh
cargo fmt --all
cargo clippy --workspace --all-targets     # must print no warnings
cargo test --workspace                     # unit tests
```

Headless UI tests render real frames with egui and check them, without opening a window. They are `#[ignore]`d
because they take a few minutes:

```sh
PHORGE_CONFIG_DIR=/tmp/phorge-ui cargo test -p phorge ui_screens::ui_screens -- --ignored --nocapture
PHORGE_CONFIG_DIR=/tmp/phorge-ai cargo test -p phorge ai_panel_chat -- --ignored --nocapture
PHORGE_CONFIG_DIR=/tmp/phorge-img cargo test -p phorge image_support -- --ignored --nocapture
PHORGE_CONFIG_DIR=/tmp/phorge-apps cargo test -p phorge several_apps -- --ignored --nocapture
PHORGE_CONFIG_DIR=/tmp/phorge-ui cargo test -p phorge ui_tour -- --ignored --nocapture
```

`ui_screens` walks the main screens and saves PNG screenshots to `$PHORGE_CONFIG_DIR/shots`. `ui_tour` runs every
command from the palette and reports any that fail or panic. `ai_panel_chat` drives the AI panel
against a local stand-in for the OpenAI API, and `image_support` the image viewer, previews and attachments. `several_apps`
starts and stops the apps of a made-up project (`PHORGE_LOOK_AT=<folder>` also looks at a real one, without starting
anything). Give each its own folder. They print `N problem(s)` at the end.

## Workspace

Small crates with one-way dependencies. Only `phorge-app` knows about the UI.

| Crate | Role |
|---|---|
| `phorge-core` | Documents, the multi-caret edit engine and undo, position maths, project tree, search |
| `phorge-syntax` | Tree-sitter grammars (PHP, JS / TS / TSX, CSS, JSON, Go, Python): highlights, outline, errors. Line lexers for Blade / Twig / HTML / XML, Dockerfile, YAML, INI, TOML, shell, PowerShell, Markdown and config files. Keyword languages from plugins |
| `phorge-config` | Settings, themes, keymap, templates and plugin manifests; TOML loading, saving and hot reload |
| `phorge-lsp` | Async JSON-RPC language-server client over stdio |
| `phorge-debug` | Xdebug client (DBGp over TCP) on its own thread |
| `phorge-ai` | Claude (official SDK) and OpenAI chats with tools, the MCP client, and the IDE's own MCP server with its `phorge --mcp` bridge. No UI |
| `phorge-app` | The egui / eframe app: editor widget, panels, terminal (PTY), Git, tests, frameworks, Docker, database, plugins |

Inside `phorge-app`:

- `app.rs` holds the application state, the frame loop and the command dispatcher (`run_command`). The `app/`
  folder has one file per area (`framework_ui.rs`, `plugin_manager.rs`, `docker_ui.rs`…).
- `commands.rs` lists every command id with its title. Menus, the palette and the keymap all dispatch these ids.
- `editor.rs` is the custom editor widget. It lays out only the visible lines.
- `tasks.rs` runs background work (LSP, search, processes) and reports back through channels.
- Feature modules (`framework.rs`, `plugin_routes.rs`, `api_export.rs`, `markdown_view.rs`, `git.rs`, `docker.rs`…)
  keep their logic apart from the UI and have their own unit tests.

## Conventions

- **The UI thread never blocks.** Anything slow (processes, network, file scans) runs on a thread and sends a
  `TaskEvent`.
- **Use the real tools.** Git, Composer, test runners, Docker and language servers are run as they are, not
  re-implemented.
- **Errors are reported, not fatal.** A bad settings file, theme or plugin shows a message and the IDE carries on.
- **No `unsafe`** (forbidden in the workspace) and no clippy warnings.
- **Bundled plugins** live in `plugins/<key>/` and are built into the binary (`app/plugin_manager.rs`, `BUNDLED`).
  Raise their `version` when you change them, so installed copies update. Community examples live in `community/`.
- **Commit messages** describe what changed and why.

## Releases

```powershell
./scripts/build-windows.ps1     # zip, and a setup.exe if Inno Setup is installed
```

```bash
scripts/build-linux.sh --install-deps   # tar.gz, .deb and AppImage
```

Each archive gets a `.sha256` file next to it.

On GitHub, `.github/workflows/ci.yml` runs fmt, clippy (`-D warnings`) and the tests on Linux and Windows for every
push and pull request. To publish a version, raise `version` in `Cargo.toml`, commit, then push a matching tag:

```sh
git tag -a v0.5.0 -m "Phorge 0.5.0" && git push origin v0.5.0
```

`.github/workflows/release.yml` then builds the Windows installer and zip and the Linux `.deb`, AppImage and tarball,
and attaches them, with checksums, to the GitHub release of that tag. It creates the release if it doesn't exist yet.

Installed copies update themselves from that release (`updates.rs`): they need the `-setup.exe` / `.AppImage` file names
and run the setup with `/SILENT /relaunch=1`. `.github/workflows/installer.yml` checks that on a real setup.
`update_check` (asks GitHub) and `update_install` are the headless UI tests of the updater.

### Code signing (optional)

Unsigned installers trigger a Windows SmartScreen warning ("Windows protected your PC") until enough people have run
them. Signing needs a code-signing certificate from a certificate authority (paid), or a signing service such as
Azure Trusted Signing (paid) or SignPath Foundation (free for open-source projects, on application).

With a `.pfx` certificate, signing is automatic:

- **Locally:** set `PHORGE_SIGN_PFX` (path to the `.pfx`) and `PHORGE_SIGN_PASSWORD`, then run
  `./scripts/build-windows.ps1`. `phorge.exe` and the setup are signed with `signtool` (Windows SDK) and time-stamped.
- **On GitHub:** add the repository secrets `WINDOWS_CERT_PFX` (the `.pfx` encoded in base64:
  `[Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx"))`) and `WINDOWS_CERT_PASSWORD`. The release
  workflow signs when they are present and builds unsigned otherwise.

A service such as Azure Trusted Signing or SignPath does not hand out a `.pfx`; it needs its own signing step in
`release.yml` instead.

## License

MIT, see [LICENSE](../LICENSE).
