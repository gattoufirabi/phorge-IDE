//! The AI panel: Claude Code or Codex in a terminal of its own (they use the
//! user's Claude or ChatGPT account and handle the sign-in themselves), or a
//! chat over an API key. Also the AI settings window.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{Align, Color32, Context, Key, Layout, Modifiers, RichText, ScrollArea, Ui};
use phorge_ai::keys::{self, KeySource};
use phorge_ai::{
    Ai, AiEvent, Decision, Endpoint, McpServer, McpStatus, Provider, Reply, Setup, ToolCall,
    ToolReply, UserMessage, ide_server::IdeServer,
};
use phorge_config::{AiSettings, Assistant, McpServerSettings};

use super::PhorgeApp;
use crate::ai_tools as tools;
use crate::images::Attachment;
use crate::installers::ShellKind;
use crate::terminal::Terminal;
use crate::theme::c32;

/// From the background to the panel.
enum Msg {
    Ai(AiEvent),
    /// Where the key of a provider (at an address) comes from.
    Key(Provider, String, KeySource),
    KeyError(String),
    /// Whether the CLI of an account mode is installed.
    Cli(Assistant, bool),
    /// Claude Code's sign-in; `None`: it could not tell.
    SignIn(Option<tools::SignIn>),
    /// An image prepared for the next message.
    Image(Result<Attachment, String>),
}

/// Relative path, selected lines (from 1), selected text.
type ActiveFile = (String, Option<(usize, usize)>, String);

enum ToolState {
    /// Waiting for the user, who can also allow it for the whole chat.
    Asking {
        reply: Reply<Decision>,
        can_always: bool,
    },
    Running,
    Done(ToolReply),
}

struct ToolEntry {
    call: ToolCall,
    server: Option<String>,
    title: String,
    /// A diff, a command or the input, for the user to judge.
    detail: String,
    state: ToolState,
}

enum Entry {
    User(String, Vec<Attachment>),
    Assistant(String),
    Tool(Box<ToolEntry>),
    Note { text: String, error: bool },
}

pub struct AiState {
    engine: Option<Ai>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,

    /// Account modes.
    pub(super) terminal: Option<(Assistant, Terminal)>,
    pub(super) server: Option<IdeServer>,
    cli_installed: BTreeMap<u8, bool>,
    /// Claude Code's sign-in, once known.
    pub(super) sign_in: Option<tools::SignIn>,

    /// API modes.
    entries: Vec<Entry>,
    input: String,
    /// Images to send with the next message, and how many are being prepared.
    images: Vec<Attachment>,
    preparing: usize,
    /// The running turn, and where its entries start.
    turn: Option<(u64, usize)>,
    /// What the conversation was started with; another one starts a new chat.
    chat_for: Option<(Provider, String, Option<PathBuf>)>,
    /// Send the current file and selection along.
    attach: bool,
    always_edit: bool,
    always_tools: HashSet<String>,
    focus_input: bool,

    pub settings_open: bool,
    key_input: [String; 2],
    key_source: BTreeMap<(u8, String), Option<KeySource>>,
    /// The environment of each MCP server as typed.
    env_text: Vec<String>,
}

impl Default for AiState {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        Self {
            engine: None,
            tx,
            rx,
            terminal: None,
            server: None,
            cli_installed: BTreeMap::new(),
            sign_in: None,
            entries: Vec::new(),
            input: String::new(),
            images: Vec::new(),
            preparing: 0,
            turn: None,
            chat_for: None,
            attach: true,
            always_edit: false,
            always_tools: HashSet::new(),
            focus_input: false,
            settings_open: false,
            key_input: Default::default(),
            key_source: BTreeMap::new(),
            env_text: Vec::new(),
        }
    }
}

impl Drop for AiState {
    fn drop(&mut self) {
        if let Some(s) = &self.server {
            let _ = std::fs::remove_file(s.file().with_extension("claude.json"));
        }
    }
}

impl AiState {
    /// Whether the keyboard belongs to the assistant's terminal.
    pub fn has_focus(&self, ctx: &Context) -> bool {
        self.terminal
            .as_ref()
            .is_some_and(|(_, t)| ctx.memory(|m| m.has_focus(t.id)))
    }

    #[cfg(test)]
    pub fn is_idle(&self) -> bool {
        self.turn.is_none()
    }

    fn note(&mut self, text: impl Into<String>, error: bool) {
        self.entries.push(Entry::Note {
            text: text.into(),
            error,
        });
    }
}

fn label(a: Assistant) -> &'static str {
    match a {
        Assistant::ClaudeCode => "Claude Code (account)",
        Assistant::Codex => "Codex (account)",
        Assistant::ClaudeApi => "Claude API (key)",
        Assistant::OpenaiApi => "OpenAI API (key)",
    }
}

const ASSISTANTS: [Assistant; 4] = [
    Assistant::ClaudeCode,
    Assistant::Codex,
    Assistant::ClaudeApi,
    Assistant::OpenaiApi,
];

/// The models offered; any other name can be typed in the settings.
const CLAUDE_MODELS: [&str; 4] = [
    "claude-opus-5-6",
    "claude-sonnet-5-6",
    "claude-haiku-5-5",
    "claude-fable-5-2",
];
const OPENAI_MODELS: [&str; 4] = [
    "gpt-6.3-astra",
    "gpt-6.2-sol",
    "gpt-6.1-terra",
    "gpt-6-luna",
];
/// Images one message may carry.
const MAX_IMAGES: usize = 10;
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

fn provider_of(a: Assistant) -> Option<Provider> {
    match a {
        Assistant::ClaudeApi => Some(Provider::Claude),
        Assistant::OpenaiApi => Some(Provider::OpenAi),
        _ => None,
    }
}

fn base_url(s: &AiSettings, p: Provider) -> String {
    match p {
        Provider::Claude => String::new(),
        Provider::OpenAi => s.openai_base_url.trim().to_owned(),
    }
}

/// The servers to connect to: enabled, complete, one per name.
fn mcp_servers(s: &AiSettings) -> Vec<McpServer> {
    let mut seen = HashSet::new();
    s.mcp_servers
        .iter()
        .filter(|m| m.enabled && !m.name.trim().is_empty())
        .filter(|m| !m.command.trim().is_empty() || !m.url.trim().is_empty())
        .filter(|m| seen.insert(m.name.trim().to_owned()))
        .map(|m| McpServer {
            name: m.name.trim().to_owned(),
            command: m.command.trim().to_owned(),
            args: m.args.iter().filter(|a| !a.is_empty()).cloned().collect(),
            env: m.env.clone(),
            url: m.url.trim().to_owned(),
            token_env: m.token_env.trim().to_owned(),
        })
        .collect()
}

impl PhorgeApp {
    fn ai_root(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|p| p.root.clone())
    }

    /// The background part, started the first time it is needed.
    fn ai_engine(&mut self, ctx: &Context) -> Result<&mut Ai, String> {
        if self.ai.engine.is_none() {
            let (tx, ctx) = (self.ai.tx.clone(), ctx.clone());
            let ai = Ai::new(move |e| {
                let _ = tx.send(Msg::Ai(e));
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
            self.ai.engine = Some(ai);
        }
        self.ai.engine.as_mut().ok_or_else(|| "not started".into())
    }

    pub(super) fn poll_ai(&mut self, ctx: &Context) {
        let msgs: Vec<Msg> = self.ai.rx.try_iter().collect();
        for m in msgs {
            match m {
                Msg::Key(p, url, source) => {
                    self.ai.key_source.insert((p as u8, url), Some(source));
                }
                Msg::KeyError(e) => self.notify(format!("Could not store the key: {e}")),
                Msg::SignIn(s) => self.ai.sign_in = s,
                Msg::Image(done) => {
                    self.ai.preparing = self.ai.preparing.saturating_sub(1);
                    match done {
                        Ok(_) if self.ai.images.len() >= MAX_IMAGES => {
                            self.notify(format!("At most {MAX_IMAGES} images per message"));
                        }
                        Ok(a) => self.ai.images.push(a),
                        Err(e) => self.notify(format!("Could not attach the image: {e}")),
                    }
                }
                Msg::Cli(a, there) => {
                    self.ai.cli_installed.insert(a as u8, there);
                }
                Msg::Ai(e) => self.ai_event(ctx, e),
            }
        }
    }

    fn ai_event(&mut self, ctx: &Context, e: AiEvent) {
        let current = self.ai.turn.map(|t| t.0);
        match e {
            AiEvent::Text { turn, text } if Some(turn) == current => {
                if let Some(Entry::Assistant(t)) = self.ai.entries.last_mut() {
                    t.push_str(&text);
                } else {
                    self.ai.entries.push(Entry::Assistant(text));
                }
            }
            AiEvent::Tool {
                turn,
                call,
                server,
                reply,
            } if Some(turn) == current => self.ai_tool(ctx, turn, call, server, reply),
            AiEvent::ToolDone { turn, id, reply } if Some(turn) == current => {
                for e in self.ai.entries.iter_mut().rev() {
                    if let Entry::Tool(t) = e
                        && t.call.id == id
                        && matches!(t.state, ToolState::Running)
                    {
                        t.state = ToolState::Done(reply);
                        break;
                    }
                }
            }
            AiEvent::Finished { turn, result, kept } if Some(turn) == current => {
                self.ai_finished(result, kept);
            }
            AiEvent::IdeCall { call, reply } => {
                let r = self.ide_tool(&call).unwrap_or_else(ToolReply::error);
                let _ = reply.send(r);
            }
            // Something of a turn that was stopped.
            _ => {}
        }
    }

    fn ai_finished(&mut self, result: Result<(), String>, kept: bool) {
        let ai = &mut self.ai;
        let Some((_, start)) = ai.turn.take() else {
            return;
        };
        for e in &mut ai.entries {
            if let Entry::Tool(t) = e
                && !matches!(t.state, ToolState::Done(_))
            {
                t.state = ToolState::Done(ToolReply::error("Stopped"));
            }
        }
        let Err(e) = result else { return };
        let used_tools = ai.entries[start..]
            .iter()
            .any(|e| matches!(e, Entry::Tool(_)));
        if !kept && !used_tools {
            // The model remembers nothing of it: give the message back.
            if let Some(Entry::User(text, images)) = ai.entries.get(start)
                && ai.input.is_empty()
            {
                ai.input = text.clone();
                if ai.images.is_empty() {
                    ai.images = images.clone();
                }
            }
            ai.entries.truncate(start);
        } else {
            ai.note(
                "The assistant will not remember its unfinished step.",
                false,
            );
        }
        let stopped = e == "Stopped";
        ai.note(e, !stopped);
    }

    // ----- tools ---------------------------------------------------------------

    /// A call from the chat: run it, or show it to the user first.
    fn ai_tool(
        &mut self,
        ctx: &Context,
        turn: u64,
        call: ToolCall,
        server: Option<String>,
        reply: Reply<Decision>,
    ) {
        let (title, detail, ask, can_always) = if let Some(s) = &server {
            let input = serde_json::to_string_pretty(&call.input).unwrap_or_default();
            let ask = !self.ai.always_tools.contains(&call.name);
            let tool = call.name.rsplit("__").next().unwrap_or(&call.name);
            (format!("{s}: {tool}"), input, ask, true)
        } else {
            match self.preview_tool(&call) {
                Ok(p) => p,
                Err(e) => {
                    self.ai.entries.push(Entry::Tool(Box::new(ToolEntry {
                        title: call.name.clone(),
                        call,
                        server,
                        detail: String::new(),
                        state: ToolState::Done(ToolReply::error(e.clone())),
                    })));
                    let _ = reply.send(Decision::Reply(ToolReply::error(e)));
                    return;
                }
            }
        };
        self.ai.entries.push(Entry::Tool(Box::new(ToolEntry {
            call,
            server,
            title,
            detail,
            state: ToolState::Asking { reply, can_always },
        })));
        if !ask {
            let i = self.ai.entries.len() - 1;
            self.ai_allow(ctx, turn, i);
        }
    }

    /// (title, detail, whether to ask, whether "always" may be offered)
    fn preview_tool(&self, call: &ToolCall) -> Result<(String, String, bool, bool), String> {
        let input = &call.input;
        let quiet = |t: String| Ok((t, String::new(), false, false));
        match call.name.as_str() {
            "editor_context" => quiet("Look at the editor".into()),
            "diagnostics" => quiet("Look at the problems".into()),
            "list_files" => quiet("List files".into()),
            "search" => quiet(format!("Search “{}”", tools::string(input, "query")?)),
            "open_file" => quiet(format!("Open {}", tools::string(input, "path")?)),
            "read_file" => {
                let root = self.ai_root().ok_or("no project is open")?;
                let path = tools::resolve(&root, &tools::string(input, "path")?)?;
                let name = tools::relative(&root, &path);
                if tools::is_sensitive(&path) {
                    let why = "This file may hold secrets. Its text would be sent to the AI \
                               provider.";
                    return Ok((format!("Read {name}"), why.into(), true, false));
                }
                quiet(format!("Read {name}"))
            }
            "edit_file" | "write_file" => {
                let root = self.ai_root().ok_or("no project is open")?;
                let (path, old, new) = self.planned_edit(call)?;
                let name = tools::relative(&root, &path);
                let title = match &old {
                    Some(_) => format!("Edit {name}"),
                    None => format!("Create {name}"),
                };
                let old = old.unwrap_or_default();
                let diff = crate::local_history::unified(&old, &new, &name, &name);
                let guarded = tools::is_guarded(&root, &path) || tools::is_sensitive(&path);
                Ok((title, diff, guarded || !self.ai.always_edit, !guarded))
            }
            "run_command" => {
                self.ai_root().ok_or("no project is open")?;
                let line = tools::string(input, "command")?;
                let mut short: String = line.chars().take(50).collect();
                if short.len() < line.len() {
                    short.push('…');
                }
                Ok((
                    format!("Run: {}", short.replace('\n', " ")),
                    line,
                    true,
                    false,
                ))
            }
            other => Err(format!("There is no tool named {other}.")),
        }
    }

    /// The text of a project file: its open tab, else the disk.
    fn ai_text(&self, path: &std::path::Path) -> Result<String, String> {
        if let Some(d) = self
            .docs
            .iter()
            .find(|d| d.doc.path.as_deref() == Some(path))
        {
            if d.doc.is_binary() {
                return Err("this is an image, not text".into());
            }
            return Ok(d.doc.text.clone());
        }
        let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        if size > 5_000_000 {
            return Err("the file is larger than 5 MB".into());
        }
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        Ok(text.replace("\r\n", "\n"))
    }

    /// (path, current text if the file exists, new text)
    fn planned_edit(&self, call: &ToolCall) -> Result<(PathBuf, Option<String>, String), String> {
        let root = self.ai_root().ok_or("no project is open")?;
        let input = &call.input;
        let path = tools::resolve(&root, &tools::string(input, "path")?)?;
        if path.is_dir() {
            return Err("that is a folder".into());
        }
        let old = if path.exists() {
            Some(self.ai_text(&path)?)
        } else {
            None
        };
        let new = if call.name == "write_file" {
            tools::string(input, "text")?.replace("\r\n", "\n")
        } else {
            tools::replace_once(
                old.as_deref().ok_or("the file does not exist")?,
                &tools::string(input, "old_text")?,
                &tools::string(input, "new_text")?,
            )?
        };
        Ok((path, old, new))
    }

    /// Whether the project of the chat is still the one that is open: a call
    /// made for one project must not act on another.
    fn ai_same_project(&self) -> bool {
        self.ai
            .chat_for
            .as_ref()
            .is_some_and(|c| c.2 == self.ai_root())
    }

    /// Runs the tool of entry `i`, which was waiting.
    fn ai_allow(&mut self, ctx: &Context, turn: u64, i: usize) {
        let same_project = self.ai_same_project();
        let Some(Entry::Tool(t)) = self.ai.entries.get_mut(i) else {
            return;
        };
        let ToolState::Asking { reply, .. } = std::mem::replace(&mut t.state, ToolState::Running)
        else {
            return;
        };
        if !same_project {
            let r = ToolReply::error("Another project was opened: nothing was done.");
            t.state = ToolState::Done(r.clone());
            let _ = reply.send(Decision::Reply(r));
            return;
        }
        if t.server.is_some() {
            let _ = reply.send(Decision::RunMcp);
            return;
        }
        let (call, shown) = (t.call.clone(), t.detail.clone());
        // Slow ones run on a thread, the others need the editor.
        let root = self.ai_root();
        let slow = match (call.name.as_str(), root) {
            (name @ ("search" | "run_command"), Some(root)) => {
                let search = name == "search";
                let (tx, ctx) = (self.ai.tx.clone(), ctx.clone());
                let call = call.clone();
                std::thread::spawn(move || {
                    let text = |k| tools::string(&call.input, k).unwrap_or_default();
                    let r = if search {
                        let regex = call.input["regex"].as_bool().unwrap_or(false);
                        tools::search(&root, &text("query"), regex)
                    } else {
                        tools::run_command(&text("command"), &root, || reply.is_closed())
                    };
                    let _ = tx.send(Msg::Ai(AiEvent::ToolDone {
                        turn,
                        id: call.id,
                        reply: r.clone(),
                    }));
                    let _ = reply.send(Decision::Reply(r));
                    ctx.request_repaint();
                });
                return;
            }
            _ => reply,
        };
        let r = match call.name.as_str() {
            "edit_file" | "write_file" => self.apply_edit(ctx, &call, &shown),
            _ => self.ide_tool(&call),
        };
        let r = r.unwrap_or_else(ToolReply::error);
        if let Some(Entry::Tool(t)) = self.ai.entries.get_mut(i) {
            t.state = ToolState::Done(r.clone());
        }
        let _ = slow.send(Decision::Reply(r));
    }

    /// Makes the change the user saw as the diff `shown`, and nothing else.
    fn apply_edit(
        &mut self,
        ctx: &Context,
        call: &ToolCall,
        shown: &str,
    ) -> Result<ToolReply, String> {
        let root = self.ai_root().ok_or("no project is open")?;
        let (path, old, new) = self.planned_edit(call)?;
        let name = tools::relative(&root, &path);
        let before = old.clone().unwrap_or_default();
        if crate::local_history::unified(&before, &new, &name, &name) != shown {
            return Err("the file changed in the meantime: read it again".into());
        }
        if old.is_none() {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, &new).map_err(|e| e.to_string())?;
            self.snapshot(&path, &new, "AI assistant");
            self.after_file_change(None);
            return Ok(ToolReply::ok(format!("Created {name}")));
        }
        self.snapshot(&path, &before, "before AI edit");
        // Through a tab, so the change can be undone there; the user keeps
        // the tab they are looking at.
        let looking_at = (!self.docs.is_empty()).then_some(self.active);
        self.open_file(&path);
        let i = self
            .docs
            .iter()
            .position(|d| d.doc.path.as_deref() == Some(path.as_path()))
            .ok_or("the file could not be opened")?;
        if let Some(a) = looking_at {
            self.active = a;
        }
        let dirty = self.docs[i].doc.is_dirty();
        self.docs[i].set_text(new);
        if dirty {
            return Ok(ToolReply::ok(format!(
                "Changed {name} in the editor. It is not saved, because the user has unsaved \
                 changes there."
            )));
        }
        if self.save_doc(i, ctx) {
            Ok(ToolReply::ok(format!("Changed and saved {name}")))
        } else {
            Err(format!(
                "changed {name} in the editor, but saving it failed"
            ))
        }
    }

    /// The quick tools, for the chat and for assistants outside of the IDE.
    fn ide_tool(&mut self, call: &ToolCall) -> Result<ToolReply, String> {
        let root = self.ai_root();
        let need_root = || root.clone().ok_or_else(|| "no project is open".to_owned());
        let input = &call.input;
        match call.name.as_str() {
            "editor_context" => Ok(ToolReply::ok(self.editor_context())),
            "diagnostics" => {
                let root = need_root()?;
                let only = match input["path"].as_str() {
                    Some(p) => Some(tools::resolve(&root, p)?),
                    None => None,
                };
                let mut out = String::new();
                for p in self.collect_problems() {
                    let Some(path) = p.path.filter(|p| p.starts_with(&root)) else {
                        continue;
                    };
                    if only.as_ref().is_some_and(|o| *o != path) {
                        continue;
                    }
                    out.push_str(&format!(
                        "{}:{}: {}: {} ({})\n",
                        tools::relative(&root, &path),
                        p.line + 1,
                        if p.is_error { "error" } else { "warning" },
                        p.message,
                        p.source
                    ));
                }
                if out.is_empty() {
                    out = "No problems. (Only files the IDE has analysed are covered.)".into();
                }
                Ok(ToolReply::ok(phorge_ai::clip(&out, 30_000)))
            }
            "open_file" => {
                let root = need_root()?;
                let path = tools::resolve(&root, &tools::string(input, "path")?)?;
                if !path.is_file() {
                    return Err("the file does not exist".into());
                }
                let line = input["line"].as_u64().unwrap_or(1).max(1) - 1;
                self.goto(&path, usize::try_from(line).unwrap_or(0));
                Ok(ToolReply::ok("Shown to the user."))
            }
            "list_files" => {
                let root = need_root()?;
                let files = self.project.as_ref().map_or(&[][..], |p| &p.tree.files);
                let contains = input["contains"].as_str().unwrap_or_default();
                Ok(tools::list_files(&root, files, contains))
            }
            "read_file" => {
                let path = tools::resolve(&need_root()?, &tools::string(input, "path")?)?;
                let text = self.ai_text(&path)?;
                Ok(ToolReply::ok(tools::numbered(
                    &text,
                    input["first_line"].as_u64(),
                    input["last_line"].as_u64(),
                )))
            }
            other => Err(format!("There is no tool named {other}.")),
        }
    }

    /// The active file of the project, unless it may hold secrets, and the
    /// selected lines (from 1).
    fn ai_active(&self) -> Option<ActiveFile> {
        let root = self.ai_root()?;
        let d = self.docs.get(self.active)?;
        let path = d.doc.path.as_ref().filter(|p| p.starts_with(&root))?;
        if tools::is_sensitive(path) {
            return None;
        }
        let sel = d.selection_bytes();
        let text = &d.doc.text;
        let line = |b: usize| text[..b].matches('\n').count() + 1;
        let lines = (!sel.is_empty()).then(|| (line(sel.start), line(sel.end)));
        let selected = text.get(sel).unwrap_or_default();
        Some((
            tools::relative(&root, path),
            lines,
            phorge_ai::clip(selected, 20_000),
        ))
    }

    fn editor_context(&self) -> String {
        let Some(root) = self.ai_root() else {
            return "No project is open.".into();
        };
        let open: Vec<String> = self
            .docs
            .iter()
            .filter_map(|d| d.doc.path.as_ref())
            .filter(|p| p.starts_with(&root))
            .map(|p| tools::relative(&root, p))
            .collect();
        let mut out = format!("Open files: {}\n", open.join(", "));
        if let Some((name, lines, text)) = self.ai_active() {
            let d = &self.docs[self.active];
            let line = d.doc.text[..d.cursor_byte()].matches('\n').count() + 1;
            out.push_str(&format!("The user is in {name}, line {line}.\n"));
            if let Some((a, b)) = lines {
                out.push_str(&format!("Selected, lines {a} to {b}:\n{text}\n"));
            }
        }
        out
    }

    // ----- chat ----------------------------------------------------------------

    fn ai_new_chat(&mut self) {
        let ai = &mut self.ai;
        if let Some(e) = &mut ai.engine {
            e.reset();
        }
        ai.entries.clear();
        ai.turn = None;
        ai.chat_for = None;
        ai.always_edit = false;
        ai.always_tools.clear();
        ai.focus_input = true;
    }

    fn ai_send(&mut self, ctx: &Context, provider: Provider) {
        let text = self.ai.input.trim().to_owned();
        let nothing = text.is_empty() && self.ai.images.is_empty();
        if nothing || self.ai.preparing > 0 || self.ai.turn.is_some() {
            return;
        }
        let s = self.settings.ai.clone();
        let root = self.ai_root();
        let base = base_url(&s, provider);
        // The conversation belongs to one provider and one project.
        let this = (provider, base.clone(), root.clone());
        if self.ai.chat_for.as_ref().is_some_and(|c| *c != this) {
            self.ai_new_chat();
        }
        self.ai.chat_for = Some(this);
        let mut message = text.clone();
        if self.ai.attach
            && let Some((name, lines, selected)) = self.ai_active()
        {
            message.push_str(&format!("\n\n<editor>\nThe user is looking at {name}."));
            if let Some((a, b)) = lines {
                message.push_str(&format!(" Selected, lines {a} to {b}:\n{selected}"));
            }
            message.push_str("\n</editor>");
        }
        let message = UserMessage {
            text: message.trim_start().to_owned(),
            images: self.ai.images.iter().map(|a| a.image.clone()).collect(),
        };
        let name = root
            .as_ref()
            .and_then(|r| r.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        let setup = Setup {
            system: tools::system_prompt(name.as_deref()),
            tools: if root.is_some() {
                tools::chat_tools()
            } else {
                Vec::new()
            },
        };
        let (model, effort) = match provider {
            Provider::Claude => (s.claude_model.clone(), s.claude_effort.clone()),
            Provider::OpenAi => (s.openai_model.clone(), s.openai_effort.clone()),
        };
        let endpoint = Endpoint {
            provider,
            model,
            effort,
            base_url: base,
            api_key: None,
        };
        let sent = self
            .ai_engine(ctx)
            .map(|e| e.send(endpoint, setup, mcp_servers(&s), root, message));
        match sent {
            Ok(turn) => {
                self.ai.turn = Some((turn, self.ai.entries.len()));
                let images = std::mem::take(&mut self.ai.images);
                self.ai.entries.push(Entry::User(text, images));
                self.ai.input.clear();
            }
            Err(e) => self.ai.note(e, true),
        }
    }

    // ----- panel ---------------------------------------------------------------

    pub(super) fn ai_panel(&mut self, ctx: &Context) {
        if !self.settings.ui.show_ai_panel {
            return;
        }
        egui::SidePanel::right("ai")
            .default_width(self.settings.ui.ai_panel_width)
            .width_range(280.0..=(ctx.screen_rect().width() * 0.7).max(300.0))
            .resizable(true)
            .show(ctx, |ui| {
                self.ai_header(ui);
                ui.separator();
                let a = self.settings.ai.assistant;
                match provider_of(a) {
                    Some(p) => self.ai_chat(ui, p),
                    None => self.ai_cli(ui, a),
                }
            });
    }

    fn ai_header(&mut self, ui: &mut Ui) {
        let before = self.settings.ai.assistant;
        let mut choice = before;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("ai-assistant")
                .selected_text(label(choice))
                .width(170.0)
                .show_ui(ui, |ui| {
                    for a in ASSISTANTS {
                        ui.selectable_value(&mut choice, a, label(a));
                    }
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let icon = |ui: &mut Ui, t: &str, tip: &str| {
                    ui.add(egui::Button::new(t).frame(false))
                        .on_hover_text(tip)
                        .clicked()
                };
                if icon(ui, "—", "Hide") {
                    self.settings.ui.show_ai_panel = false;
                }
                if icon(ui, "⚙", "AI settings and MCP servers") {
                    self.open_ai_settings();
                }
                if provider_of(choice).is_some()
                    && !self.ai.entries.is_empty()
                    && icon(ui, "➕", "New chat")
                {
                    self.ai_new_chat();
                }
            });
        });
        if choice != before {
            self.settings.ai.assistant = choice;
            self.settings_changed(&ui.ctx().clone());
        }
    }

    /// Claude Code or Codex, in a terminal.
    fn ai_cli(&mut self, ui: &mut Ui, a: Assistant) {
        let running = self.ai.terminal.as_ref().is_some_and(|(b, _)| *b == a);
        if running {
            let mut stop = false;
            if let Some((_, t)) = &mut self.ai.terminal {
                if t.has_exited() {
                    stop = ui.button("The shell exited: close").clicked();
                }
                let (fg, bg) = (
                    c32(self.theme.ui.text),
                    c32(self.theme.ui.editor_background),
                );
                t.show(ui, self.settings.editor.font_size, fg, bg);
            }
            if stop {
                self.ai.terminal = None;
            }
            return;
        }
        let (name, package, account) = match a {
            Assistant::ClaudeCode => ("Claude Code", "@anthropic-ai/claude-code", "Claude"),
            _ => ("Codex", "@openai/codex", "ChatGPT"),
        };
        ui.add_space(8.0);
        ui.label(format!(
            "Runs {name}, the command-line assistant, in this panel with your {account} account. \
             You sign in with {name} itself; Phorge never sees your account."
        ));
        ui.add_space(4.0);
        ui.weak(
            "Phorge is linked to it over MCP: it can see the open files, your selection and the \
             problems found, and open files for you.",
        );
        ui.add_space(8.0);
        let program = match a {
            Assistant::ClaudeCode => self.settings.ai.claude_code_command.clone(),
            _ => self.settings.ai.codex_command.clone(),
        };
        let there = match self.ai.cli_installed.get(&(a as u8)) {
            Some(b) => *b,
            None => {
                // Assume so until the check says otherwise.
                self.ai.cli_installed.insert(a as u8, true);
                let (tx, ctx) = (self.ai.tx.clone(), ui.ctx().clone());
                let program = program.clone();
                std::thread::spawn(move || {
                    let there = std::path::Path::new(&program).is_file()
                        || crate::installers::on_path(&program);
                    let _ = tx.send(Msg::Cli(a, there));
                    if there && a == Assistant::ClaudeCode {
                        let _ = tx.send(Msg::SignIn(tools::claude_sign_in(&program)));
                    }
                    ctx.request_repaint();
                });
                true
            }
        };
        if there {
            if a == Assistant::ClaudeCode {
                self.claude_sign_in_ui(ui, &program);
            }
            if ui.button(format!("▶ Start {name}")).clicked() {
                let ctx = ui.ctx().clone();
                if let Err(e) = self.start_cli(&ctx, a, &program) {
                    self.notify(e);
                }
            }
            if self.ai.terminal.is_some() {
                ui.weak("The other assistant's session will be closed.");
            }
            return;
        }
        let line = format!("npm install -g {package}");
        ui.label(format!("`{program}` was not found. Install it with npm:"));
        ui.code(&line);
        ui.horizontal(|ui| {
            if ui.button("Install in the terminal").clicked() {
                let cwd = self
                    .ai_root()
                    .or_else(|| std::env::current_dir().ok())
                    .unwrap_or_default();
                self.run_in_terminal(line.clone(), cwd);
            }
            if ui.button("Check again").clicked() {
                self.ai.cli_installed.remove(&(a as u8));
            }
        });
    }

    /// How Claude Code is signed in, or a button to do it.
    fn claude_sign_in_ui(&mut self, ui: &mut Ui, program: &str) {
        match &self.ai.sign_in {
            None => {}
            Some(tools::SignIn::Account(plan)) => {
                let plan = plan
                    .as_ref()
                    .map(|p| format!(" ({p} plan)"))
                    .unwrap_or_default();
                ui.label(format!("✔ Signed in with your Claude account{plan}."));
            }
            Some(tools::SignIn::Api) => {
                ui.label("✔ Signed in with an API key or Console account: usage is billed there.");
            }
            Some(tools::SignIn::Out) => {
                ui.label("You are not signed in to Claude Code yet.");
                if ui.button("Sign in with your Claude account").clicked() {
                    let shell = crate::terminal::default_shell(&self.settings.terminal.shell);
                    let line = format!("{} auth login", ShellKind::of(&shell).program(program));
                    let cwd = self
                        .ai_root()
                        .or_else(|| std::env::current_dir().ok())
                        .unwrap_or_default();
                    self.run_in_terminal(line, cwd);
                    self.watch_sign_in(ui.ctx(), program);
                }
            }
        }
        ui.add_space(4.0);
    }

    /// Waits up to five minutes for the sign-in made in the browser.
    fn watch_sign_in(&mut self, ctx: &Context, program: &str) {
        let (tx, ctx, program) = (self.ai.tx.clone(), ctx.clone(), program.to_owned());
        std::thread::spawn(move || {
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_secs(5));
                let now = tools::claude_sign_in(&program);
                let done = !matches!(now, None | Some(tools::SignIn::Out));
                if done {
                    let _ = tx.send(Msg::SignIn(now));
                    ctx.request_repaint();
                    return;
                }
            }
        });
    }

    fn start_cli(&mut self, ctx: &Context, a: Assistant, program: &str) -> Result<(), String> {
        let connection = self.serve_ide(ctx)?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let args = if a == Assistant::ClaudeCode {
            let file = connection.with_extension("claude.json");
            std::fs::write(&file, tools::claude_config(&exe, &connection))
                .map_err(|e| e.to_string())?;
            tools::claude_args(&file)
        } else {
            tools::codex_args(&exe, &connection).unwrap_or_else(|| {
                self.notify("Codex starts without the link to Phorge: a path has a quote".into());
                Vec::new()
            })
        };
        let shell = crate::terminal::default_shell(&self.settings.terminal.shell);
        let kind = ShellKind::of(&shell);
        let mut line = kind.program(program);
        for arg in args {
            line.push(' ');
            line.push_str(&kind.quote(&arg));
        }
        let cwd = self
            .ai_root()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let mut t = Terminal::spawn(&shell, &cwd, ctx.clone())
            .map_err(|e| format!("Cannot start `{shell}`: {e}"))?;
        t.id = egui::Id::new("ai-terminal");
        t.run_line(&line);
        self.ai.terminal = Some((a, t));
        Ok(())
    }

    /// Starts the IDE's MCP server if needed; returns its connection file.
    fn serve_ide(&mut self, ctx: &Context) -> Result<PathBuf, String> {
        if self.ai.server.is_none() {
            remove_old_links(&self.store.ai_dir());
            let file = self
                .store
                .ai_dir()
                .join(format!("ide-{}.json", std::process::id()));
            let s = self
                .ai_engine(ctx)?
                .serve_ide(tools::ide_tools(), file)
                .map_err(|e| format!("Cannot start the MCP server: {e}"))?;
            self.ai.server = Some(s);
        }
        let s = self.ai.server.as_ref().ok_or("no MCP server")?;
        Ok(s.file().to_path_buf())
    }

    /// Looks up where the key comes from, once per provider and address.
    fn key_source(&mut self, ctx: &Context, p: Provider) -> Option<KeySource> {
        let url = base_url(&self.settings.ai, p);
        if let Some(s) = self.ai.key_source.get(&(p as u8, url.clone())) {
            return *s;
        }
        self.ai.key_source.insert((p as u8, url.clone()), None);
        let (tx, ctx) = (self.ai.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let source = keys::find(p, &url).1;
            let _ = tx.send(Msg::Key(p, url, source));
            ctx.request_repaint();
        });
        None
    }

    fn store_key(&mut self, ctx: &Context, p: Provider, key: String) {
        let url = base_url(&self.settings.ai, p);
        let (tx, ctx) = (self.ai.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Err(e) = keys::store(p, &url, &key) {
                let _ = tx.send(Msg::KeyError(e));
            }
            let source = keys::find(p, &url).1;
            let _ = tx.send(Msg::Key(p, url, source));
            ctx.request_repaint();
        });
    }

    /// The key field, and where the key in use comes from.
    fn key_ui(&mut self, ui: &mut Ui, p: Provider) {
        let source = self.key_source(ui.ctx(), p);
        let i = usize::from(p == Provider::OpenAi);
        let (page, name) = match p {
            Provider::Claude => ("https://platform.claude.com/settings/keys", "a Claude"),
            Provider::OpenAi => ("https://platform.openai.com/api-keys", "an OpenAI"),
        };
        match source {
            None => {
                ui.weak("Looking for the key…");
            }
            Some(KeySource::Stored) => {
                ui.horizontal(|ui| {
                    ui.label("✔ A key is stored in the system's credential store.");
                    if ui.button("Remove key").clicked() {
                        self.store_key(&ui.ctx().clone(), p, String::new());
                    }
                });
            }
            Some(KeySource::Env(var)) => {
                ui.label(format!("✔ Using the environment variable {var}."));
            }
            Some(KeySource::Missing) => {
                if p == Provider::Claude {
                    ui.label("No key found. Sign in with `ant auth login`, or add an API key.");
                } else {
                    ui.label("No key found. Add an API key (a local server may not need one).");
                }
                ui.hyperlink_to(format!("Get {name} API key"), page);
            }
        }
        if !matches!(source, Some(KeySource::Stored)) {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai.key_input[i])
                        .password(true)
                        .hint_text("API key")
                        .desired_width((ui.available_width() - 90.0).clamp(80.0, 320.0)),
                );
                let ready = !self.ai.key_input[i].trim().is_empty();
                if ui
                    .add_enabled(ready, egui::Button::new("Save key"))
                    .clicked()
                {
                    let key = std::mem::take(&mut self.ai.key_input[i]);
                    self.store_key(&ui.ctx().clone(), p, key);
                }
            });
        }
    }

    fn ai_chat(&mut self, ui: &mut Ui, p: Provider) {
        let ctx = ui.ctx().clone();
        egui::TopBottomPanel::bottom("ai-input")
            .resizable(false)
            .show_separator_line(true)
            .show_inside(ui, |ui| self.ai_input(ui, &ctx, p));
        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show_inside(ui, |ui| {
                if self.ai.entries.is_empty() {
                    self.ai_intro(ui, p);
                } else {
                    self.ai_entries(ui, &ctx);
                }
            });
    }

    fn ai_intro(&mut self, ui: &mut Ui, p: Provider) {
        ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(8.0);
            ui.label(
                "Ask about the project or ask for a change. The assistant reads and searches the \
                 project by itself; it shows you each edit, command and MCP call before it is \
                 done.",
            );
            ui.add_space(4.0);
            ui.weak(
                "Your messages and the files it reads are sent to the provider, which bills them \
                 to your API account.",
            );
            if p == Provider::Claude && self.settings.ai.claude_model == "claude-opus-5-6" {
                ui.weak(
                    "Claude Opus 5.6 needs an account with 30-day data retention. A request it \
                     declines may be answered by another Claude model.",
                );
            }
            ui.add_space(8.0);
            self.key_ui(ui, p);
        });
    }

    fn ai_input(&mut self, ui: &mut Ui, ctx: &Context, p: Provider) {
        ui.add_space(4.0);
        let other = self
            .ai
            .chat_for
            .as_ref()
            .is_some_and(|c| c.0 != p || c.2 != self.ai_root());
        if other && !self.ai.entries.is_empty() {
            ui.weak("Sending starts a new chat with this provider and project.");
        }
        let id = ui.make_persistent_id("ai-message");
        // Enter sends, Shift+Enter starts a line.
        let send_key = ui.memory(|m| m.has_focus(id))
            && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter));
        ScrollArea::vertical()
            .id_salt("ai-message-scroll")
            .max_height(180.0)
            .show(ui, |ui| {
                let r = ui.add(
                    egui::TextEdit::multiline(&mut self.ai.input)
                        .id(id)
                        .hint_text("Ask the assistant…")
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut self.ai.focus_input) {
                    r.request_focus();
                }
            });
        let mut send = send_key;
        self.ai_images(ui);
        ui.horizontal(|ui| {
            self.attach_menu(ui);
            if let Some((name, lines, _)) = self.ai_active() {
                let short = name.rsplit('/').next().unwrap_or(&name).to_owned();
                let text = match lines {
                    Some((a, b)) => format!("With {short}:{a}-{b}"),
                    None => format!("With {short}"),
                };
                ui.checkbox(&mut self.ai.attach, text).on_hover_text(
                    "Tell the assistant which file you are in, and send the selected text",
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.ai.turn.is_some() {
                    if ui.button("⏹ Stop").clicked()
                        && let Some(e) = &self.ai.engine
                    {
                        e.stop();
                    }
                    ui.spinner();
                } else {
                    let some = !self.ai.input.trim().is_empty() || !self.ai.images.is_empty();
                    let ready = some && self.ai.preparing == 0;
                    send |= ui
                        .add_enabled(ready, egui::Button::new("Send"))
                        .on_hover_text("Enter; Shift+Enter for a new line")
                        .clicked();
                }
            });
        });
        ui.add_space(2.0);
        if send {
            self.ai_send(ctx, p);
        }
    }

    /// Runs `load` in the background; the image joins the next message.
    fn attach_image(
        &mut self,
        ctx: &Context,
        load: impl FnOnce(&Context) -> Result<Attachment, String> + Send + 'static,
    ) {
        self.ai.preparing += 1;
        let (tx, ctx) = (self.ai.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load(&ctx)))
                .unwrap_or_else(|_| Err("it could not be read".into()));
            let _ = tx.send(Msg::Image(done));
            ctx.request_repaint();
        });
    }

    fn attach_menu(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let current = self
            .active_file()
            .filter(|p| crate::images::is_raster(p) || crate::images::is_svg(p));
        ui.menu_button("📎", |ui| {
            if ui.button("Image file…").clicked() {
                ui.close();
                let picked = super::FileDialog::new()
                    .add_filter("Images", &crate::images::extensions())
                    .pick_file();
                if let Some(p) = picked {
                    self.attach_image(&ctx, move |c| crate::images::attach_file(c, &p));
                }
            }
            if ui.button("Image from the clipboard").clicked() {
                ui.close();
                self.attach_image(&ctx, crate::images::attach_clipboard);
            }
            if let Some(p) = current
                && ui.button("The image in the current tab").clicked()
            {
                ui.close();
                self.attach_image(&ctx, move |c| crate::images::attach_file(c, &p));
            }
        })
        .response
        .on_hover_text("Send an image with the message");
    }

    /// The images waiting to be sent.
    fn ai_images(&mut self, ui: &mut Ui) {
        if self.ai.images.is_empty() && self.ai.preparing == 0 {
            return;
        }
        let mut drop = None;
        ui.horizontal_wrapped(|ui| {
            for (i, a) in self.ai.images.iter().enumerate() {
                thumbnail(ui, a, 48.0);
                if ui
                    .small_button("×")
                    .on_hover_text(format!("Remove {}", a.name))
                    .clicked()
                {
                    drop = Some(i);
                }
            }
            if self.ai.preparing > 0 {
                ui.spinner();
            }
        });
        if let Some(i) = drop {
            self.ai.images.remove(i);
        }
    }

    fn ai_entries(&mut self, ui: &mut Ui, ctx: &Context) {
        enum Act {
            Allow(usize),
            Always(usize),
            Deny(usize),
        }
        let mut act = None;
        let mut open = None;
        let root = self.ai_root();
        let theme = self.theme.clone();
        let (muted, error) = (c32(theme.ui.text_muted), c32(theme.ui.error));
        let bubble = c32(theme.ui.selection).gamma_multiply(0.6);
        ScrollArea::vertical()
            .id_salt("ai-entries")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (i, e) in self.ai.entries.iter().enumerate() {
                    ui.push_id(i, |ui| match e {
                        Entry::User(t, images) => {
                            egui::Frame::new()
                                .fill(bubble)
                                .corner_radius(6)
                                .inner_margin(8)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    if !images.is_empty() {
                                        ui.horizontal_wrapped(|ui| {
                                            for a in images {
                                                thumbnail(ui, a, 96.0);
                                            }
                                        });
                                    }
                                    if !t.is_empty() {
                                        ui.add(egui::Label::new(t).wrap().selectable(true));
                                    }
                                });
                        }
                        Entry::Assistant(t) => {
                            let c =
                                crate::markdown_view::show_inline(ui, t, &theme, root.as_deref());
                            if let Some(crate::markdown_view::Clicked::File(p)) = c {
                                open = Some(p);
                            }
                        }
                        Entry::Note { text, error: bad } => {
                            let c = if *bad { error } else { muted };
                            ui.add(egui::Label::new(RichText::new(text).color(c)).wrap());
                        }
                        Entry::Tool(t) => match &t.state {
                            ToolState::Asking { can_always, .. } => {
                                egui::Frame::group(ui.style()).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.strong(&t.title);
                                    detail(ui, t, &theme);
                                    ui.horizontal_wrapped(|ui| {
                                        if ui.button("Allow").clicked() {
                                            act = Some(Act::Allow(i));
                                        }
                                        let always = if t.server.is_some() {
                                            "Always allow this tool in this chat"
                                        } else {
                                            "Allow all edits in this chat"
                                        };
                                        if *can_always && ui.button(always).clicked() {
                                            act = Some(Act::Always(i));
                                        }
                                        if ui.button("Deny").clicked() {
                                            act = Some(Act::Deny(i));
                                        }
                                    });
                                });
                            }
                            state => {
                                let (mark, color) = match state {
                                    ToolState::Done(r) if r.is_error => ("✖", error),
                                    ToolState::Done(_) => ("✔", muted),
                                    _ => ("…", muted),
                                };
                                egui::CollapsingHeader::new(
                                    RichText::new(format!("{mark} {}", t.title)).color(color),
                                )
                                .id_salt("tool")
                                .show(ui, |ui| {
                                    detail(ui, t, &theme);
                                    if let ToolState::Done(r) = state {
                                        mono(ui, "result", &r.text, 200.0);
                                    }
                                });
                            }
                        },
                    });
                    ui.add_space(6.0);
                }
            });
        if let Some(p) = open {
            self.open_file(&p);
        }
        let turn = self.ai.turn.map_or(0, |t| t.0);
        match act {
            Some(Act::Allow(i)) => self.ai_allow(ctx, turn, i),
            Some(Act::Always(i)) => {
                if let Some(Entry::Tool(t)) = self.ai.entries.get(i) {
                    if t.server.is_some() {
                        self.ai.always_tools.insert(t.call.name.clone());
                    } else {
                        self.ai.always_edit = true;
                    }
                }
                self.ai_allow(ctx, turn, i);
            }
            Some(Act::Deny(i)) => {
                if let Some(Entry::Tool(t)) = self.ai.entries.get_mut(i) {
                    let no = ToolReply::error("The user refused this.");
                    let done = ToolState::Done(no.clone());
                    if let ToolState::Asking { reply, .. } = std::mem::replace(&mut t.state, done) {
                        let _ = reply.send(Decision::Reply(no));
                    }
                }
            }
            None => {}
        }
    }

    // ----- settings --------------------------------------------------------------

    pub(super) fn open_ai_settings(&mut self) {
        self.ai.settings_open = true;
        self.ai.env_text = self
            .settings
            .ai
            .mcp_servers
            .iter()
            .map(|m| {
                let lines: Vec<String> = m.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
                lines.join("\n")
            })
            .collect();
    }

    pub(super) fn ai_settings_window(&mut self, ctx: &Context) {
        if !self.ai.settings_open {
            return;
        }
        let mut open = true;
        let mut s = self.settings.ai.clone();
        let mut connect = false;
        egui::Window::new("AI Assistant & MCP")
            .open(&mut open)
            .collapsible(false)
            .default_size([560.0, 560.0])
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    let section = |ui: &mut Ui, t: &str| {
                        ui.add_space(6.0);
                        ui.label(RichText::new(t).strong().size(15.0));
                    };
                    section(ui, "Accounts");
                    ui.weak(
                        "Claude Code and Codex use your Claude or ChatGPT account and keep the \
                         sign-in to themselves.",
                    );
                    egui::Grid::new("ai-cli").num_columns(2).show(ui, |ui| {
                        text_row(
                            ui,
                            "Claude Code command",
                            &mut s.claude_code_command,
                            "claude",
                        );
                        text_row(ui, "Codex command", &mut s.codex_command, "codex");
                    });

                    section(ui, "Claude API");
                    self.key_ui(ui, Provider::Claude);
                    egui::Grid::new("ai-claude").num_columns(2).show(ui, |ui| {
                        choice_row(ui, "Model", &mut s.claude_model, &CLAUDE_MODELS);
                        choice_row(ui, "Effort", &mut s.claude_effort, &EFFORTS);
                    });

                    section(ui, "OpenAI API");
                    ui.push_id("openai", |ui| self.key_ui(ui, Provider::OpenAi));
                    egui::Grid::new("ai-openai").num_columns(2).show(ui, |ui| {
                        choice_row(ui, "Model", &mut s.openai_model, &OPENAI_MODELS);
                        choice_row(ui, "Effort", &mut s.openai_effort, &EFFORTS);
                        text_row(
                            ui,
                            "Server address",
                            &mut s.openai_base_url,
                            "empty: OpenAI; or http://localhost:11434/v1",
                        );
                    });

                    section(ui, "MCP servers");
                    ui.weak(
                        "Their tools are offered to the API chats, from the next new chat on. \
                         Claude Code and Codex have their own MCP settings. A server is a \
                         program that runs with your rights: only add ones you trust.",
                    );
                    connect = self.mcp_servers_ui(ui, &mut s);
                });
            });
        self.ai.settings_open = open;
        if s != self.settings.ai {
            if s.claude_code_command != self.settings.ai.claude_code_command
                || s.codex_command != self.settings.ai.codex_command
            {
                self.ai.cli_installed.clear();
            }
            self.settings.ai = s;
            self.settings_changed(ctx);
        }
        if connect {
            let servers = mcp_servers(&self.settings.ai);
            let root = self.ai_root();
            match self.ai_engine(ctx) {
                Ok(e) => e.connect_mcp(servers, root),
                Err(e) => self.notify(e),
            }
        }
    }

    /// The list of servers; returns whether to connect to them now.
    fn mcp_servers_ui(&mut self, ui: &mut Ui, s: &mut AiSettings) -> bool {
        let status = self
            .ai
            .engine
            .as_ref()
            .map(|e| e.hub.status())
            .unwrap_or_default();
        let error = c32(self.theme.ui.error);
        self.ai.env_text.resize(s.mcp_servers.len(), String::new());
        let mut remove = None;
        for (i, m) in s.mcp_servers.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut m.enabled, "");
                        ui.add(
                            egui::TextEdit::singleline(&mut m.name)
                                .hint_text("name")
                                .desired_width(160.0),
                        );
                        match status.get(m.name.trim()).filter(|_| m.enabled) {
                            Some(McpStatus::Connecting) => {
                                ui.weak("connecting…");
                            }
                            Some(McpStatus::Connected { tools }) => {
                                ui.label(format!("✔ {} tools", tools.len()))
                                    .on_hover_text(tools.join("\n"));
                            }
                            Some(McpStatus::Failed(e)) => {
                                ui.colored_label(error, "✖ failed").on_hover_text(e);
                            }
                            None => {}
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Remove").clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                    egui::Grid::new("mcp").num_columns(2).show(ui, |ui| {
                        if m.url.is_empty() {
                            text_row(ui, "Command", &mut m.command, "npx");
                            ui.label("Arguments").on_hover_text("One per line");
                            let mut args = m.args.join("\n");
                            if ui
                                .add(
                                    egui::TextEdit::multiline(&mut args)
                                        .hint_text("one per line")
                                        .desired_rows(2)
                                        .desired_width(340.0),
                                )
                                .changed()
                            {
                                m.args = if args.is_empty() {
                                    Vec::new()
                                } else {
                                    args.split('\n').map(str::to_owned).collect()
                                };
                            }
                            ui.end_row();
                            ui.label("Environment").on_hover_text(
                                "Saved as plain text in settings.toml. The server also gets the \
                                 variables Phorge was started with.",
                            );
                            let env = &mut self.ai.env_text[i];
                            if ui
                                .add(
                                    egui::TextEdit::multiline(env)
                                        .hint_text("NAME=value, one per line")
                                        .desired_rows(1)
                                        .desired_width(340.0),
                                )
                                .changed()
                            {
                                m.env = parse_env(env);
                            }
                            ui.end_row();
                        }
                        if m.command.is_empty() {
                            text_row(ui, "or address", &mut m.url, "https://example.com/mcp");
                            if !m.url.is_empty() {
                                text_row(
                                    ui,
                                    "Token variable",
                                    &mut m.token_env,
                                    "environment variable holding the token",
                                );
                            }
                        }
                    });
                });
            });
        }
        if let Some(i) = remove {
            s.mcp_servers.remove(i);
            self.ai.env_text.remove(i);
        }
        let mut connect = false;
        ui.horizontal(|ui| {
            if ui.button("Add a server").clicked() {
                s.mcp_servers.push(McpServerSettings::default());
                self.ai.env_text.push(String::new());
            }
            connect = ui
                .add_enabled(
                    !s.mcp_servers.is_empty(),
                    egui::Button::new("Connect and list tools"),
                )
                .clicked();
        });
        connect
    }
}

/// Deletes the link files that sessions which crashed left behind.
fn remove_old_links(dir: &std::path::Path) {
    let week = std::time::Duration::from_secs(7 * 24 * 3600);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|a| a > week));
        if old && e.file_name().to_string_lossy().starts_with("ide-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn parse_env(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.to_owned()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

fn text_row(ui: &mut Ui, name: &str, value: &mut String, hint: &str) {
    let l = ui.label(name);
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(340.0),
    )
    .labelled_by(l.id);
    ui.end_row();
}

/// A text field with a menu of usual values.
fn choice_row(ui: &mut Ui, name: &str, value: &mut String, choices: &[&str]) {
    let l = ui.label(name);
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(value)
                .hint_text("default")
                .desired_width(200.0),
        )
        .labelled_by(l.id);
        ui.menu_button("▾", |ui| {
            for c in choices {
                if ui.button(*c).clicked() {
                    *value = (*c).to_owned();
                    ui.close();
                }
            }
        });
    });
    ui.end_row();
}

/// Plain text in a box that scrolls.
fn thumbnail(ui: &mut Ui, a: &Attachment, side: f32) {
    let size = a.thumb.size_vec2();
    let size = size * (side / size.max_elem()).min(1.0);
    ui.add(egui::Image::new(egui::load::SizedTexture::new(a.thumb.id(), size)).alt_text(&a.name))
        .on_hover_text(&a.name);
}

fn mono(ui: &mut Ui, id: &str, text: &str, height: f32) {
    ScrollArea::both()
        .id_salt(id)
        .max_height(height)
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).monospace().size(12.0)).extend());
        });
}

fn detail(ui: &mut Ui, t: &ToolEntry, theme: &phorge_config::Theme) {
    if t.detail.is_empty() {
        return;
    }
    if t.server.is_none() && matches!(t.call.name.as_str(), "edit_file" | "write_file") {
        let (add, del) = (Color32::from_rgb(0x57, 0xa6, 0x4a), c32(theme.ui.error));
        ScrollArea::both()
            .id_salt("diff")
            .max_height(280.0)
            .show(ui, |ui| {
                for (n, line) in t.detail.lines().enumerate().skip(2) {
                    let color = match line.as_bytes().first() {
                        Some(b'+') => add,
                        Some(b'-') => del,
                        _ => c32(theme.ui.text_muted),
                    };
                    let text = RichText::new(line).monospace().size(12.0).color(color);
                    ui.push_id(n, |ui| ui.add(egui::Label::new(text).extend()));
                }
            });
    } else if t.call.name == "run_command" {
        // All of it, wrapped: nothing may hide at the end of a long line.
        ui.add(egui::Label::new(RichText::new(&t.detail).monospace()).wrap());
    } else {
        mono(ui, "input", &t.detail, 200.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_checked() {
        let m = |name: &str, command: &str| McpServerSettings {
            name: name.into(),
            command: command.into(),
            args: vec!["-y".into(), String::new()],
            ..Default::default()
        };
        let s = AiSettings {
            mcp_servers: vec![m("a", "npx"), m("a", "other"), m("", "npx"), m("b", "")],
            ..Default::default()
        };
        let got = mcp_servers(&s);
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].name.as_str(), &got[0].args),
            ("a", &vec!["-y".to_owned()])
        );
        assert_eq!(
            parse_env("A=1\nB=x=y\nnope\n=z"),
            BTreeMap::from([("A".into(), "1".into()), ("B".into(), "x=y".into())])
        );
    }
}
