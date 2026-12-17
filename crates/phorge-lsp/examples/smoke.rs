//! Manual check against a real server:
//! `cargo run -p phorge-lsp --example smoke -- <server-cmd> <project-dir> <file> <line> <col>`

use std::time::{Duration, Instant};

use phorge_lsp::{LspClient, LspEvent, uri};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, root, file) = (
        &a[0],
        std::path::Path::new(&a[1]),
        std::path::Path::new(&a[2]),
    );
    let (line, col): (u32, u32) = (a[3].parse()?, a[4].parse()?);
    // Optional 6th argument: initializationOptions as JSON.
    let init = a.get(5).and_then(|j| serde_json::from_str(j).ok());
    let (client, rx) = {
        // `tsc` (TypeScript 7) takes `--lsp --stdio`; others `--stdio`.
        let args: Vec<String> = match cmd.as_str() {
            "tsc" => vec!["--lsp".into(), "--stdio".into()],
            "gopls" => Vec::new(),
            _ => vec!["--stdio".into()],
        };
        LspClient::spawn(cmd, &args, root, init)?
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let text = std::fs::read_to_string(file)?;
    let u = uri::from_path(file)?;
    let mut stage = 0;
    while Instant::now() < deadline {
        let Ok(ev) = rx.recv_timeout(Duration::from_millis(500)) else {
            continue;
        };
        match ev {
            LspEvent::Ready { server_name } => {
                println!("ready: {server_name}");
                let lang = match file.extension().and_then(|e| e.to_str()) {
                    Some("tsx") => "typescriptreact",
                    Some("jsx") => "javascriptreact",
                    Some("ts") => "typescript",
                    Some("js") => "javascript",
                    Some("go") => "go",
                    Some("py") => "python",
                    _ => "php",
                };
                client.did_open(&u, lang, &text, 1)?;
                std::thread::sleep(Duration::from_secs(3)); // let it index
                client.completion(&u, line, col)?;
                client.definition(&u, line, col.saturating_sub(1))?;
                client.hover(&u, line, col.saturating_sub(1))?;
                client.rename(&u, line, col.saturating_sub(1), "welcome")?;
                client.references(&u, line, col.saturating_sub(1))?;
                client.formatting(&u, 4, true)?;
                client.workspace_symbols("User")?;
                // Inside `new User('Ada', |...)` on line 11.
                client.signature_help(&u, 10, 29)?;
                client.inlay_hints(&u, 0, 20)?;
            }
            LspEvent::Completion { items, .. } => {
                println!(
                    "completion: {:?}",
                    items.iter().take(8).map(|i| &i.label).collect::<Vec<_>>()
                );
                stage += 1;
            }
            LspEvent::Definition { locations, .. } => {
                println!(
                    "definition: {:?}",
                    locations
                        .iter()
                        .map(|l| (uri::to_path(&l.uri), l.range.start))
                        .collect::<Vec<_>>()
                );
                stage += 1;
            }
            LspEvent::Hover { markdown, .. } => {
                println!(
                    "hover: {}",
                    markdown.lines().take(3).collect::<Vec<_>>().join(" | ")
                );
                stage += 1;
            }
            LspEvent::References { locations, .. } => {
                for l in &locations {
                    println!(
                        "reference: {}:{}",
                        l.uri.as_str().rsplit('/').next().unwrap_or(""),
                        l.range.start.line + 1
                    );
                }
                stage += 1;
            }
            LspEvent::Rename { files, .. } => {
                println!("rename: {} files", files.len());
                for (u, edits) in &files {
                    println!("rename: {} edits in {}", edits.len(), u.as_str());
                }
                stage += 1;
            }
            LspEvent::Diagnostics { diagnostics, .. } => {
                println!("diagnostics: {}", diagnostics.len())
            }
            LspEvent::Exited(r) => anyhow::bail!("exited: {r}"),
            LspEvent::Log(l) if l.contains("failed") => println!("log: {l}"),
            LspEvent::Formatting { edits, .. } => {
                println!("formatting: {} edit(s)", edits.len());
                stage += 1;
            }
            LspEvent::WorkspaceSymbols { symbols, .. } => {
                println!(
                    "workspace symbols: {:?}",
                    symbols.iter().map(|s| &s.name).collect::<Vec<_>>()
                );
                stage += 1;
            }
            LspEvent::SignatureHelp { help, .. } => {
                let h = help.as_ref();
                println!(
                    "signature: {:?} active param {:?}",
                    h.and_then(|h| h.signatures.first()).map(|s| &s.label),
                    h.and_then(|h| h.active_parameter)
                );
                stage += 1;
            }
            LspEvent::InlayHints { hints, .. } => {
                println!("inlay hints: {}", hints.len());
                stage += 1;
            }
            LspEvent::Log(_) => {}
            _ => {}
        }
        if stage == 9 {
            return Ok(());
        }
    }
    anyhow::bail!("timed out (stage {stage})")
}
