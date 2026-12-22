//! The IDE as an MCP server, for assistants that run outside of it.
//!
//! The assistant starts `phorge --mcp <file>` ([`bridge`]) as a stdio server.
//! The file, private to the user, says where the running IDE listens on the
//! loopback interface and the token to show; the bridge then only copies
//! bytes. The token is made anew each time, and a connection that does not
//! open with it is dropped.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::oneshot;

use crate::{AiEvent, Emit, ToolCall, ToolSpec};

const TOKEN_LEN: usize = 64;

/// Listens until dropped.
pub struct IdeServer {
    file: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl IdeServer {
    /// The file to give to `phorge --mcp`.
    pub fn file(&self) -> &Path {
        &self.file
    }
}

impl Drop for IdeServer {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.file);
    }
}

pub(crate) fn start(
    rt: &tokio::runtime::Runtime,
    emit: Emit,
    tools: Vec<ToolSpec>,
    file: PathBuf,
) -> std::io::Result<IdeServer> {
    let listener = rt.block_on(tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
    let addr = listener.local_addr()?;
    let mut raw = [0u8; TOKEN_LEN / 2];
    getrandom::fill(&mut raw).map_err(std::io::Error::other)?;
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    write_private(
        &file,
        &json!({ "address": addr.to_string(), "token": token }).to_string(),
    )?;
    let handler = Handler {
        emit,
        tools: Arc::new(tools),
    };
    let task = rt.spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let handler = handler.clone();
            let token = token.clone();
            tokio::spawn(async move {
                let mut shown = [0u8; TOKEN_LEN];
                let read =
                    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut shown));
                if !matches!(read.await, Ok(Ok(_))) || !same(&shown, token.as_bytes()) {
                    return;
                }
                if let Ok(s) = handler.serve(stream.into_split()).await {
                    let _ = s.waiting().await;
                }
            });
        }
    });
    Ok(IdeServer { file, task })
}

/// Compares without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // The mode only counts for a new file.
    let _ = std::fs::remove_file(path);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)?.write_all(text.as_bytes())
}

#[derive(Clone)]
struct Handler {
    emit: Emit,
    tools: Arc<Vec<ToolSpec>>,
}

impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("phorge", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "The Phorge IDE the user is working in. Use it to see which file and selection \
                 they are looking at and the problems the IDE reports, and to show them a file.",
            )
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = self
            .tools
            .iter()
            .map(|t| {
                let schema = t.schema.as_object().cloned().unwrap_or_default();
                Tool::new(t.name.clone(), t.description.clone(), Arc::new(schema))
                    .with_annotations(ToolAnnotations::new().read_only(t.read_only))
            })
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if !self.tools.iter().any(|t| t.name == request.name) {
            return Err(ErrorData::invalid_params("unknown tool", None));
        }
        let (reply, answer) = oneshot::channel();
        (self.emit)(AiEvent::IdeCall {
            call: ToolCall {
                id: String::new(),
                name: request.name.into_owned(),
                input: Value::Object(request.arguments.unwrap_or_default()),
            },
            reply,
        });
        let content = |t: String| vec![ContentBlock::text(t)];
        let result = match tokio::time::timeout(Duration::from_secs(20), answer).await {
            Ok(Ok(r)) if r.is_error => CallToolResult::error(content(r.text)),
            Ok(Ok(r)) => CallToolResult::success(content(r.text)),
            _ => CallToolResult::error(content("The IDE did not answer.".into())),
        };
        Ok(result.into())
    }
}

/// `phorge --mcp <file>`: joins stdin and stdout to the running IDE.
pub fn bridge(file: &Path) -> std::io::Result<()> {
    let text = std::fs::read_to_string(file)?;
    let v: Value = serde_json::from_str(&text)?;
    let bad = || std::io::Error::other("not a Phorge connection file");
    let addr: SocketAddr = v["address"]
        .as_str()
        .and_then(|a| a.parse().ok())
        .filter(|a: &SocketAddr| a.ip().is_loopback())
        .ok_or_else(bad)?;
    let token = v["token"].as_str().ok_or_else(bad)?;
    let mut socket = TcpStream::connect(addr)?;
    socket.set_nodelay(true)?;
    socket.write_all(token.as_bytes())?;
    let mut up = socket.try_clone()?;
    std::thread::spawn(move || {
        let _ = pump(&mut std::io::stdin().lock(), &mut up);
        let _ = up.shutdown(Shutdown::Write);
    });
    pump(&mut socket, &mut std::io::stdout().lock())
}

/// Copies, flushing after each read: messages must not wait in a buffer.
fn pump(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<()> {
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buf[..n])?;
        to.flush()?;
    }
}
