//! Xdebug client speaking DBGp (<https://xdebug.org/docs/dbgp>).
//!
//! The IDE listens (port 9003 by default) and Xdebug connects to it when a
//! PHP script starts with `xdebug.mode=debug`. One background thread owns
//! the listener and the active session; the UI talks to it through
//! [`DebugCommand`]s and receives [`DebugEvent`]s.
//!
//! While the script runs, Xdebug does not read commands, so a stop request
//! during execution detaches (closes the connection) and lets it finish.

mod protocol;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};

use protocol::{Conn, Interrupt};
pub use protocol::{path_to_uri, uri_to_path};

/// Line breakpoints: file -> 1-based line -> condition (empty = always).
pub type Breakpoints = BTreeMap<PathBuf, BTreeMap<usize, String>>;

/// Maps a server path prefix (e.g. `/var/www/html` in a container) to the
/// local project folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathMap {
    pub remote: String,
    pub local: PathBuf,
}

#[derive(Debug, Clone)]
pub enum DebugCommand {
    Run,
    StepOver,
    StepInto,
    StepOut,
    /// Ends the session (the script is aborted when paused).
    Stop,
    SetBreakpoints(Breakpoints),
    /// Shows the variables of another stack frame (0 = innermost).
    SelectFrame(usize),
    /// Evaluates a PHP expression in the paused context.
    Eval(String),
    /// Loads the children of a variable (by its full name).
    Expand(String),
    /// Stops listening and ends the thread.
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub function: String,
    pub file: Option<PathBuf>,
    /// 1-based.
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    /// Expression that reaches this value (for loading its children).
    pub fullname: String,
    pub kind: String,
    pub value: String,
    pub has_children: bool,
    /// Children already loaded (a few levels deep); more via `Expand`.
    pub children: Vec<Variable>,
}

#[derive(Debug, Clone)]
pub enum DebugEvent {
    Listening(u16),
    ListenFailed(String),
    SessionStarted {
        file: Option<PathBuf>,
    },
    Paused {
        frames: Vec<Frame>,
        variables: Vec<Variable>,
    },
    Variables {
        frame: usize,
        variables: Vec<Variable>,
    },
    Evaluated {
        expr: String,
        result: Result<Variable, String>,
    },
    Expanded {
        fullname: String,
        children: Vec<Variable>,
    },
    Running,
    SessionEnded,
    Log(String),
}

/// Handle to the debugger thread; dropping it shuts the thread down.
pub struct Debugger {
    tx: Sender<DebugCommand>,
}

impl Debugger {
    pub fn send(&self, cmd: DebugCommand) {
        let _ = self.tx.send(cmd);
    }
}

impl Drop for Debugger {
    fn drop(&mut self) {
        let _ = self.tx.send(DebugCommand::Shutdown);
    }
}

/// Starts listening for Xdebug on `port` (0 picks a free port; the chosen
/// one is reported by [`DebugEvent::Listening`]).
pub fn listen(
    port: u16,
    breakpoints: Breakpoints,
    mappings: Vec<PathMap>,
) -> (Debugger, Receiver<DebugEvent>) {
    let (cmd_tx, cmd_rx) = unbounded();
    let (ev_tx, ev_rx) = unbounded();
    thread::Builder::new()
        .name("xdebug".into())
        .spawn(move || {
            let mut worker = Worker {
                cmds: cmd_rx,
                events: ev_tx,
                breakpoints,
                mappings,
                frame: 0,
            };
            worker.run(port);
        })
        .expect("spawn debugger thread");
    (Debugger { tx: cmd_tx }, ev_rx)
}

/// A server file URI -> local path, through the path mappings.
pub fn to_local(uri: &str, mappings: &[PathMap]) -> Option<PathBuf> {
    let path = protocol::uri_path(uri)?;
    for m in mappings {
        let remote = m.remote.trim_end_matches('/');
        if let Some(rest) = path
            .strip_prefix(remote)
            .filter(|r| r.is_empty() || r.starts_with('/'))
        {
            let mut local = m.local.clone();
            for part in rest.split('/').filter(|p| !p.is_empty()) {
                local.push(part);
            }
            return Some(local);
        }
    }
    uri_to_path(uri)
}

/// A local path -> the server's file URI, through the path mappings.
pub fn to_remote(path: &Path, mappings: &[PathMap]) -> String {
    for m in mappings {
        if let Ok(rest) = path.strip_prefix(&m.local) {
            let rest: Vec<String> = rest
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            let remote = format!("{}/{}", m.remote.trim_end_matches('/'), rest.join("/"));
            return path_to_uri(Path::new(&remote));
        }
    }
    path_to_uri(path)
}

struct Worker {
    cmds: Receiver<DebugCommand>,
    events: Sender<DebugEvent>,
    breakpoints: Breakpoints,
    mappings: Vec<PathMap>,
    frame: usize,
}

/// Why a session ended.
enum End {
    Finished,
    Shutdown,
}

type BreakpointIds = BTreeMap<(PathBuf, usize, String), String>;

impl Worker {
    fn emit(&self, ev: DebugEvent) {
        let _ = self.events.send(ev);
    }

    fn run(&mut self, port: u16) {
        let listener = match TcpListener::bind(("127.0.0.1", port)).and_then(|l| {
            l.set_nonblocking(true)?;
            Ok(l)
        }) {
            Ok(l) => l,
            Err(e) => return self.emit(DebugEvent::ListenFailed(format!("port {port}: {e}"))),
        };
        let port = listener.local_addr().map_or(port, |a| a.port());
        self.emit(DebugEvent::Listening(port));
        loop {
            // Between sessions only breakpoint updates and shutdown matter.
            loop {
                match self.cmds.try_recv() {
                    Ok(DebugCommand::SetBreakpoints(b)) => self.breakpoints = b,
                    Ok(DebugCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => break,
                }
            }
            match listener.accept() {
                Ok((stream, _)) => match self.session(stream) {
                    Ok(End::Shutdown) => return,
                    Ok(End::Finished) => self.emit(DebugEvent::SessionEnded),
                    Err(e) => {
                        self.emit(DebugEvent::Log(format!("session error: {e}")));
                        self.emit(DebugEvent::SessionEnded);
                    }
                },
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(100))
                }
                Err(e) => {
                    self.emit(DebugEvent::Log(format!("accept failed: {e}")));
                    thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }

    fn session(&mut self, stream: TcpStream) -> io::Result<End> {
        stream.set_nonblocking(false)?;
        let mut conn = Conn::new(stream)?;
        let init = conn.read_packet(&mut || None)?;
        let maps = self.mappings.clone();
        let local = move |u: &str| to_local(u, &maps);
        let file = protocol::attr(&init, "init", "fileuri").and_then(|u| local(&u));
        self.emit(DebugEvent::SessionStarted { file });

        for (name, value) in [
            ("max_depth", "2"),
            ("max_children", "200"),
            ("max_data", "4096"),
        ] {
            conn.call("feature_set", &format!("-n {name} -v {value}"), &mut || {
                None
            })?;
        }
        let mut ids = BreakpointIds::new();
        self.sync_breakpoints(&mut conn, &mut ids)?;

        let mut next = "run";
        loop {
            self.emit(DebugEvent::Running);
            // Running: only a stop/shutdown request can interrupt the wait.
            let cmds = self.cmds.clone();
            let mut pending_bps = None;
            let mut check = || loop {
                match cmds.try_recv() {
                    Ok(DebugCommand::Stop) => return Some(Interrupt::Detach),
                    Ok(DebugCommand::Shutdown) | Err(TryRecvError::Disconnected) => {
                        return Some(Interrupt::Shutdown);
                    }
                    Ok(DebugCommand::SetBreakpoints(b)) => pending_bps = Some(b),
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => return None,
                }
            };
            let resp = match conn.call(next, "", &mut check) {
                Ok(r) => r,
                Err(e) if e.kind() == ErrorKind::Interrupted => {
                    let shutdown = e.to_string().contains("shutdown");
                    return Ok(if shutdown {
                        End::Shutdown
                    } else {
                        End::Finished
                    });
                }
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(End::Finished),
                Err(e) => return Err(e),
            };
            if let Some(b) = pending_bps {
                self.breakpoints = b;
            }
            let status = protocol::attr(&resp, "response", "status").unwrap_or_default();
            if status != "break" {
                // "stopping" / "stopped": let the script end cleanly.
                let _ = conn.call("stop", "", &mut || None);
                return Ok(End::Finished);
            }
            self.sync_breakpoints(&mut conn, &mut ids)?;
            self.frame = 0;
            let frames = protocol::frames(&conn.call("stack_get", "", &mut || None)?, &local);
            let variables = protocol::variables(&conn.call("context_get", "-d 0", &mut || None)?);
            self.emit(DebugEvent::Paused { frames, variables });

            // Paused: wait for the user's choice.
            next = loop {
                match self.cmds.recv() {
                    Ok(DebugCommand::Run) => break "run",
                    Ok(DebugCommand::StepOver) => break "step_over",
                    Ok(DebugCommand::StepInto) => break "step_into",
                    Ok(DebugCommand::StepOut) => break "step_out",
                    Ok(DebugCommand::Stop) => {
                        let _ = conn.call("stop", "", &mut || None);
                        return Ok(End::Finished);
                    }
                    Ok(DebugCommand::SetBreakpoints(b)) => {
                        self.breakpoints = b;
                        self.sync_breakpoints(&mut conn, &mut ids)?;
                    }
                    Ok(DebugCommand::SelectFrame(depth)) => {
                        self.frame = depth;
                        let xml = conn.call("context_get", &format!("-d {depth}"), &mut || None)?;
                        self.emit(DebugEvent::Variables {
                            frame: depth,
                            variables: protocol::variables(&xml),
                        });
                    }
                    Ok(DebugCommand::Eval(expr)) => {
                        let result = match conn.call(
                            "eval",
                            &format!("-- {}", protocol::b64(&expr)),
                            &mut || None,
                        ) {
                            Ok(xml) => protocol::variables(&xml)
                                .into_iter()
                                .next()
                                .ok_or_else(|| "no value".to_owned()),
                            Err(e) if e.kind() == ErrorKind::Other => Err(e.to_string()),
                            Err(e) => return Err(e),
                        };
                        self.emit(DebugEvent::Evaluated { expr, result });
                    }
                    Ok(DebugCommand::Expand(fullname)) => {
                        let args =
                            format!("-d {} -n {}", self.frame, protocol::quote_arg(&fullname));
                        let children = match conn.call("property_get", &args, &mut || None) {
                            Ok(xml) => protocol::variables(&xml)
                                .into_iter()
                                .next()
                                .map(|v| v.children)
                                .unwrap_or_default(),
                            Err(e) if e.kind() == ErrorKind::Other => Vec::new(),
                            Err(e) => return Err(e),
                        };
                        self.emit(DebugEvent::Expanded { fullname, children });
                    }
                    Ok(DebugCommand::Shutdown) | Err(_) => {
                        let _ = conn.call("detach", "", &mut || None);
                        return Ok(End::Shutdown);
                    }
                }
            };
        }
    }

    /// Adds and removes breakpoints so Xdebug's set matches the wanted one.
    /// A breakpoint Xdebug rejects (e.g. a bad condition) is reported, not fatal.
    fn sync_breakpoints(&self, conn: &mut Conn, ids: &mut BreakpointIds) -> io::Result<()> {
        let want: BTreeSet<(PathBuf, usize, String)> = self
            .breakpoints
            .iter()
            .flat_map(|(p, lines)| {
                lines
                    .iter()
                    .map(move |(l, c)| (p.clone(), *l, c.trim().to_owned()))
            })
            .collect();
        let stale: Vec<_> = ids.keys().filter(|k| !want.contains(*k)).cloned().collect();
        for key in stale {
            if let Some(id) = ids.remove(&key) {
                let _ = conn.call("breakpoint_remove", &format!("-d {id}"), &mut || None);
            }
        }
        for key in want {
            if ids.contains_key(&key) {
                continue;
            }
            let uri = to_remote(&key.0, &self.mappings);
            let args = if key.2.is_empty() {
                format!("-t line -f {uri} -n {}", key.1)
            } else {
                format!(
                    "-t conditional -f {uri} -n {} -- {}",
                    key.1,
                    protocol::b64(&key.2)
                )
            };
            match conn.call("breakpoint_set", &args, &mut || None) {
                Ok(resp) => {
                    if let Some(id) = protocol::attr(&resp, "response", "id") {
                        ids.insert(key, id);
                    }
                }
                Err(e) if e.kind() == ErrorKind::Other => {
                    self.emit(DebugEvent::Log(format!(
                        "breakpoint {}:{} rejected: {e}",
                        key.0.display(),
                        key.1
                    )));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_mappings_both_ways() {
        let local = if cfg!(windows) {
            PathBuf::from(r"C:\work\shop")
        } else {
            PathBuf::from("/work/shop")
        };
        let maps = vec![PathMap {
            remote: "/var/www/html".into(),
            local: local.clone(),
        }];
        let l = to_local("file:///var/www/html/src/User.php", &maps).unwrap();
        assert_eq!(l, local.join("src").join("User.php"));
        assert_eq!(to_remote(&l, &maps), "file:///var/www/html/src/User.php");
        // Unmapped paths pass through.
        assert_eq!(
            to_local("file:///other/x.php", &maps),
            uri_to_path("file:///other/x.php")
        );
    }
}
