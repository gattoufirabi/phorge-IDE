# About Phorge

> **Phorge is an experiment.** It was built to test how far AI coding assistants can go on a large, real-world
> project. It is a personal tool, made for my own use. It is not a product, it has no support, and it makes no
> promise of stability or of future work.

## Why it exists

I work mostly with PHP in a JetBrains IDE. Phorge started from a question: could an AI coding assistant, guided by
plain requests, build an IDE with the same main features but a more customizable interface? Can it do so in Rust,
following good practices?

The project is the answer, as it stands. Almost all of its code, tests, documentation and packaging were written by
an AI assistant (Claude, in Claude Code). My part was to give the direction, try it, and report what was broken or
missing. The Git history is the record of that work: each commit is one request or one fix.

## What that means for you

- **Use it at your own risk.** Phorge edits files, runs commands (Git, Composer, Docker, deploy scripts…) and installs
  tools when you ask it to. It is tested (unit tests, headless UI tests), but it has not been used widely or audited.
  Keep your projects under version control.
- **No support, no roadmap promise.** Issues and ideas may be read, but nothing will necessarily be fixed or added.
- **Not affiliated with JetBrains** or any other IDE vendor. PhpStorm and WebStorm are cited only as the tools Phorge
  was compared against. Phorge has its own name, logo and code, and it does not use their code or assets.
- **The license is MIT** (see [LICENSE](../LICENSE)): you may use, copy, change and share the code freely, with no
  warranty.

## What was tested

The experiment looked at more than the size of the code that was written:

- **Scope.** The test was to cover a real IDE's main features: editor, code intelligence via LSP, refactoring,
  debugging (Xdebug), Git, terminal, tests, database, Docker, deployment, frameworks, and plugins.
- **Engineering quality.** The code is a Cargo workspace of small crates with `unsafe` forbidden. Clippy runs clean,
  unit tests cover the logic, and headless UI tests render real frames and check them.
- **Working from feedback.** Many features came from short, informal requests ("the git interface still shows files
  that should be there", "the split view for md is bugged") that the assistant had to investigate and fix.
- **Honesty about limits.** The assistant was asked to report what it could not test or verify, rather than claim
  success.

## Known limits

- Deep code intelligence relies on external language servers (Intelephense, Pyright, gopls, typescript-language-server,
  rust-analyzer…): Phorge does not parse every language semantically itself.
- Several integrations need the matching tools installed (Docker, Composer, PHPUnit, Xdebug, cargo-watch, Air…).
- Plugin route detection uses regular expressions, so unusual code styles can be missed.
- The AI chats were tested against local stand-ins of the Claude and OpenAI APIs, not the paid services, and the Codex
  link was never tried with Codex itself.
- It is mainly used and tested on Windows; Linux builds exist (`.deb`, AppImage) and macOS should build but is
  untested.

## Documents

- [User guide](GUIDE.md): install, first steps, everyday use, customizing.
- [Plugins](PLUGINS.md): writing themes, icon packs, languages, frameworks, routes, commands and snippets.
- [Development](DEVELOPMENT.md): building, testing, the crates and how they fit together.
