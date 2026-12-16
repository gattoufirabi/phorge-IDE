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
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};

use protocol::{Conn, Interrupt};
pub use protocol::{path_to_uri, uri_to_path};

/// Line breakpoints: file -> 1-based line numbers.
pub type Breakpoints = BTreeMap<PathBuf, BTreeSet<usize>>;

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
    pub kind: String,
    pub value: String,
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
pub fn listen(port: u16, breakpoints: Breakpoints) -> (Debugger, Receiver<DebugEvent>) {
    let (cmd_tx, cmd_rx) = unbounded();
    let (ev_tx, ev_rx) = unbounded();
    thread::Builder::new()
        .name("xdebug".into())
        .spawn(move || {
            let mut worker = Worker {
                cmds: cmd_rx,
                events: ev_tx,
                breakpoints,
            };
            worker.run(port);
        })
        .expect("spawn debugger thread");
    (Debugger { tx: cmd_tx }, ev_rx)
}

struct Worker {
    cmds: Receiver<DebugCommand>,
    events: Sender<DebugEvent>,
    breakpoints: Breakpoints,
}

/// Why a session ended.
enum End {
    Finished,
    Shutdown,
}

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
        let file = protocol::attr(&init, "init", "fileuri").and_then(|u| uri_to_path(&u));
        self.emit(DebugEvent::SessionStarted { file });

        for (name, value) in [
            ("max_depth", "2"),
            ("max_children", "100"),
            ("max_data", "2048"),
        ] {
            conn.call("feature_set", &format!("-n {name} -v {value}"), &mut || {
                None
            })?;
        }
        let mut ids: BTreeMap<(PathBuf, usize), String> = BTreeMap::new();
        let wanted = self.breakpoints.clone();
        sync_breakpoints(&mut conn, &mut ids, &wanted)?;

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
            let wanted = self.breakpoints.clone();
            sync_breakpoints(&mut conn, &mut ids, &wanted)?;
            let frames = protocol::frames(&conn.call("stack_get", "", &mut || None)?);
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
                        let wanted = self.breakpoints.clone();
                        sync_breakpoints(&mut conn, &mut ids, &wanted)?;
                    }
                    Ok(DebugCommand::SelectFrame(depth)) => {
                        let xml = conn.call("context_get", &format!("-d {depth}"), &mut || None)?;
                        self.emit(DebugEvent::Variables {
                            frame: depth,
                            variables: protocol::variables(&xml),
                        });
                    }
                    Ok(DebugCommand::Shutdown) | Err(_) => {
                        let _ = conn.call("detach", "", &mut || None);
                        return Ok(End::Shutdown);
                    }
                }
            };
        }
    }
}

/// Adds and removes breakpoints so Xdebug's set matches `wanted`.
fn sync_breakpoints(
    conn: &mut Conn,
    ids: &mut BTreeMap<(PathBuf, usize), String>,
    wanted: &Breakpoints,
) -> io::Result<()> {
    let want: BTreeSet<(PathBuf, usize)> = wanted
        .iter()
        .flat_map(|(p, lines)| lines.iter().map(move |l| (p.clone(), *l)))
        .collect();
    let stale: Vec<(PathBuf, usize)> = ids.keys().filter(|k| !want.contains(*k)).cloned().collect();
    for key in stale {
        if let Some(id) = ids.remove(&key) {
            conn.call("breakpoint_remove", &format!("-d {id}"), &mut || None)?;
        }
    }
    for key in want {
        if ids.contains_key(&key) {
            continue;
        }
        let args = format!("-t line -f {} -n {}", path_to_uri(&key.0), key.1);
        let resp = conn.call("breakpoint_set", &args, &mut || None)?;
        if let Some(id) = protocol::attr(&resp, "response", "id") {
            ids.insert(key, id);
        }
    }
    Ok(())
}
