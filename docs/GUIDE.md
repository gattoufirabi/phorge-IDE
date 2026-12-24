# Phorge user guide

Phorge is a desktop IDE for PHP, JavaScript / TypeScript (React, Next.js), Python and Go. Plugins add Rust, Go web
frameworks and more. This guide covers installing it, finding your way around, and making it yours.

> Phorge is a personal experiment in AI-assisted coding, provided as is. See [About](ABOUT.md).

## 1. Install

**Release builds** (if you have them): unzip `phorge-<version>-windows-x64.zip` or run the setup `.exe` on Windows.
On Linux, install the `.deb`, run the AppImage, or unpack the tarball and run `install.sh`.

**From source**: install Rust (stable), then run:

```sh
cargo run --release -p phorge -- path/to/your/project
```

Phorge is a single program: themes, bundled plugins and icons are built in.

**Updates.** Phorge looks for a new version at startup (Settings can turn this off) or with "Help: Check for Updates",
and shows ⬆ in the status bar. Click it to download the new version; Phorge checks the file's SHA-256, then installs it
only when you choose "Restart and update". This works for the Windows installer and the Linux AppImage. Other copies
(portable zip, `.deb`, your own build) open the download in the browser. Version 0.2.0 and older cannot install updates:
download the next version by hand once.

## 2. Open a project

- The start screen lists your **saved** and **recent** projects; click one to open it.
- **File → Open Project** (Ctrl+Shift+O) opens a folder. When a project is already open, Phorge asks whether to open
  the new one in **this window** or in a **new window**.
- Save a project to the start screen for quick access later.

Phorge looks at the project to decide what to start. Language servers, Node, Python and others run only when the
project needs them: a PHP project does not start Node.

## 3. Find your way around

```
┌ menu bar: File Edit Code Navigate View Run Git Plugins Settings ─────────────┐
│ toolbar: project, run configuration ▶, debug, search, settings               │
├──────────┬───────────────────────────────────────────┬───────────────────────┤
│ Project  │ editor tabs                               │ Structure             │
│ (Alt+1)  │                                           │ (Alt+7)               │
│          │                                           │                       │
├──────────┴───────────────────────────────────────────┴───────────────────────┤
│ bottom tool windows: Terminal, Problems, Git, Tests, Debug, Framework, DB…    │
└ status bar: path, language / interpreter, encoding, position ────────────────┘
```

The tool-window icons on the left edge open the bottom panels. The most useful shortcuts are:

| Action | Shortcut |
|---|---|
| Command palette (every action) | Ctrl+Shift+P |
| Go to file / symbol / workspace symbol | Ctrl+P / Ctrl+R / Ctrl+T |
| Go to definition / find references | F12 or Ctrl+Click / Alt+F7 |
| Find / replace / find in files | Ctrl+F / Ctrl+H / Ctrl+Shift+F |
| Rename (refactor) | Shift+F6 |
| Completion / quick documentation | Ctrl+Space / Ctrl+Q |
| Quick fixes | Alt+Enter |
| Format file | Ctrl+Alt+L |
| Toggle comment / duplicate line | Ctrl+/ / Ctrl+D |
| Terminal / Git / Tests / Debug | Alt+F12 / Alt+9 / Alt+8 / Alt+5 |
| Framework / Database | Alt+6 / Alt+3 |
| AI assistant | Alt+2 |
| Settings | Ctrl+, |

Every shortcut can be changed (see [Customizing](#7-customize)). If you don't know a shortcut, search for the action
in the palette.

## 4. Everyday work

- **Editing:** multiple carets (Alt+Click), column selection (Alt+drag), code folding, soft wrap (Alt+Z), live
  templates (type `fore` then Tab, Ctrl+J lists them).
- **Code intelligence:** completion, diagnostics, hover, definition and rename come from a language server.
  Phorge can install one for you: Intelephense for PHP, Pyright for Python, gopls for Go, and the TypeScript server.
- **Languages and versions:** the status bar shows the interpreter used for the file (PHP, Node, Python, Go); click
  it to switch versions. **Languages & Drivers** (in the palette, or from the status-bar menu) installs versions and
  drivers from inside the IDE.
- **Several apps in one folder:** open the parent folder (two Next.js sites and a Symfony API, for example). The **Apps**
  window lists them; **▶ Run all** starts them together, each with its own port and terminal. ⚙ changes how one runs.
  The Framework window, Composer and tests follow the file you are editing.
- **Run, test and debug:** pick a run configuration in the toolbar and press ▶ (Shift+F10 re-runs the last one).
  PHPUnit / Pest results show in the Tests window; other test commands run as run configurations or plugin commands.
  PHP debugging uses Xdebug, with breakpoints in the gutter.
- **Git:** the Git window (Alt+9) handles status, staging, commits, diffs, blame, branches, push and pull, and merge
  conflicts. `.gitignore` is respected everywhere.
- **Frameworks:** Laravel, Symfony, WordPress, React and Next.js are recognized. The Framework window (Alt+6) shows
  routes, Artisan / console commands, models and more. Plugins add others: Rails, CakePHP, Gin, Echo, Fiber, Axum,
  Actix…
- **API docs:** in the Framework window, **Export ▾** saves the routes as a Postman collection, an OpenAPI 3 document
  (YAML / JSON), a `.http` request file, or a Markdown API reference.
- **HTTP requests:** in a `.http` file (the API export writes one), put the caret in a request and click
  **▶ Send request** (or *Http: Send Request* in the palette). The answer shows on the right: status, time, headers,
  and the body, pretty-printed when it is JSON. `@name = value` lines define variables used as `{{name}}`.
- **Database:** the Database window (Alt+3) connects to SQLite, MySQL / MariaDB and PostgreSQL. It reads the
  project's `.env`, and has a SQL console and a results grid with export. `.sql` files are highlighted, list their
  `CREATE TABLE / VIEW` statements in Structure, and complete keywords plus the connected database's tables and
  columns.
- **Docker and deploy:** run Compose services and containers from the Docker window, and deploy over SSH to the
  servers set in the project settings.
- **Config, scripts and docs:** TOML, YAML, INI, `.env`, nginx / Apache configs, XML, Bash and PowerShell are
  highlighted and outlined. Markdown has a live preview: use the **Editor / Split / Preview** switch above the file.
- **Images:** PNG, JPEG, GIF, WebP (both animated too), BMP, ICO and TIFF files open in a viewer: wheel to zoom, drag
  to move, double-click to switch between the whole image and its actual size. A file changed by another program is
  shown again by itself. SVG files open as text with the same preview switch as Markdown, drawn as you type. The
  Markdown preview shows the project's own images; images from the web stay links, so opening a file contacts no
  server.

## 5. Plugins

Open **Plugins → Manage Plugins**:

- **Installed:** turn plugins on or off, or remove them.
- **Bundled:** plugins shipped with Phorge (themes, React, Next.js, Go, Python, Rust, Go web frameworks…).
  Installed bundled plugins update themselves when a newer Phorge ships a newer version.
- **Community:** plugins from a community index: languages, frameworks, icon packs and themes.

You can write your own with a single TOML file. See [Plugins](PLUGINS.md).

## 6. AI assistant

Open the panel with Alt+2 or the speech-bubble icon, and choose the assistant at its top.

**With your account: Claude Code or Codex.** Phorge runs the official command-line tool in the panel. You sign in
with that tool, using your Claude or ChatGPT account; Phorge never sees that sign-in. For Claude Code, the panel shows
whether you are signed in and has a button to do it. If the tool is missing, the
panel offers the npm command that installs it. It is linked to Phorge over MCP, so you can say "this file" or "the
selection", ask about the problems shown, or have a file opened.

**With an API key: Claude API or OpenAI API.** A chat inside Phorge, billed to your API account.

- Paste the key in the panel or in Settings → AI Assistant & MCP Servers. It goes to the system's credential store,
  not to `settings.toml`. `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` and an `ant auth login` sign-in work too.
- The assistant lists, reads and searches project files by itself. Files that usually hold secrets (`.env`, keys…)
  are left out of searches and need your approval to be read.
- Each edit is shown as a diff to **Allow** or **Deny**; "Allow all edits in this chat" stops the questions, except for
  `.git`, `.github` and similar folders. Each command is always shown first. The earlier text stays in Local History.
- Enter sends, Shift+Enter starts a line. "With file.php" tells the assistant which file you are in and sends the
  selected text.
- 📎 adds images to the message: a file, a screenshot from the clipboard, or the image in the current tab. They are
  scaled down to 2000 pixels at most and sent without their metadata (such as where a photo was taken).
- Claude Opus 5.6, the default, needs an account with 30-day data retention. When it declines a request, another Claude
  model may answer instead.
- *Server address* points the OpenAI chat to any server with the same Responses API, such as a local one.

**MCP servers.** Settings → AI Assistant & MCP Servers adds servers (a command to run, or an address) whose tools the
API chats can use; each call is shown first. "Connect and list tools" tests them. Claude Code and Codex use their own
MCP settings. Only add servers you trust: a local one is a program that runs with your rights.

## 7. Customize

- **Settings → Settings** (Ctrl+,) is the visual editor; **Settings → Edit settings.toml** opens the file itself.
  Changes apply as soon as you save.
- The settings file lives in `%APPDATA%\phorge\Phorge\config` (Windows), `~/.config/phorge` (Linux) or
  `~/Library/Application Support/dev.phorge.Phorge` (macOS). Plugins go in its `plugins` folder.
- **Themes:** pick one in Settings → Appearance; theme plugins add more.
- **Layout:** classic or modern layout, a compact ☰ menu or a full menu bar, panel sides and sizes, fonts and zoom
  (Ctrl+Plus / Ctrl+Minus).
- **Key bindings:** every command id can be bound in `[keymap]`, for example `"palette.open" = "Ctrl+Shift+A"`.
  On AZERTY keyboards, avoid bindings that need AltGr.

## 8. Troubleshooting

- **No completion or diagnostics:** the language server is missing or not on the PATH. Install it from the prompt,
  from Languages & Drivers, or by hand, then reopen the project.
- **A plugin does nothing:** check that it is turned on in Plugins → Installed, and that its tools (cargo-watch, Air,
  Rails…) are installed. Errors in a plugin's `plugin.toml` show up as notifications.
- **A broken settings or theme file:** Phorge shows the error and keeps the last good values. Fix the file and save.
- **The AI panel's assistant does not see the IDE:** the link lasts as long as the Phorge window that started it. Close
  the assistant and start it again from the panel.
- **The window won't close:** look for the "Unsaved changes" dialog, then save or discard.
