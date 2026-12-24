//! The AI side of Phorge, without any UI:
//!
//! - chats over an API key ([`Ai::send`]): the Claude API and the OpenAI
//!   Responses API, streamed, with tools;
//! - an MCP client ([`mcp`]) that offers the user's MCP servers to those chats;
//! - an MCP server ([`ide_server`]) that offers the IDE to assistants running
//!   outside of it, such as Claude Code or Codex in the terminal.
//!
//! Everything runs on a background runtime and reports through one callback.
//! Tools are never run here without an answer from the application: it runs
//! the IDE's own tools, and approves or refuses the ones of MCP servers.

mod claude;
pub mod ide_server;
pub mod keys;
pub mod mcp;
mod openai;

use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};

pub use mcp::{McpHub, McpServer, McpStatus};

/// Replies a turn may take before it stops (each one can call tools).
const MAX_STEPS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    OpenAi,
}

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the input.
    pub schema: Value,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolReply {
    pub text: String,
    pub is_error: bool,
}

impl ToolReply {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

/// A picture sent with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    pub data: Arc<[u8]>,
}

impl Image {
    fn base64(&self) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(&self.data)
    }
}

/// What the user says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserMessage {
    pub text: String,
    pub images: Vec<Image>,
}

impl From<&str> for UserMessage {
    fn from(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            images: Vec::new(),
        }
    }
}

/// The application's answer to a tool call.
#[derive(Debug)]
pub enum Decision {
    /// The result (IDE tools), or a refusal.
    Reply(ToolReply),
    /// Go ahead with the call to the MCP server.
    RunMcp,
}

pub type Reply<T> = oneshot::Sender<T>;

/// What happens in the background. `turn` is the number [`Ai::send`] returned.
#[derive(Debug)]
pub enum AiEvent {
    /// More text of the answer.
    Text { turn: u64, text: String },
    /// The model wants to call a tool; nothing goes on until `reply` is used.
    /// `server` names the MCP server, or is `None` for an IDE tool.
    Tool {
        turn: u64,
        call: ToolCall,
        server: Option<String>,
        reply: Reply<Decision>,
    },
    /// The result of a call to an MCP server.
    ToolDone {
        turn: u64,
        id: String,
        reply: ToolReply,
    },
    /// The turn is over. `kept` tells whether the conversation remembers the
    /// user's message (a turn that failed at once leaves no trace).
    Finished {
        turn: u64,
        result: Result<(), String>,
        kept: bool,
    },
    /// An outside assistant calls an IDE tool through [`ide_server`].
    IdeCall {
        call: ToolCall,
        reply: Reply<ToolReply>,
    },
    /// The state of the MCP servers changed.
    McpChanged,
}

type Emit = Arc<dyn Fn(AiEvent) + Send + Sync>;

/// How to reach the model.
#[derive(Clone)]
pub struct Endpoint {
    pub provider: Provider,
    pub model: String,
    /// Reasoning effort (`low`…); empty: the model's default.
    pub effort: String,
    /// Another server speaking the same API; empty: the provider's own.
    pub base_url: String,
    /// `None`: looked up (see [`keys::find`]).
    pub api_key: Option<String>,
}

/// What stays the same in a conversation. Changing the instructions or the
/// tools would invalidate the model's earlier reasoning and the prompt cache,
/// so they are fixed by the first message.
#[derive(Debug, Clone, Default)]
pub struct Setup {
    pub system: String,
    /// The IDE's tools. Those of the MCP servers are added to them.
    pub tools: Vec<ToolSpec>,
}

enum History {
    Empty,
    Claude(Vec<claude::Message>),
    OpenAi(Vec<Value>),
}

struct Conversation {
    history: History,
    setup: Option<Frozen>,
}

#[derive(Clone)]
struct Frozen {
    system: String,
    tools: Vec<ToolSpec>,
}

/// One reply of the model.
enum Step {
    /// It finished.
    Done,
    /// It wants the results of these calls (an unusable one has an error).
    Calls(Vec<(ToolCall, Option<ToolReply>)>),
    /// It wants to go on by itself.
    Continue,
}

pub struct Ai {
    rt: tokio::runtime::Runtime,
    emit: Emit,
    pub hub: Arc<McpHub>,
    conversation: Arc<AsyncMutex<Conversation>>,
    /// Set to true to stop the running turn.
    stop: Mutex<Option<watch::Sender<bool>>>,
    turns: std::sync::atomic::AtomicU64,
    http: reqwest::Client,
}

impl Ai {
    pub fn new(emit: impl Fn(AiEvent) + Send + Sync + 'static) -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("phorge-ai")
            .enable_all()
            .build()?;
        let emit: Emit = Arc::new(emit);
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(std::io::Error::other)?;
        Ok(Self {
            rt,
            hub: Arc::new(McpHub::new(emit.clone())),
            emit,
            conversation: Arc::new(AsyncMutex::new(Conversation {
                history: History::Empty,
                setup: None,
            })),
            stop: Mutex::new(None),
            turns: std::sync::atomic::AtomicU64::new(0),
            http,
        })
    }

    /// Connects to these MCP servers and drops the connections to others.
    pub fn connect_mcp(&self, servers: Vec<McpServer>, cwd: Option<std::path::PathBuf>) {
        let hub = self.hub.clone();
        self.rt.spawn(async move { hub.sync(servers, cwd).await });
    }

    /// Lets assistants outside the IDE call `tools`; see [`ide_server`].
    pub fn serve_ide(
        &self,
        tools: Vec<ToolSpec>,
        file: std::path::PathBuf,
    ) -> std::io::Result<ide_server::IdeServer> {
        ide_server::start(&self.rt, self.emit.clone(), tools, file)
    }

    /// Forgets the conversation and stops the running turn.
    pub fn reset(&mut self) {
        self.stop();
        self.conversation = Arc::new(AsyncMutex::new(Conversation {
            history: History::Empty,
            setup: None,
        }));
    }

    pub fn stop(&self) {
        let stop = self
            .stop
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(s) = stop {
            let _ = s.send(true);
        }
    }

    /// Sends a message; the answer arrives as events with the number returned.
    /// The MCP servers are connected first when the conversation is new.
    pub fn send(
        &self,
        endpoint: Endpoint,
        setup: Setup,
        servers: Vec<McpServer>,
        cwd: Option<std::path::PathBuf>,
        message: UserMessage,
    ) -> u64 {
        self.stop();
        let turn = 1 + self
            .turns
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (stop_tx, mut stop_rx) = watch::channel(false);
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = Some(stop_tx);
        let mut run = Run {
            turn,
            endpoint,
            emit: self.emit.clone(),
            hub: self.hub.clone(),
            http: self.http.clone(),
        };
        let conversation = self.conversation.clone();
        let emit = self.emit.clone();
        self.rt.spawn(async move {
            let mut conv = conversation.lock().await;
            let mut kept = false;
            let result = tokio::select! {
                r = run.turn(&mut conv, setup, servers, cwd, message, &mut kept) => r,
                // Only a real stop: a dropped sender ends the wait for good.
                () = async {
                    if stop_rx.wait_for(|s| *s).await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => Err("Stopped".into()),
            };
            drop(conv);
            emit(AiEvent::Finished { turn, result, kept });
        });
        turn
    }
}

impl Drop for Ai {
    fn drop(&mut self) {
        // Lets the MCP servers go; never blocks the application's exit long.
        let hub = self.hub.clone();
        self.rt.block_on(async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), hub.close()).await;
        });
    }
}

struct Run {
    turn: u64,
    endpoint: Endpoint,
    emit: Emit,
    hub: Arc<McpHub>,
    http: reqwest::Client,
}

impl Run {
    fn text(&self, text: &str) {
        (self.emit)(AiEvent::Text {
            turn: self.turn,
            text: text.to_owned(),
        });
    }

    async fn turn(
        &mut self,
        conv: &mut Conversation,
        setup: Setup,
        servers: Vec<McpServer>,
        cwd: Option<std::path::PathBuf>,
        message: UserMessage,
        kept: &mut bool,
    ) -> Result<(), String> {
        if conv.setup.is_none() {
            self.hub.sync(servers, cwd).await;
            let mut tools = setup.tools;
            tools.extend(self.hub.tools().await);
            conv.setup = Some(Frozen {
                system: setup.system,
                tools,
            });
        }
        let Some(setup) = conv.setup.clone() else {
            return Err("no conversation".into());
        };
        match self.endpoint.provider {
            // The credential store may ask to be unlocked: not on this thread.
            p if self.endpoint.api_key.is_none() => {
                let base = self.endpoint.base_url.clone();
                let key = tokio::task::spawn_blocking(move || keys::find(p, &base).0).await;
                let key = key.ok().flatten();
                if key.is_none() && p == Provider::OpenAi && self.endpoint.base_url.is_empty() {
                    return Err("No OpenAI API key: add one in the AI settings.".into());
                }
                self.endpoint.api_key = Some(key.unwrap_or_default());
            }
            _ => {}
        }
        match self.endpoint.provider {
            Provider::Claude => {
                if !matches!(conv.history, History::Claude(_)) {
                    conv.history = History::Claude(Vec::new());
                }
                let History::Claude(done) = &mut conv.history else {
                    return Ok(());
                };
                let mut chat = claude::Chat::new(&*self, &setup, done.clone())?;
                chat.user(message);
                for _ in 0..MAX_STEPS {
                    let step = chat.step().await?;
                    let more = match step {
                        Step::Done => false,
                        Step::Continue => true,
                        Step::Calls(calls) => {
                            let results = self.run_tools(calls).await;
                            chat.results(results);
                            true
                        }
                    };
                    // Only complete steps are remembered, so stopping at any
                    // point leaves a conversation that can go on.
                    done.clone_from(chat.messages());
                    *kept = true;
                    if !more {
                        return Ok(());
                    }
                }
            }
            Provider::OpenAi => {
                if !matches!(conv.history, History::OpenAi(_)) {
                    conv.history = History::OpenAi(Vec::new());
                }
                let History::OpenAi(done) = &mut conv.history else {
                    return Ok(());
                };
                let mut chat = openai::Chat::new(&*self, &setup, done.clone());
                chat.user(&message);
                for _ in 0..MAX_STEPS {
                    let step = chat.step().await?;
                    let more = match step {
                        Step::Done => false,
                        Step::Continue => true,
                        Step::Calls(calls) => {
                            let results = self.run_tools(calls).await;
                            chat.results(results);
                            true
                        }
                    };
                    done.clone_from(chat.items());
                    *kept = true;
                    if !more {
                        return Ok(());
                    }
                }
            }
        }
        Err(format!(
            "Stopped after {MAX_STEPS} steps; send another message to go on."
        ))
    }

    /// Asks the application about each call, in order, and runs the MCP ones.
    async fn run_tools(
        &self,
        calls: Vec<(ToolCall, Option<ToolReply>)>,
    ) -> Vec<(ToolCall, ToolReply)> {
        let mut out = Vec::new();
        for (call, broken) in calls {
            if let Some(reply) = broken {
                out.push((call, reply));
                continue;
            }
            let server = self.hub.server_of(&call.name).await;
            let (tx, rx) = oneshot::channel();
            (self.emit)(AiEvent::Tool {
                turn: self.turn,
                call: call.clone(),
                server,
                reply: tx,
            });
            let reply = match rx.await {
                Ok(Decision::Reply(r)) => r,
                Ok(Decision::RunMcp) => {
                    let r = self.hub.call(&call.name, call.input.clone()).await;
                    (self.emit)(AiEvent::ToolDone {
                        turn: self.turn,
                        id: call.id.clone(),
                        reply: r.clone(),
                    });
                    r
                }
                Err(_) => ToolReply::error("The IDE did not answer."),
            };
            out.push((call, reply));
        }
        out
    }
}

/// Shortens a text for a model or a message, on a character boundary.
pub fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… ({} more bytes)", &text[..end], text.len() - end)
}

#[cfg(test)]
mod tests;
