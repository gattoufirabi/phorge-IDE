//! A minimal, robust Language Server Protocol client.
//!
//! The IDE does not reimplement PHP semantics: it delegates them to any
//! standards-compliant PHP language server (Intelephense, Phpactor, ...)
//! running as a child process over stdio. Responses arrive asynchronously
//! on a channel so the UI thread never blocks.

mod transport;
pub mod uri;

use std::collections::{HashMap, HashSet};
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
use lsp_types::{CodeAction, CodeActionOrCommand, Range, SymbolKind, WorkspaceSymbolResponse};
use lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, RenameClientCapabilities, TextDocumentEdit,
    TextEdit, WorkspaceClientCapabilities, WorkspaceEdit, WorkspaceEditClientCapabilities,
};
use serde_json::{Value, json};

/// Events delivered to the UI thread.
#[derive(Debug, Clone)]
pub enum LspEvent {
    SignatureHelp {
        request: i64,
        help: Option<lsp_types::SignatureHelp>,
    },
    InlayHints {
        request: i64,
        hints: Vec<lsp_types::InlayHint>,
    },
    Formatting {
        request: i64,
        edits: Vec<TextEdit>,
    },
    CodeActions {
        request: i64,
        actions: Vec<CodeActionOrCommand>,
    },
    /// A `codeAction/resolve` answer (the action now carries its edit).
    CodeActionResolved {
        request: i64,
        action: Option<Box<CodeAction>>,
    },
    WorkspaceSymbols {
        request: i64,
        symbols: Vec<SymbolHit>,
    },
    /// The server asked us to apply an edit (`workspace/applyEdit`),
    /// e.g. after executing a code-action command.
    ApplyEdit {
        files: Vec<(Uri, Vec<TextEdit>)>,
    },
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
    Implementation,
    SignatureHelp,
    InlayHints,
    Formatting,
    CodeAction,
    CodeActionResolve,
    WorkspaceSymbol,
    ExecuteCommand,
    Shutdown,
}

/// Handle to a running language server. Dropping it shuts the server down.
pub struct LspClient {
    stdin: Arc<Mutex<ChildStdin>>,
    child: Child,
    pending: Arc<Mutex<PendingMap>>,
    /// Methods this server has refused or does not advertise; never sent again.
    unsupported: Arc<Mutex<HashSet<&'static str>>>,
    /// Answers to `workspace/configuration`, by section (`python.pythonPath`…).
    settings: Arc<Mutex<Value>>,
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
        let pending: Arc<Mutex<PendingMap>> = Arc::default();
        let unsupported: Arc<Mutex<HashSet<&'static str>>> = Arc::default();
        let settings: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({})));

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
            let (tx, pending, stdin, settings, unsupported) = (
                tx.clone(),
                pending.clone(),
                stdin.clone(),
                settings.clone(),
                unsupported.clone(),
            );
            thread::Builder::new()
                .name("lsp-reader".into())
                .spawn(move || {
                    reader_loop(stdout, &tx, &pending, &stdin, &settings, &unsupported);
                })?;
        }

        let client = Self {
            stdin,
            child,
            pending,
            unsupported,
            settings,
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

    /// Settings handed to the server when it asks (`workspace/configuration`),
    /// e.g. `{"python": {"pythonPath": "…"}}`. Set right after spawning.
    pub fn set_settings(&self, settings: Value) {
        *lock(&self.settings) = settings;
    }

    /// Tells the server its settings changed, so it asks again
    /// (`workspace/configuration`) and re-checks open files.
    pub fn did_change_configuration(&self) -> Result<()> {
        let settings = lock(&self.settings).clone();
        self.notify(
            "workspace/didChangeConfiguration",
            json!({ "settings": settings }),
        )
    }

    pub fn did_open(&self, uri: &Uri, language_id: &str, text: &str, version: i32) -> Result<()> {
        self.notify(
            "textDocument/didOpen",
            DidOpenTextDocumentParams {
                text_document: TextDocumentItem {
                    uri: uri.clone(),
                    language_id: language_id.into(),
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

    pub fn formatting(&self, uri: &Uri, tab_size: u32, insert_spaces: bool) -> Result<i64> {
        let params = json!({
            "textDocument": { "uri": uri },
            "options": { "tabSize": tab_size, "insertSpaces": insert_spaces,
                         "trimTrailingWhitespace": true, "insertFinalNewline": true },
        });
        self.request(Pending::Formatting, "textDocument/formatting", params)
    }

    /// Code actions for a range, given the diagnostics that overlap it.
    pub fn code_actions(
        &self,
        uri: &Uri,
        range: Range,
        diagnostics: Vec<Diagnostic>,
    ) -> Result<i64> {
        let params = json!({
            "textDocument": { "uri": uri },
            "range": range,
            "context": { "diagnostics": diagnostics },
        });
        self.request(Pending::CodeAction, "textDocument/codeAction", params)
    }

    pub fn resolve_code_action(&self, action: &CodeAction) -> Result<i64> {
        self.request(
            Pending::CodeActionResolve,
            "codeAction/resolve",
            serde_json::to_value(action)?,
        )
    }

    pub fn execute_command(&self, command: &lsp_types::Command) -> Result<i64> {
        let params = json!({ "command": command.command, "arguments": command.arguments });
        self.request(Pending::ExecuteCommand, "workspace/executeCommand", params)
    }

    pub fn workspace_symbols(&self, query: &str) -> Result<i64> {
        self.request(
            Pending::WorkspaceSymbol,
            "workspace/symbol",
            json!({ "query": query }),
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

    /// `textDocument/implementation`; answered as an [`LspEvent::Definition`].
    pub fn implementation(&self, uri: &Uri, line: u32, character: u32) -> Result<i64> {
        self.request(
            Pending::Implementation,
            "textDocument/implementation",
            position(uri, line, character),
        )
    }

    pub fn signature_help(&self, uri: &Uri, line: u32, character: u32) -> Result<i64> {
        self.request(
            Pending::SignatureHelp,
            "textDocument/signatureHelp",
            position(uri, line, character),
        )
    }

    /// Inlay hints for lines `start..end`.
    pub fn inlay_hints(&self, uri: &Uri, start: u32, end: u32) -> Result<i64> {
        let params = json!({
            "textDocument": { "uri": uri },
            "range": { "start": { "line": start, "character": 0 }, "end": { "line": end, "character": 0 } },
        });
        self.request(Pending::InlayHints, "textDocument/inlayHint", params)
    }

    pub fn definition(&self, uri: &Uri, line: u32, character: u32) -> Result<i64> {
        self.request(
            Pending::Definition,
            "textDocument/definition",
            position(uri, line, character),
        )
    }

    fn request(&self, kind: Pending, method: &'static str, params: Value) -> Result<i64> {
        if lock(&self.unsupported).contains(method) {
            anyhow::bail!("`{method}` is not available from this language server");
        }
        // Ids are unique across every server, so responses can't be confused.
        static NEXT_ID: AtomicI64 = AtomicI64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        lock(&self.pending).insert(id, (kind, method));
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
                    snippet_support: Some(true),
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
            implementation: Some(lsp_types::GotoCapability::default()),
            signature_help: Some(lsp_types::SignatureHelpClientCapabilities {
                signature_information: Some(lsp_types::SignatureInformationSettings {
                    documentation_format: Some(vec![MarkupKind::PlainText]),
                    parameter_information: Some(lsp_types::ParameterInformationSettings {
                        label_offset_support: Some(true),
                    }),
                    active_parameter_support: Some(true),
                }),
                ..Default::default()
            }),
            inlay_hint: Some(lsp_types::InlayHintClientCapabilities::default()),
            formatting: Some(lsp_types::DocumentFormattingClientCapabilities::default()),
            code_action: Some(lsp_types::CodeActionClientCapabilities {
                code_action_literal_support: Some(lsp_types::CodeActionLiteralSupport {
                    code_action_kind: lsp_types::CodeActionKindLiteralSupport {
                        value_set: [
                            "",
                            "quickfix",
                            "refactor",
                            "refactor.extract",
                            "refactor.inline",
                            "refactor.rewrite",
                            "source",
                            "source.organizeImports",
                        ]
                        .map(String::from)
                        .to_vec(),
                    },
                }),
                resolve_support: Some(lsp_types::CodeActionCapabilityResolveSupport {
                    properties: vec!["edit".into()],
                }),
                data_support: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        }),
        workspace: Some(WorkspaceClientCapabilities {
            apply_edit: Some(true),
            configuration: Some(true),
            symbol: Some(lsp_types::WorkspaceSymbolClientCapabilities::default()),
            execute_command: Some(lsp_types::DynamicRegistrationClientCapabilities::default()),
            workspace_edit: Some(WorkspaceEditClientCapabilities {
                document_changes: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The value at a dotted `section` of the settings (`null` if absent).
fn config_section(all: &Value, section: Option<&str>) -> Value {
    let Some(section) = section.filter(|s| !s.is_empty()) else {
        return all.clone();
    };
    section
        .split('.')
        .try_fold(all, |v, k| v.get(k))
        .cloned()
        .unwrap_or(Value::Null)
}

type PendingMap = HashMap<i64, (Pending, &'static str)>;

/// Requests Phorge can live without; turned off for good when refused.
fn optional_feature(method: &str) -> bool {
    !matches!(method, "initialize" | "shutdown")
}

fn reader_loop(
    stdout: std::process::ChildStdout,
    tx: &Sender<LspEvent>,
    pending: &Mutex<PendingMap>,
    stdin: &Mutex<ChildStdin>,
    settings: &Mutex<Value>,
    unsupported: &Mutex<HashSet<&'static str>>,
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
                    "workspace/applyEdit" => {
                        let files =
                            serde_json::from_value::<WorkspaceEdit>(msg["params"]["edit"].clone())
                                .map(workspace_edit_files)
                                .unwrap_or_default();
                        let _ = tx.send(LspEvent::ApplyEdit { files });
                        json!({ "applied": true })
                    }
                    "workspace/configuration" => {
                        let all = lock(settings).clone();
                        let items = msg["params"]["items"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        Value::Array(
                            items
                                .iter()
                                .map(|it| config_section(&all, it["section"].as_str()))
                                .collect(),
                        )
                    }
                    _ => Value::Null,
                };
                let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                let _ = transport::write_message(&mut *lock(stdin), &reply);
            }
            (None, Some(method)) => handle_notification(&method, &msg["params"], tx),
            (Some(id), None) => {
                let Some(id) = id.as_i64() else { continue };
                let Some((kind, method)) = lock(pending).remove(&id) else {
                    continue;
                };
                if let Some(err) = msg.get("error") {
                    // "Method not found" / "request failed" (e.g. a feature
                    // that needs a paid licence): stop asking for it.
                    let code = err["code"].as_i64();
                    let licence = code == Some(-32803)
                        && err["message"].as_str().is_some_and(|m| m.contains("icen"));
                    if (code == Some(-32601) || licence) && optional_feature(method) {
                        if lock(unsupported).insert(method) {
                            let why = err["message"].as_str().unwrap_or("unsupported");
                            let _ = tx.send(LspEvent::Log(format!(
                                "{method} is not available from this server ({why}); turned off"
                            )));
                        }
                    } else {
                        let _ = tx.send(LspEvent::Log(format!("request {id} failed: {err}")));
                    }
                    // A server that cannot initialise is not usable.
                    if matches!(kind, Pending::Initialize) {
                        let why = err["message"]
                            .as_str()
                            .unwrap_or("initialize failed")
                            .to_owned();
                        let _ = tx.send(LspEvent::Exited(why));
                        continue;
                    }
                }
                if matches!(kind, Pending::Initialize) {
                    let caps = &msg["result"]["capabilities"];
                    for (method, cap) in [
                        ("textDocument/inlayHint", "inlayHintProvider"),
                        ("textDocument/signatureHelp", "signatureHelpProvider"),
                    ] {
                        if caps[cap].is_null() || caps[cap] == false {
                            lock(unsupported).insert(method);
                        }
                    }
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
        Pending::SignatureHelp => Some(LspEvent::SignatureHelp {
            request: id,
            help: parse::<lsp_types::SignatureHelp>(result),
        }),
        Pending::InlayHints => Some(LspEvent::InlayHints {
            request: id,
            hints: parse::<Vec<lsp_types::InlayHint>>(result).unwrap_or_default(),
        }),
        Pending::Definition | Pending::Implementation => {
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
        Pending::Formatting => {
            let edits = parse::<Vec<TextEdit>>(result).unwrap_or_default();
            Some(LspEvent::Formatting { request: id, edits })
        }
        Pending::CodeAction => {
            let actions = parse::<Vec<CodeActionOrCommand>>(result).unwrap_or_default();
            Some(LspEvent::CodeActions {
                request: id,
                actions,
            })
        }
        Pending::CodeActionResolve => Some(LspEvent::CodeActionResolved {
            request: id,
            action: parse::<CodeAction>(result).map(Box::new),
        }),
        Pending::WorkspaceSymbol => {
            let symbols = parse::<WorkspaceSymbolResponse>(result)
                .map(symbol_hits)
                .unwrap_or_default();
            Some(LspEvent::WorkspaceSymbols {
                request: id,
                symbols,
            })
        }
        Pending::ExecuteCommand | Pending::Shutdown => None,
    }
}

/// A workspace symbol, flattened from either response shape.
#[derive(Debug, Clone)]
pub struct SymbolHit {
    pub name: String,
    pub kind: SymbolKind,
    pub container: Option<String>,
    pub uri: Uri,
    /// `None` when the server only knows the file (resolve lazily).
    pub position: Option<Position>,
}

fn symbol_hits(resp: WorkspaceSymbolResponse) -> Vec<SymbolHit> {
    match resp {
        WorkspaceSymbolResponse::Flat(infos) => infos
            .into_iter()
            .map(|s| SymbolHit {
                name: s.name,
                kind: s.kind,
                container: s.container_name,
                uri: s.location.uri,
                position: Some(s.location.range.start),
            })
            .collect(),
        WorkspaceSymbolResponse::Nested(syms) => syms
            .into_iter()
            .map(|s| {
                let (uri, position) = match s.location {
                    OneOf::Left(l) => (l.uri, Some(l.range.start)),
                    OneOf::Right(w) => (w.uri, None),
                };
                SymbolHit {
                    name: s.name,
                    kind: s.kind,
                    container: s.container_name,
                    uri,
                    position,
                }
            })
            .collect(),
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
    fn configuration_sections_are_looked_up_by_path() {
        let all = json!({"python": {"pythonPath": "/py"}, "intelephense": {"environment": {"phpVersion": "8.3.0"}}});
        assert_eq!(
            config_section(&all, Some("python")),
            json!({"pythonPath": "/py"})
        );
        assert_eq!(
            config_section(&all, Some("intelephense.environment.phpVersion")),
            json!("8.3.0")
        );
        assert_eq!(config_section(&all, Some("gopls")), Value::Null);
        assert_eq!(config_section(&all, None), all);
    }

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
