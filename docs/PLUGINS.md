# Writing and sharing Phorge plugins

A plugin is a folder with a `plugin.toml`. It can bring any mix of:

| Contribution | Needs code? | Manifest key |
|---|---|---|
| Colour themes | no | `themes` |
| File / folder icon pack | no | `icons` |
| Languages (highlighting, comments, icon) | no | `[[languages]]` |
| Frameworks (detection, console, commands) | no | `[[frameworks]]` |
| Snippets / live templates | no | `templates` |
| Language servers | no (an LSP binary) | `[[language_servers]]` |
| Commands, on-save hooks | shell commands | `[[commands]]`, `[[on_save]]` |
| Panels and logic | WebAssembly | `wasm`, `[[panels]]` |

The quickest start: **Plugins > Manage Plugins > Community > Create a plugin**. Tick what you want, and Phorge writes a
commented starter into your plugins folder and opens its `plugin.toml`. Edit it, then **Plugins > Reload**.
Finished examples are in [`community/plugins`](../community/plugins).

## Metadata

```toml
name = "Ruby & Rails"
description = "What it adds, in one sentence."
version = "1.0.0"          # compared with the index to offer updates
author = "Your name"
homepage = "https://github.com/you/phorge-ruby"
license = "MIT"
```

## Themes

```toml
themes = ["themes/sunset.toml"]
```

Each file is a theme in the same format as user themes: `name`, `dark`, a `[ui]` table (background, panel,
editor_background, text, text_muted, accent, selection, current_line, gutter, border, error, warning) and a `[syntax]`
table (keyword, function, type, variable, property, constant, string, number, comment, operator, tag, namespace).
Users pick it in **Settings > Appearance > Theme**. A plugin theme never replaces a built-in or user theme of the same name.

## Icon packs

```toml
icons = "icons.toml"
```

```toml
# icons.toml
name = "Vivid"              # shown in Settings > Appearance > File icons

[[file]]
match = "*.{js,mjs}"        # glob on the file name; {a,b} alternatives; case-insensitive
badge = "JS"                # one or two characters on a rounded square
color = "#f7df1e"
text = "#1e1f22"            # badge text colour (default white)

[[file]]
match = "Dockerfile"
image = "icons/docker.png"  # a PNG in the plugin folder (32 px works well), instead of a badge

[[folder]]
match = "{src,app,lib}"
color = "#42a5f5"
```

The first matching rule wins; files and folders no rule matches keep the built-in icons.

## Languages

For languages without a built-in grammar. Phorge highlights them with a keyword lexer, and Ctrl+/ uses their comment marker.

```toml
[[languages]]
name = "Ruby"
extensions = ["rb", "rake"]          # without the dot
file_names = ["Gemfile", "Rakefile"] # exact names
line_comment = "#"
block_comment = ["=begin", "=end"]
strings = ['"', "'"]                 # default: " and ' (a backslash escapes; one-character quotes stop at the line end)
keywords = ["def", "end", "class", "if", "else"]
types = ["String", "Integer"]
constants = ["true", "false", "nil"]
case_sensitive = true                # default
icon = { badge = "Rb", color = "#cc342d" }   # or { image = "icons/ruby.png" }
```

Other identifiers followed by `(` are highlighted as calls, and numbers are highlighted too. For completion,
diagnostics and go-to-definition, add the language's server:

```toml
[[language_servers]]
name = "Ruby LSP"
command = "ruby-lsp"
args = []
extensions = ["rb"]
```

## Frameworks

```toml
[[frameworks]]
name = "Rails"
console = "bin/rails"                       # optional: the framework view gets a box to run `bin/rails <args>`
docs = "https://guides.rubyonrails.org"     # optional
detect = { files = ["bin/rails"], gem = ["rails"] }
```

Detection rules (any one is enough):

| Rule | Looks at |
|---|---|
| `files` | paths that exist, relative to the project root |
| `composer` | `require` / `require-dev` in composer.json |
| `npm` | `dependencies` / `devDependencies` in package.json |
| `pip` | requirements.txt, requirements-dev.txt, pyproject.toml, Pipfile (whole package names) |
| `go` | go.mod |
| `gem` | Gemfile |
| `cargo` | Cargo.toml `[dependencies]`, `[dev-dependencies]`, `[workspace.dependencies]` (also in `crates/*`, `src-tauri`) |

A detected framework gets a **Plugin frameworks** view in the framework tool window, with its docs link, console box and
commands. To tie a command to the framework, so it only shows in projects that use it:

```toml
[[commands]]
id = "routes"
title = "Rails: list routes"
run = "bin/rails routes"
framework = "Rails"
```

### Routes and API docs

A framework can list its HTTP routes. Each route source is a regular expression (Rust `regex` syntax, multi-line
mode) run either over the project's source files or over a command's output. Capture groups give the parts:

```toml
[[frameworks]]
name = "Gin"
base_url = "http://localhost:8080"      # used in exported docs
detect = { go = ["github.com/gin-gonic/gin"] }

# From the sources: r.GET("/users/:id", handlers.Show)
[[frameworks.routes]]
files = "*.go"                          # file-name glob (the project tree, .gitignore respected)
pattern = '\.(GET|POST|PUT|PATCH|DELETE|Any)\(\s*"([^"]*)"\s*,\s*([\w.]+)'
method = 1                              # a group number, or fixed text: method = "GET"
path = 2
handler = 3                             # optional; name = <group> too
prefix = ""                             # optional, prepended to every path

# Or from a tool: `rails routes` prints one route per line.
[[frameworks.routes]]
run = "ruby bin/rails routes"
pattern = '^\s*(\w*)\s+(GET|POST|PUT|PATCH|DELETE)\s+(\S+?)(?:\(\.:format\))?\s+(\S+#\S+)'
name = 1
method = 2
path = 3
handler = 4
```

Route groups: `group` is a regex whose captures 1, 2 and 3 are the new variable, its parent and the prefix
(`group = '(\w+)\s*:?=\s*(\w+)\.Group\(\s*"([^"]*)"'` for Gin / Echo / Fiber), and `receiver` names the capture
holding the variable a route is declared on (`api` in `api.GET(…)`); nested groups add up (`/api` + `/v1`).

Bundled plugins update themselves when Phorge ships a newer version (by `version`); bump it when you change one.

Parameters are normalised to `{name}` whatever the framework writes (`:id`, `<id>`, `<int:id>`, `*rest`, `{id}`).
Methods `ANY` / `All` / empty mean any method. The framework view lists the routes: filter them, click one to jump to
its declaration, and use **Export ▾** for a Postman collection, OpenAPI 3 (YAML / JSON), a `.http` file or a Markdown
API reference. The **API: Export Routes…** commands work the same in these projects. Route rules ship for Gin, Echo, Fiber, Chi,
Gorilla Mux, Beego, Buffalo, Axum, Actix Web, Rocket, Rails and CakePHP: copy one as a starting point.

## Commands, snippets and WebAssembly

See the **Plugins** section of the [README](../README.md#plugins) for `[[commands]]` (placeholders, input and output
modes, key bindings), `[[on_save]]`, `templates` and WebAssembly modules.

## Sharing a plugin

Publish the plugin folder as a Git repository, or as a `.zip` / `.tar.gz` (a top folder inside the archive is fine).
Others install it from **Plugins > Manage Plugins > Community** with the URL or a local path. Before anything is
copied, Phorge shows what the plugin adds, and every program it would run: its commands, on-save hooks, language
servers and framework consoles. Plugins that only bring themes, icons, snippets or languages are marked as
running nothing. Installed plugins remember their source, so **Update…** fetches them again.

### Community indexes

An index is a TOML file listing plugins; users add its URL (or a local path) in the Community section.

```toml
[[plugin]]
name = "Ruby & Rails"                 # must match the plugin's `name`
description = "Ruby highlighting, Rails detection and commands."
author = "Phorge community"
version = "1.0.0"                     # newer than the installed version: Update… is offered
source = "https://github.com/you/phorge-ruby.git"   # Git URL, archive URL, or a path relative to the index
kinds = ["language", "framework"]     # free-form tags shown in the list
homepage = "https://github.com/you/phorge-ruby"
```

[`community/index.toml`](../community/index.toml) is a working example: add its path as an index to try the example
plugins. To run a community index, host such a file (for example in a Git repository, using its raw URL) and accept
plugin entries as pull requests.

## Checking a plugin

**Plugins > Reload** reports manifest errors in Settings: unknown keys, missing files, a language without extensions,
a framework without a detect rule, or an icon image that does not exist.
