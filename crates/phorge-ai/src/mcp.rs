//! MCP client: connections to the servers the user configured, over stdio or
//! streamable HTTP, and their tools.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock,
    Implementation,
};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess, which_command};
use rmcp::{RoleClient, ServiceExt};
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::sync::Mutex as AsyncMutex;

use crate::{AiEvent, Emit, ToolReply, ToolSpec, clip};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(300);
/// Tool names are limited to 64 characters by the OpenAI API.
const MAX_NAME: usize = 64;
const MAX_RESULT: usize = 60_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    /// Program and arguments of a local server…
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// …or the address of a remote one.
    pub url: String,
    /// Environment variable holding the remote server's token.
    pub token_env: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpStatus {
    Connecting,
    Connected { tools: Vec<String> },
    Failed(String),
}

struct Tool {
    spec: ToolSpec,
    /// Its name on the server.
    name: String,
}

struct Connection {
    config: McpServer,
    cwd: Option<PathBuf>,
    client: Option<RunningService<RoleClient, ClientConfig>>,
    tools: Vec<Tool>,
}

pub struct McpHub {
    emit: Emit,
    connections: AsyncMutex<Vec<Connection>>,
    /// For the UI, which must not wait for a connection being made.
    status: Mutex<BTreeMap<String, McpStatus>>,
}

impl McpHub {
    pub(crate) fn new(emit: Emit) -> Self {
        Self {
            emit,
            connections: AsyncMutex::new(Vec::new()),
            status: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn status(&self) -> BTreeMap<String, McpStatus> {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_status(&self, name: &str, status: McpStatus) {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_owned(), status);
        (self.emit)(AiEvent::McpChanged);
    }

    /// Makes the connections match `servers`; working ones are kept, and
    /// failed ones are tried again.
    pub(crate) async fn sync(&self, servers: Vec<McpServer>, cwd: Option<PathBuf>) {
        let mut conns = self.connections.lock().await;
        let mut old = std::mem::take(&mut *conns);
        let mut kept = Vec::new();
        let mut fresh = Vec::new();
        for config in servers {
            let alive = old.iter().position(|c| {
                c.config == config
                    && c.cwd == cwd
                    && c.client.as_ref().is_some_and(|s| !s.is_closed())
            });
            match alive {
                Some(i) => kept.push(old.remove(i)),
                None => fresh.push(config),
            }
        }
        for c in old {
            self.status
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&c.config.name);
            if let Some(client) = c.client {
                let _ = tokio::time::timeout(Duration::from_secs(3), client.cancel()).await;
            }
        }
        for c in &fresh {
            self.set_status(&c.name, McpStatus::Connecting);
        }
        let made = futures_util::future::join_all(fresh.into_iter().map(|config| async {
            let r = tokio::time::timeout(CONNECT_TIMEOUT, connect(&config, cwd.as_ref())).await;
            let r = r.unwrap_or_else(|_| Err("no answer within a minute".into()));
            (config, r)
        }))
        .await;
        for (config, r) in made {
            let (client, tools, status) = match r {
                Ok((client, tools)) => {
                    let names = tools.iter().map(|t| t.name.clone()).collect();
                    (Some(client), tools, McpStatus::Connected { tools: names })
                }
                Err(e) => (None, Vec::new(), McpStatus::Failed(e)),
            };
            self.set_status(&config.name, status);
            kept.push(Connection {
                config,
                cwd: cwd.clone(),
                client,
                tools,
            });
        }
        // Always the same order, whatever connected first.
        kept.sort_by(|a, b| a.config.name.cmp(&b.config.name));
        unique_names(&mut kept);
        *conns = kept;
        drop(conns);
        (self.emit)(AiEvent::McpChanged);
    }

    pub(crate) async fn tools(&self) -> Vec<ToolSpec> {
        let conns = self.connections.lock().await;
        conns
            .iter()
            .flat_map(|c| c.tools.iter().map(|t| t.spec.clone()))
            .collect()
    }

    /// The server offering the tool the model knows as `name`.
    pub(crate) async fn server_of(&self, name: &str) -> Option<String> {
        let conns = self.connections.lock().await;
        conns
            .iter()
            .find(|c| c.tools.iter().any(|t| t.spec.name == name))
            .map(|c| c.config.name.clone())
    }

    pub(crate) async fn call(&self, name: &str, input: Value) -> ToolReply {
        let (peer, tool) = {
            let conns = self.connections.lock().await;
            let found = conns.iter().find_map(|c| {
                let t = c.tools.iter().find(|t| t.spec.name == name)?;
                Some((c.client.as_ref()?.peer().clone(), t.name.clone()))
            });
            match found {
                Some(f) => f,
                None => return ToolReply::error(format!("There is no tool named {name}.")),
            }
        };
        let mut params = CallToolRequestParams::new(tool);
        if let Value::Object(args) = input {
            params = params.with_arguments(args);
        }
        match tokio::time::timeout(CALL_TIMEOUT, peer.call_tool(params)).await {
            Ok(Ok(r)) => reply(r),
            Ok(Err(e)) => ToolReply::error(e.to_string()),
            Err(_) => ToolReply::error("The MCP server did not answer within 5 minutes."),
        }
    }

    pub(crate) async fn close(&self) {
        let conns = std::mem::take(&mut *self.connections.lock().await);
        futures_util::future::join_all(
            conns
                .into_iter()
                .filter_map(|c| c.client)
                .map(RunningService::cancel),
        )
        .await;
    }
}

type Connected = (RunningService<RoleClient, ClientConfig>, Vec<Tool>);

async fn connect(config: &McpServer, cwd: Option<&PathBuf>) -> Result<Connected, String> {
    let info = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("phorge", env!("CARGO_PKG_VERSION")),
    );
    let client = if config.url.is_empty() {
        let mut cmd =
            which_command(&config.command).map_err(|e| format!("`{}`: {e}", config.command))?;
        cmd.args(&config.args).envs(&config.env);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        #[allow(unused_mut)]
        let mut cmd = process_wrap::tokio::CommandWrap::from(cmd);
        // CREATE_NO_WINDOW: no console flashes up next to the IDE.
        #[cfg(windows)]
        cmd.wrap(process_wrap::tokio::CreationFlags(0x0800_0000));
        let (transport, stderr) = TokioChildProcess::builder(cmd)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("`{}`: {e}", config.command))?;
        // Kept for the error message; read to the end so it never blocks.
        let log = std::sync::Arc::new(Mutex::new(Vec::new()));
        if let Some(mut s) = stderr {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                while let Ok(n @ 1..) = s.read(&mut buf).await {
                    let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
                    if log.len() < 4096 {
                        log.extend_from_slice(&buf[..n]);
                    }
                }
            });
        }
        match info.serve(transport).await {
            Ok(c) => c,
            Err(e) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let log = log.lock().unwrap_or_else(PoisonError::into_inner);
                let log = String::from_utf8_lossy(&log);
                return Err(clip(format!("{e}\n{}", log.trim()).trim(), 1000));
            }
        }
    } else {
        let mut http = StreamableHttpClientTransportConfig::with_uri(config.url.as_str());
        if !config.token_env.is_empty() {
            let token = std::env::var(&config.token_env)
                .map_err(|_| format!("the variable {} is not set", config.token_env))?;
            http = http.auth_header(token);
        }
        info.serve(StreamableHttpClientTransport::from_config(http))
            .await
            .map_err(|e| clip(&e.to_string(), 1000))?
    };
    let tools = client.list_all_tools().await.map_err(|e| e.to_string())?;
    let tools = tools
        .into_iter()
        .map(|t| Tool {
            spec: ToolSpec {
                name: public_name(&config.name, &t.name),
                description: t.description.as_deref().unwrap_or_default().to_owned(),
                schema: Value::Object((*t.input_schema).clone()),
                read_only: false,
            },
            name: t.name.into_owned(),
        })
        .collect();
    Ok((client, tools))
}

/// `mcp__<server>__<tool>`, in the characters the APIs accept.
fn public_name(server: &str, tool: &str) -> String {
    let mut s: String = format!("mcp__{server}__{tool}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    s.truncate(MAX_NAME);
    s
}

/// Two tools may shorten to the same name: number the later ones.
fn unique_names(conns: &mut [Connection]) {
    let mut seen = HashSet::new();
    for t in conns.iter_mut().flat_map(|c| &mut c.tools) {
        let base = t.spec.name.clone();
        let mut n = 2;
        while !seen.insert(t.spec.name.clone()) {
            let suffix = format!("_{n}");
            let mut s = base.clone();
            s.truncate(MAX_NAME - suffix.len());
            t.spec.name = s + &suffix;
            n += 1;
        }
    }
}

fn reply(r: CallToolResult) -> ToolReply {
    let mut parts: Vec<String> = r
        .content
        .iter()
        .map(|c| match c {
            ContentBlock::Text(t) => t.text.clone(),
            ContentBlock::Image(_) => "[image]".into(),
            ContentBlock::Audio(_) => "[audio]".into(),
            other => serde_json::to_string(other).unwrap_or_default(),
        })
        .collect();
    if parts.is_empty()
        && let Some(v) = &r.structured_content
    {
        parts.push(v.to_string());
    }
    ToolReply {
        text: clip(&parts.join("\n"), MAX_RESULT),
        is_error: r.is_error.unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_the_apis() {
        assert_eq!(public_name("my db", "run.query"), "mcp__my_db__run_query");
        let long = public_name("server", &"x".repeat(100));
        assert_eq!(long.len(), MAX_NAME);
        let tool = |n: &str| Tool {
            spec: ToolSpec {
                name: public_name("s", n),
                description: String::new(),
                schema: Value::Null,
                read_only: false,
            },
            name: n.into(),
        };
        let mut c = [Connection {
            config: McpServer::default(),
            cwd: None,
            client: None,
            tools: vec![tool(&"x".repeat(99)), tool(&"x".repeat(100)), tool("a")],
        }];
        unique_names(&mut c);
        let names: HashSet<_> = c[0].tools.iter().map(|t| t.spec.name.clone()).collect();
        assert_eq!(names.len(), 3);
        assert!(names.iter().all(|n| n.len() <= MAX_NAME));
    }
}
