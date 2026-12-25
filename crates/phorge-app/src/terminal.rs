//! Integrated terminal: a real pseudo-terminal (ConPTY on Windows) running
//! the user's shell, with a VT100 emulator drawing the screen.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, Event, EventFilter, FontId, Id, Key, Modifiers, Rect, Sense, Ui, pos2, vec2};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

const SCROLLBACK: usize = 5_000;

pub struct Terminal {
    parser: Arc<Mutex<vt100::Parser>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    size: (u16, u16),
    exited: Arc<AtomicBool>,
    scroll: usize,
    /// Wheel movement not yet turned into a whole line or notch.
    wheel: f32,
    pub request_focus: bool,
    /// The widget's id; a second terminal on screen needs its own.
    pub id: Id,
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap_or(NonZeroU16::MIN)
}

/// The configured shell, else the platform default.
pub fn default_shell(configured: &str) -> String {
    if !configured.trim().is_empty() {
        return configured.to_owned();
    }
    if cfg!(windows) {
        "powershell.exe".into()
    } else {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
    }
}

impl Terminal {
    pub fn spawn(shell: &str, cwd: &Path, ctx: egui::Context) -> anyhow::Result<Self> {
        let mut parts = shell.split_whitespace();
        let mut cmd = CommandBuilder::new(parts.next().unwrap_or("sh"));
        cmd.args(parts);
        Self::start(cmd, cwd, ctx)
    }

    /// Runs one command line (no interactive shell around it): the terminal
    /// ends with it.
    pub fn spawn_line(
        line: &str,
        cwd: &Path,
        env: &[(String, OsString)],
        ctx: egui::Context,
    ) -> anyhow::Result<Self> {
        let mut cmd;
        if cfg!(windows) {
            // cmd reads the line from a variable: passed as an argument, its
            // quotes would be escaped in a way cmd does not understand.
            cmd = CommandBuilder::new("cmd.exe");
            cmd.args(["/D", "/S", "/C", "%PHORGE_LINE%"]);
            cmd.env("PHORGE_LINE", line);
        } else {
            cmd = CommandBuilder::new("sh");
            cmd.args(["-c", line]);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        Self::start(cmd, cwd, ctx)
    }

    fn start(mut cmd: CommandBuilder, cwd: &Path, ctx: egui::Context) -> anyhow::Result<Self> {
        let (rows, cols) = (24, 100);
        let pair = native_pty_system().openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            nz(rows),
            nz(cols),
            SCROLLBACK,
        )));
        let exited = Arc::new(AtomicBool::new(false));
        let (p, done, w) = (parser.clone(), exited.clone(), writer.clone());
        thread::Builder::new()
            .name("terminal".into())
            .spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut parser = p.lock().unwrap_or_else(PoisonError::into_inner);
                            parser.process(&buf[..n]);
                            // Answer cursor-position queries (ConPTY waits for one).
                            if buf[..n].windows(4).any(|q| q == b"\x1b[6n") {
                                let (r, c) = parser.screen().cursor_position();
                                let reply = format!("\x1b[{};{}R", r + 1, c + 1);
                                let mut w = w.lock().unwrap_or_else(PoisonError::into_inner);
                                let _ = w.write_all(reply.as_bytes());
                                let _ = w.flush();
                            }
                            drop(parser);
                            ctx.request_repaint();
                        }
                    }
                }
                done.store(true, Ordering::Relaxed);
                ctx.request_repaint();
            })?;
        Ok(Self {
            parser,
            writer,
            master: pair.master,
            child,
            size: (rows, cols),
            exited,
            scroll: 0,
            wheel: 0.0,
            request_focus: true,
            id: Self::id(),
        })
    }

    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    /// The exit code once the process has ended. On Windows the output
    /// stream stays open after that, so this is the reliable sign.
    pub fn exit_code(&mut self) -> Option<u32> {
        let code = self.child.try_wait().ok().flatten()?.exit_code();
        self.exited.store(true, Ordering::Relaxed);
        Some(code)
    }

    /// Ctrl+C.
    pub fn interrupt(&mut self) {
        self.send(b"\x03");
    }

    /// Ends the process and everything it started.
    pub fn kill_tree(&mut self) {
        if let Some(pid) = self.child.process_id() {
            let mut cmd;
            if cfg!(windows) {
                cmd = std::process::Command::new("taskkill");
                cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
            } else {
                // The terminal's process leads its own group.
                cmd = std::process::Command::new("kill");
                cmd.args(["-KILL", "--", &format!("-{pid}")]);
            }
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            crate::tasks::no_window(&mut cmd);
            let _ = cmd.status();
        }
        let _ = self.child.kill();
    }

    fn send(&mut self, bytes: &[u8]) {
        self.scroll = 0;
        let mut w = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = w.write_all(bytes);
        let _ = w.flush();
    }

    /// The mouse wheel, `dy` points over `cell` (row, column). Programs that
    /// follow the mouse get it (Claude Code scrolls its own conversation),
    /// other full-screen ones get arrow keys, and shells their history.
    fn wheel(&mut self, dy: f32, row_h: f32, cell: (u16, u16)) {
        use vt100::{MouseProtocolEncoding as Encoding, MouseProtocolMode as Mode};
        let (mouse, encoding, full_screen, app_cursor) = {
            let p = self.lock();
            let s = p.screen();
            (
                s.mouse_protocol_mode() != Mode::None,
                s.mouse_protocol_encoding(),
                s.alternate_screen(),
                s.application_cursor(),
            )
        };
        // A wheel notch comes as many small moves: keep what is left over.
        self.wheel += dy;
        let step = if mouse { 2.0 * row_h } else { row_h };
        let n = (self.wheel / step).trunc();
        if n == 0.0 {
            return;
        }
        self.wheel -= n * step;
        let (up, count) = (n > 0.0, n.abs() as usize);
        if mouse {
            let button = if up { 64u8 } else { 65 };
            let (row, col) = (cell.0 + 1, cell.1 + 1);
            let one = if encoding == Encoding::Sgr {
                format!("\x1b[<{button};{col};{row}M").into_bytes()
            } else {
                let at = |v: u16| 32 + v.min(95) as u8;
                vec![0x1b, b'[', b'M', 32 + button, at(col), at(row)]
            };
            self.send(&one.repeat(count));
        } else if full_screen {
            let one: &[u8] = match (up, app_cursor) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            self.send(&one.repeat(count));
        } else {
            let lines = if up {
                count as isize
            } else {
                -(count as isize)
            };
            self.scroll = self.scroll.saturating_add_signed(lines).min(SCROLLBACK);
        }
    }

    /// Types a command line and presses Enter.
    pub fn run_line(&mut self, line: &str) {
        self.send(format!("{line}\r").as_bytes());
    }

    /// (full screen, follows the mouse, lines of history), for tests.
    #[cfg(test)]
    pub fn modes(&self) -> (bool, bool, usize) {
        let mut p = self.lock();
        p.screen_mut().set_scrollback(SCROLLBACK);
        let history = p.screen().scrollback();
        p.screen_mut().set_scrollback(self.scroll);
        let s = p.screen();
        let mouse = s.mouse_protocol_mode() != vt100::MouseProtocolMode::None;
        (s.alternate_screen(), mouse, history)
    }

    /// The text on screen.
    #[cfg(test)]
    pub fn text(&self) -> String {
        let p = self.parser.lock().unwrap_or_else(PoisonError::into_inner);
        p.screen().contents()
    }

    pub fn id() -> Id {
        Id::new("terminal")
    }

    pub fn show(&mut self, ui: &mut Ui, font_size: f32, fg: Color32, bg: Color32) {
        let font = FontId::monospace(font_size);
        let char_w = ui.fonts(|f| f.glyph_width(&font, '0'));
        let row_h = ui.fonts(|f| f.row_height(&font));
        let avail = ui.available_size();
        let cols = ((avail.x - 8.0) / char_w).floor().max(10.0) as u16;
        let rows = (avail.y / row_h).floor().max(3.0) as u16;
        if (rows, cols) != self.size {
            self.size = (rows, cols);
            let _ = self.master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
            self.lock().screen_mut().set_size(nz(rows), nz(cols));
        }

        let (rect, resp) = ui.allocate_exact_size(avail, Sense::click());
        let id = self.id;
        let resp = ui.interact(rect, id, Sense::click()).union(resp);
        if resp.clicked() || std::mem::take(&mut self.request_focus) {
            resp.request_focus();
        }
        let focused = resp.has_focus();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
            self.handle_input(ui);
        }
        if resp.hovered() {
            let (dy, at) = ui.input(|i| (i.smooth_scroll_delta.y, i.pointer.hover_pos()));
            if dy != 0.0 {
                let at = at.unwrap_or(rect.min) - rect.min;
                let cell = (
                    ((at.y / row_h) as u16).min(rows - 1),
                    (((at.x - 4.0).max(0.0) / char_w) as u16).min(cols - 1),
                );
                self.wheel(dy, row_h, cell);
            }
        }

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, bg);
        let mut parser = self.parser.lock().unwrap_or_else(PoisonError::into_inner);
        parser.screen_mut().set_scrollback(self.scroll);
        self.scroll = parser.screen().scrollback();
        let screen = parser.screen();
        let origin = rect.min + vec2(4.0, 0.0);
        for row in 0..rows {
            let mut job = LayoutJob::default();
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut c_fg = color(cell.fgcolor(), fg);
                let mut c_bg = color(cell.bgcolor(), Color32::TRANSPARENT);
                if cell.inverse() {
                    std::mem::swap(&mut c_fg, &mut c_bg);
                    if c_fg == Color32::TRANSPARENT {
                        c_fg = bg;
                    }
                    if c_bg == Color32::TRANSPARENT {
                        c_bg = fg;
                    }
                }
                let text = if cell.has_contents() {
                    cell.contents()
                } else {
                    " "
                };
                job.append(
                    text,
                    0.0,
                    TextFormat {
                        font_id: font.clone(),
                        color: c_fg,
                        background: c_bg,
                        ..Default::default()
                    },
                );
            }
            let galley = ui.fonts(|f| f.layout_job(job));
            painter.galley(
                pos2(origin.x, origin.y + f32::from(row) * row_h),
                galley,
                fg,
            );
        }
        if !screen.hide_cursor() && self.scroll == 0 {
            let (r, c) = screen.cursor_position();
            let at = pos2(
                origin.x + f32::from(c) * char_w,
                origin.y + f32::from(r) * row_h,
            );
            let cursor = Rect::from_min_size(at, vec2(char_w, row_h));
            if focused {
                painter.rect_filled(cursor, 0.0, fg.gamma_multiply(0.6));
            } else {
                painter.rect_stroke(
                    cursor,
                    0.0,
                    (1.0_f32, fg.gamma_multiply(0.6)),
                    egui::StrokeKind::Inside,
                );
            }
        }
        if self.has_exited() {
            painter.text(
                rect.right_top() + vec2(-8.0, 4.0),
                egui::Align2::RIGHT_TOP,
                "[process exited]",
                font,
                fg,
            );
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, vt100::Parser> {
        self.parser.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn handle_input(&mut self, ui: &Ui) {
        let app_cursor = self.lock().screen().application_cursor();
        let bracketed = self.lock().screen().bracketed_paste();
        let events = ui.input(|i| i.events.clone());
        for ev in events {
            match ev {
                Event::Text(t) => self.send(t.as_bytes()),
                Event::Paste(t) => {
                    let t = t.replace("\r\n", "\r").replace('\n', "\r");
                    if bracketed {
                        self.send(format!("\x1b[200~{t}\x1b[201~").as_bytes());
                    } else {
                        self.send(t.as_bytes());
                    }
                }
                // Ctrl+C arrives as Copy: interrupt, like a terminal.
                Event::Copy => self.send(b"\x03"),
                Event::Cut => self.send(b"\x18"),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if let Some(bytes) = key_bytes(key, modifiers, app_cursor) {
                        self.send(&bytes);
                    }
                }
                _ => {}
            }
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let arrow = |c: u8| {
        if m.command || m.alt || m.shift {
            let n = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.command);
            format!("\x1b[1;{n}{}", c as char).into_bytes()
        } else if app_cursor {
            vec![0x1b, b'O', c]
        } else {
            vec![0x1b, b'[', c]
        }
    };
    let bytes = match key {
        Key::Enter => b"\r".to_vec(),
        Key::Backspace => {
            if m.command {
                vec![0x17]
            } else {
                vec![0x7f]
            }
        }
        Key::Tab if m.shift => b"\x1b[Z".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Escape => vec![0x1b],
        Key::ArrowUp => arrow(b'A'),
        Key::ArrowDown => arrow(b'B'),
        Key::ArrowRight => arrow(b'C'),
        Key::ArrowLeft => arrow(b'D'),
        Key::Home => b"\x1b[H".to_vec(),
        Key::End => b"\x1b[F".to_vec(),
        Key::Delete => b"\x1b[3~".to_vec(),
        Key::Insert => b"\x1b[2~".to_vec(),
        Key::PageUp => b"\x1b[5~".to_vec(),
        Key::PageDown => b"\x1b[6~".to_vec(),
        // Ctrl+letter: control codes (C, X and V come as clipboard events).
        k if m.command && !m.alt => {
            let name = k.name();
            let c = name
                .chars()
                .next()
                .filter(|c| name.len() == 1 && c.is_ascii_alphabetic())?;
            if matches!(c, 'C' | 'X' | 'V') {
                return None;
            }
            vec![(c.to_ascii_uppercase() as u8) & 0x1f]
        }
        _ => return None,
    };
    Some(bytes)
}

fn color(c: vt100::Color, default: Color32) -> Color32 {
    const BASE: [(u8, u8, u8); 16] = [
        (0x1e, 0x1e, 0x1e),
        (0xcd, 0x31, 0x31),
        (0x0d, 0xbc, 0x79),
        (0xe5, 0xe5, 0x10),
        (0x24, 0x72, 0xc8),
        (0xbc, 0x3f, 0xbc),
        (0x11, 0xa8, 0xcd),
        (0xe5, 0xe5, 0xe5),
        (0x66, 0x66, 0x66),
        (0xf1, 0x4c, 0x4c),
        (0x23, 0xd1, 0x8b),
        (0xf5, 0xf5, 0x43),
        (0x3b, 0x8e, 0xea),
        (0xd6, 0x70, 0xd6),
        (0x29, 0xb8, 0xdb),
        (0xff, 0xff, 0xff),
    ];
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(i) if i < 16 => {
            let (r, g, b) = BASE[i as usize];
            Color32::from_rgb(r, g, b)
        }
        vt100::Color::Idx(i) if i < 232 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(level(i / 36), level((i / 6) % 6), level(i % 6))
        }
        vt100::Color::Idx(i) => {
            let v = 8 + (i - 232) * 10;
            Color32::from_rgb(v, v, v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_a_shell_command_in_a_pty() {
        let shell = if cfg!(windows) {
            "cmd.exe /C echo phorge-pty-ok"
        } else {
            "sh -c 'echo phorge-pty-ok'"
        };
        let shell = if cfg!(windows) {
            shell.to_owned()
        } else {
            "sh -c echo\\ phorge-pty-ok".to_owned()
        };
        let t = Terminal::spawn(&shell, &std::env::temp_dir(), egui::Context::default())
            .expect("spawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let text = t.lock().screen().contents();
            if text.contains("phorge-pty-ok") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no output; screen: {text:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn wait(t: &Terminal, what: &str) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !t.text().contains(what) {
            let text = t.text();
            assert!(std::time::Instant::now() < end, "no {what:?} in {text:?}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[test]
    fn the_wheel_scrolls_history_in_small_moves() {
        let line = if cfg!(windows) {
            "for /L %i in (1,1,80) do @echo line-%i."
        } else {
            "for i in $(seq 1 80); do echo line-$i.; done"
        };
        let mut t =
            Terminal::spawn_line(line, &std::env::temp_dir(), &[], egui::Context::default())
                .expect("spawn");
        wait(&t, "line-80.");
        // Moves of a fifth of a line, as a smooth wheel gives them.
        for _ in 0..50 {
            t.wheel(3.0, 15.0, (0, 0));
        }
        assert_eq!(t.scroll, 10);
        for _ in 0..25 {
            t.wheel(-3.0, 15.0, (0, 0));
        }
        assert_eq!(t.scroll, 5);
    }

    /// A full-screen program gets the wheel, through the real
    /// pseudo-terminal (needs Node).
    #[test]
    fn the_wheel_reaches_programs_that_follow_the_mouse() {
        if !crate::apps::on_path("node") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("phorge-wheel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("tui.js"),
            "process.stdin.setRawMode(true);\n\
             process.stdout.write('\\x1b[?1049h\\x1b[?1000h\\x1b[?1006hready\\r\\n');\n\
             process.stdin.on('data', d => process.stdout.write('got ' + JSON.stringify(d.toString()) + '\\r\\n'));\n\
             setTimeout(() => process.exit(), 30000);\n",
        )
        .unwrap();
        let mut t = Terminal::spawn_line("node tui.js", &dir, &[], egui::Context::default())
            .expect("spawn");
        wait(&t, "ready");
        std::thread::sleep(std::time::Duration::from_millis(300));
        t.wheel(40.0, 15.0, (4, 9));
        wait(&t, "[<64;10;5M");
        t.wheel(-40.0, 15.0, (4, 9));
        wait(&t, "[<65;10;5M");
        t.kill_tree();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_map_to_terminal_sequences() {
        assert_eq!(
            key_bytes(Key::ArrowUp, Modifiers::NONE, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_bytes(Key::ArrowUp, Modifiers::NONE, true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(key_bytes(Key::D, Modifiers::COMMAND, false), Some(vec![4]));
        assert_eq!(key_bytes(Key::C, Modifiers::COMMAND, false), None);
    }
}
