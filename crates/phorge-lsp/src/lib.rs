//! A minimal, robust Language Server Protocol client.
//!
//! The IDE does not reimplement PHP semantics: it delegates them to any
//! standards-compliant PHP language server (Intelephense, Phpactor, ...)
//! running as a child process over stdio. Responses arrive asynchronously
//! on a channel so the UI thread never blocks.

mod transport;
pub mod uri;

use std::collections::HashMap;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, unbounded};
pub use lsp_types;
use lsp_types::{
    ClientCapabilities, CompletionClientCapabilities, CompletionItem, CompletionItemCapability,
    CompletionResponse, Diagnostic, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DidSaveTextDocumentParams, GotoDefinitionResponse, Hover,
    HoverClientCapabilities, HoverContents, InitializeParams, Location, MarkedString, MarkupKind,
    Position, PublishDiagnosticsClientCapabilities, TextDocumentClientCapabilities,
    TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem,
    TextDocumentPositionParams, Uri, VersionedTextDocumentIdentifier, WorkspaceFolder,
};
use lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, RenameClientCapabilities, TextDocumentEdit,
    TextEdit, WorkspaceClientCapabilities, WorkspaceEdit, WorkspaceEditClientCapabilities,
};
use serde_json::{Value, json};

/// Events delivered to the UI thread.
#[derive(Debug, Clone)]
pub enum LspEvent {
    Ready {
        server_name: String,
    },
    Completion {
        request: i64,
        items: Vec<CompletionItem>,
    },
    Hover {
        request: i64,
        markdown: String,
    },
    References {
        request: i64,
        /// Every use of the symbol, declaration included; empty if none.
        locations: Vec<Location>,
    },
    Rename {
        request: i64,
        /// Per-file edits; empty when the symbol cannot be renamed.
        files: Vec<(Uri, Vec<TextEdit>)>,
    },
    Definition {
        request: i64,
        locations: Vec<Location>,
    },
    Diagnostics {
        uri: Uri,
        diagnostics: Vec<Diagnostic>,
    },
    Log(String),
    Exited(String),
}

#[derive(Debug, Clone, Copy)]
enum Pending {
    Initialize,
    Completion,
    Hover,
    Definition,
    Rename,
    References,
    Shutdown,
}

/// Handle to a running language server. Dropping it shuts the server down.
pub struct LspClient {
    stdin: Arc<Mutex<ChildStdin>>,
    child: Child,
    next_id: AtomicI64,
    pending: Arc<Mutex<HashMap<i64, Pending>>>,
}

impl std::fmt::Debug for LspClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspClient")
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

impl LspClient {
    pub fn spawn(
        command: &str,
        args: &[String],
        root: &Path,
        initialization_options: Option<Value>,
    ) -> Result<(Self, Receiver<LspEvent>)> {
        let mut cmd = resolve_command(command);
        cmd.args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_console_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("cannot start language server `{command}`"))?;

        let stdin = Arc::new(Mutex::new(child.stdin.take().context("no stdin")?));
        let stdout = child.stdout.take().context("no stdout")?;
        let stderr = child.stderr.take().context("no stderr")?;
        let (tx, rx) = unbounded();
        let pending: Arc<Mutex<HashMap<i64, Pending>>> = Arc::default();

        {
            let tx = tx.clone();
            thread::Builder::new()
                .name("lsp-stderr".into())
                .spawn(move || {
                    use std::io::BufRead;
                    for line in std::io::BufReader::new(stderr)
                        .lines()
                        .map_while(Result::ok)
                    {
                        let _ = tx.send(LspEvent::Log(line));
                    }
                })?;
        }
        {
            let (tx, pending, stdin) = (tx.clone(), pending.clone(), stdin.clone());
            thread::Builder::new()
                .name("lsp-reader".into())
                .spawn(move || reader_loop(stdout, &tx, &pending, &stdin))?;
        }

        let client = Self {
            stdin,
            child,
            next_id: AtomicI64::new(1),
            pending,
        };
        let root_uri = uri::from_path(root)?;
        #[allow(deprecated)] // root_uri is still read by many servers
        let params = InitializeParams {
            process_id: Some(std::process::id()),
            root_uri: Some(root_uri.clone()),
            workspace_folders: Some(vec![WorkspaceFolder {
                uri: root_uri,
                name: root
                    .file_name()
                    .map_or_else(|| "root".into(), |n| n.to_string_lossy().into()),
            }]),
            initialization_options,
            capabilities: client_capabilities(),
            ..Default::default()
        };
        client.request(
            Pending::Initialize,
            "initialize",
            serde_json::to_value(params)?,
        )?;
        Ok((client, rx))
    }

    pub fn did_open(&self, uri: &Uri, text: &str, version: i32) -> Result<()> {
        self.notify(
            "textDocument/didOpen",
            DidOpenTextDocumentParams {
                text_document: TextDocumentItem {
                    uri: uri.clone(),
                    language_id: "php".into(),
                    version,
                    text: text.into(),
                },
            },
        )
    }

    /// Full-document sync: simple and robust; PHP files are small enough.
    pub fn did_change(&self, uri: &Uri, text: &str, version: i32) -> Result<()> {
        self.notify(
            "textDocument/didChange",
            DidChangeTextDocumentParams {
                text_document: VersionedTextDocumentIdentifier {
                    uri: uri.clone(),
                    version,
                },
                content_changes: vec![TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text: text.into(),
                }],
            },
        )
    }

    pub fn did_save(&self, uri: &Uri) -> Result<()> {
        self.notify(
            "textDocument/didSave",
            DidSaveTextDocumentParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                text: None,
            },
        )
    }

    pub fn did_close(&self, uri: &Uri) -> Result<()> {
        self.notify(
            "textDocument/didClose",
            DidCloseTextDocumentParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
            },
        )
    }

    pub fn completion(&self, uri: &Uri, line: u32, character: u32) -> Result<i64> {
        self.request(
            Pending::Completion,
            "textDocument/completion",
            position(uri, line, character),
        )
    }

    pub fn hover(&self, uri: &Uri, line: u32, character: u32) -> Result<i64> {
        self.request(
            Pending::Hover,
            "textDocument/hover",
            position(uri, line, character),
        )
    }

    /// `textDocument/references`, including the declaration.
    pub fn references(&self, uri: &Uri, line: u32, character: u32) -> Result<i64> {
        let mut params = position(uri, line, character);
        params["context"] = json!({ "includeDeclaration": true });
        self.request(Pending::References, "textDocument/references", params)
    }

    pub fn rename(&self, uri: &Uri, line: u32, character: u32, new_name: &str) -> Result<i64> {
        let mut params = position(uri, line, character);
        params["newName"] = Value::String(new_name.to_owned());
        self.request(Pending::Rename, "textDocument/rename", params)
    }

    pub fn definition(&self, uri: &Uri, line: u32, character: u32) -> Result<i64> {
        self.request(
            Pending::Definition,
            "textDocument/definition",
            position(uri, line, character),
        )
    }

    fn request(&self, kind: Pending, method: &str, params: Value) -> Result<i64> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.pending).insert(id, kind);
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        Ok(id)
    }

    fn notify(&self, method: &str, params: impl serde::Serialize) -> Result<()> {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    fn send(&self, msg: &Value) -> Result<()> {
        transport::write_message(&mut *lock(&self.stdin), msg)
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        let _ = self.request(Pending::Shutdown, "shutdown", Value::Null);
        let _ = self.send(&json!({ "jsonrpc": "2.0", "method": "exit" }));
        // Give the server a moment to exit cleanly, then make sure it is gone.
        for _ in 0..20 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(std::time::Duration::from_millis(25));
        }
        let _ = self.child.kill();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn position(uri: &Uri, line: u32, character: u32) -> Value {
    serde_json::to_value(TextDocumentPositionParams {
        text_document: TextDocumentIdentifier { uri: uri.clone() },
        position: Position { line, character },
    })
    .unwrap_or(Value::Null)
}

fn client_capabilities() -> ClientCapabilities {
    ClientCapabilities {
        text_document: Some(TextDocumentClientCapabilities {
            completion: Some(CompletionClientCapabilities {
                completion_item: Some(CompletionItemCapability {
                    snippet_support: Some(false),
                    documentation_format: Some(vec![MarkupKind::PlainText, MarkupKind::Markdown]),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            hover: Some(HoverClientCapabilities {
                content_format: Some(vec![MarkupKind::Markdown, MarkupKind::PlainText]),
                ..Default::default()
            }),
            publish_diagnostics: Some(PublishDiagnosticsClientCapabilities::default()),
            rename: Some(RenameClientCapabilities::default()),
            references: Some(lsp_types::ReferenceClientCapabilities::default()),
            ..Default::default()
        }),
        workspace: Some(WorkspaceClientCapabilities {
            workspace_edit: Some(WorkspaceEditClientCapabilities {
                document_changes: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn reader_loop(
    stdout: std::process::ChildStdout,
    tx: &Sender<LspEvent>,
    pending: &Mutex<HashMap<i64, Pending>>,
    stdin: &Mutex<ChildStdin>,
) {
    let mut reader = std::io::BufReader::new(stdout);
    loop {
        let msg = match transport::read_message(&mut reader) {
            Ok(Some(msg)) => msg,
            Ok(None) => {
                let _ = tx.send(LspEvent::Exited("language server closed its output".into()));
                return;
            }
            Err(e) => {
                let _ = tx.send(LspEvent::Exited(format!(
                    "language server protocol error: {e:#}"
                )));
                return;
            }
        };
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
        match (id, method) {
            // Server -> client request: answer so the server never waits on us.
            (Some(id), Some(method)) => {
                let result = match method.as_str() {
                    "workspace/configuration" => {
                        let n = msg["params"]["items"].as_array().map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; n])
                    }
                    _ => Value::Null,
                };
                let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                let _ = transport::write_message(&mut *lock(stdin), &reply);
            }
            (None, Some(method)) => handle_notification(&method, &msg["params"], tx),
            (Some(id), None) => {
                let Some(id) = id.as_i64() else { continue };
                let Some(kind) = lock(pending).remove(&id) else {
                    continue;
                };
                if let Some(err) = msg.get("error") {
                    let _ = tx.send(LspEvent::Log(format!("request {id} failed: {err}")));
                }
                // On error `result` is null, which still yields an (empty) answer.
                if let Some(event) = handle_response(kind, id, msg["result"].clone(), stdin) {
                    let _ = tx.send(event);
                }
            }
            (None, None) => {}
        }
    }
}

fn handle_notification(method: &str, params: &Value, tx: &Sender<LspEvent>) {
    match method {
        "textDocument/publishDiagnostics" => {
            if let Ok(p) =
                serde_json::from_value::<lsp_types::PublishDiagnosticsParams>(params.clone())
            {
                let _ = tx.send(LspEvent::Diagnostics {
                    uri: p.uri,
                    diagnostics: p.diagnostics,
                });
            }
        }
        "window/logMessage" | "window/showMessage" => {
            if let Some(m) = params["message"].as_str() {
                let _ = tx.send(LspEvent::Log(m.to_owned()));
            }
        }
        _ => {}
    }
}

fn handle_response(
    kind: Pending,
    id: i64,
    result: Value,
    stdin: &Mutex<ChildStdin>,
) -> Option<LspEvent> {
    // Every request gets an event, even for a null/error result, so the UI
    // can always clear its pending state.
    match kind {
        Pending::Initialize => {
            let name = result["serverInfo"]["name"]
                .as_str()
                .unwrap_or("language server")
                .to_owned();
            let note = json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} });
            let _ = transport::write_message(&mut *lock(stdin), &note);
            Some(LspEvent::Ready { server_name: name })
        }
        Pending::Completion => {
            let items = match parse::<CompletionResponse>(result) {
                Some(CompletionResponse::Array(items)) => items,
                Some(CompletionResponse::List(list)) => list.items,
                None => Vec::new(),
            };
            Some(LspEvent::Completion { request: id, items })
        }
        Pending::Hover => {
            let markdown = parse::<Hover>(result)
                .map(|h| hover_to_text(h.contents))
                .unwrap_or_default();
            Some(LspEvent::Hover {
                request: id,
                markdown,
            })
        }
        Pending::Definition => {
            let locations = match parse::<GotoDefinitionResponse>(result) {
                None => Vec::new(),
                Some(GotoDefinitionResponse::Scalar(l)) => vec![l],
                Some(GotoDefinitionResponse::Array(ls)) => ls,
                Some(GotoDefinitionResponse::Link(links)) => links
                    .into_iter()
                    .map(|l| Location {
                        uri: l.target_uri,
                        range: l.target_selection_range,
                    })
                    .collect(),
            };
            Some(LspEvent::Definition {
                request: id,
                locations,
            })
        }
        Pending::Rename => {
            let files = parse::<WorkspaceEdit>(result)
                .map(workspace_edit_files)
                .unwrap_or_default();
            Some(LspEvent::Rename { request: id, files })
        }
        Pending::References => {
            let locations = parse::<Vec<Location>>(result).unwrap_or_default();
            Some(LspEvent::References {
                request: id,
                locations,
            })
        }
        Pending::Shutdown => None,
    }
}

fn parse<T: serde::de::DeserializeOwned>(result: Value) -> Option<T> {
    serde_json::from_value::<Option<T>>(result).ok().flatten()
}

/// Flattens both `WorkspaceEdit` shapes (`changes` map and `documentChanges`)
/// into text edits per file. File create/rename/delete operations are skipped.
pub fn workspace_edit_files(edit: WorkspaceEdit) -> Vec<(Uri, Vec<TextEdit>)> {
    let mut files: Vec<(Uri, Vec<TextEdit>)> = Vec::new();
    let mut push = |uri: Uri, edits: Vec<TextEdit>| match files.iter_mut().find(|(u, _)| *u == uri)
    {
        Some((_, existing)) => existing.extend(edits),
        None => files.push((uri, edits)),
    };
    let text_edits = |doc: TextDocumentEdit| {
        let edits = doc
            .edits
            .into_iter()
            .map(|e| match e {
                OneOf::Left(e) => e,
                OneOf::Right(annotated) => annotated.text_edit,
            })
            .collect();
        (doc.text_document.uri, edits)
    };
    match edit.document_changes {
        Some(DocumentChanges::Edits(docs)) => {
            for doc in docs {
                let (u, e) = text_edits(doc);
                push(u, e);
            }
        }
        Some(DocumentChanges::Operations(ops)) => {
            for op in ops {
                if let DocumentChangeOperation::Edit(doc) = op {
                    let (u, e) = text_edits(doc);
                    push(u, e);
                }
            }
        }
        None => {
            let mut changes: Vec<_> = edit.changes.unwrap_or_default().into_iter().collect();
            changes.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
            for (u, e) in changes {
                push(u, e);
            }
        }
    }
    files
}

fn hover_to_text(contents: HoverContents) -> String {
    let marked = |m: MarkedString| match m {
        MarkedString::String(s) => s,
        MarkedString::LanguageString(ls) => format!("```{}\n{}\n```", ls.language, ls.value),
    };
    match contents {
        HoverContents::Scalar(m) => marked(m),
        HoverContents::Array(ms) => ms.into_iter().map(marked).collect::<Vec<_>>().join("\n\n"),
        HoverContents::Markup(m) => m.value,
    }
}

/// On Windows, npm-installed servers are `.cmd` shims that need `cmd /C`.
fn resolve_command(command: &str) -> Command {
    if cfg!(windows) && !command.contains(['/', '\\']) && !command.ends_with(".exe") {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    } else {
        Command::new(command)
    }
}

#[cfg(windows)]
fn hide_console_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console_window(_: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_edits_are_flattened_from_both_shapes() {
        let changes = json!({ "changes": {
            "file:///b.php": [{ "range": { "start": {"line":0,"character":0}, "end": {"line":0,"character":1} }, "newText": "x" }],
            "file:///a.php": []
        }});
        let files = workspace_edit_files(serde_json::from_value(changes).unwrap());
        assert_eq!(
            files.iter().map(|(u, _)| u.as_str()).collect::<Vec<_>>(),
            ["file:///a.php", "file:///b.php"]
        );

        let docs = json!({ "documentChanges": [
            { "textDocument": { "uri": "file:///a.php", "version": 1 }, "edits": [
                { "range": { "start": {"line":1,"character":0}, "end": {"line":1,"character":2} }, "newText": "$b" }]},
            { "kind": "create", "uri": "file:///new.php" },
            { "textDocument": { "uri": "file:///a.php", "version": 1 }, "edits": [
                { "range": { "start": {"line":3,"character":0}, "end": {"line":3,"character":2} }, "newText": "$b" }]}
        ]});
        let files = workspace_edit_files(serde_json::from_value(docs).unwrap());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].1.len(), 2);
    }
}
