//! DBGp framing and XML parsing.
//!
//! Engine -> IDE: `<length>\0<xml>\0`. IDE -> engine: `command -i <id> args\0`.

use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;

use crate::{Frame, Variable};

pub(crate) enum Interrupt {
    /// Close the connection and let the script run on.
    Detach,
    Shutdown,
}

pub(crate) struct Conn {
    stream: TcpStream,
    pending: Vec<u8>,
    next_id: u32,
}

impl Conn {
    pub(crate) fn new(stream: TcpStream) -> io::Result<Self> {
        // Short timeouts let a long wait check for stop requests.
        stream.set_read_timeout(Some(Duration::from_millis(200)))?;
        Ok(Self {
            stream,
            pending: Vec::new(),
            next_id: 1,
        })
    }

    /// Reads one packet's XML. `check` runs whenever no data arrived for a
    /// moment; returning an [`Interrupt`] aborts with `ErrorKind::Interrupted`.
    pub(crate) fn read_packet(
        &mut self,
        check: &mut dyn FnMut() -> Option<Interrupt>,
    ) -> io::Result<String> {
        loop {
            if let Some(xml) = self.take_packet()? {
                return Ok(xml);
            }
            let mut buf = [0u8; 8192];
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    return Err(io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "Xdebug disconnected",
                    ));
                }
                Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    match check() {
                        Some(Interrupt::Detach) => {
                            return Err(io::Error::new(ErrorKind::Interrupted, "detach"));
                        }
                        Some(Interrupt::Shutdown) => {
                            return Err(io::Error::new(ErrorKind::Interrupted, "shutdown"));
                        }
                        None => {}
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn take_packet(&mut self) -> io::Result<Option<String>> {
        let Some(nul) = self.pending.iter().position(|&b| b == 0) else {
            return Ok(None);
        };
        let len: usize = std::str::from_utf8(&self.pending[..nul])
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "bad DBGp length"))?;
        let start = nul + 1;
        if self.pending.len() < start + len + 1 {
            return Ok(None);
        }
        let xml = String::from_utf8_lossy(&self.pending[start..start + len]).into_owned();
        self.pending.drain(..start + len + 1);
        Ok(Some(xml))
    }

    /// Sends a command and waits for its response, skipping stream/notify
    /// packets.
    pub(crate) fn call(
        &mut self,
        cmd: &str,
        args: &str,
        check: &mut dyn FnMut() -> Option<Interrupt>,
    ) -> io::Result<String> {
        let id = self.next_id;
        self.next_id += 1;
        let line = if args.is_empty() {
            format!("{cmd} -i {id}\0")
        } else {
            format!("{cmd} -i {id} {args}\0")
        };
        self.stream.write_all(line.as_bytes())?;
        loop {
            let xml = self.read_packet(check)?;
            if attr(&xml, "response", "transaction_id").as_deref() == Some(&id.to_string()) {
                if let Some(msg) = error_message(&xml) {
                    return Err(io::Error::other(format!("{cmd}: {msg}")));
                }
                return Ok(xml);
            }
        }
    }
}

/// An attribute of the first element named `tag` (namespace ignored).
pub(crate) fn attr(xml: &str, tag: &str, name: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    doc.descendants()
        .find(|n| n.tag_name().name() == tag)
        .and_then(|n| {
            n.attributes()
                .find(|a| a.name() == name)
                .map(|a| a.value().to_owned())
        })
}

fn error_message(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let err = doc.descendants().find(|n| n.tag_name().name() == "error")?;
    let msg = err
        .descendants()
        .find(|n| n.tag_name().name() == "message")
        .and_then(|m| m.text())
        .unwrap_or("error");
    Some(format!(
        "{msg} (code {})",
        err.attribute("code").unwrap_or("?")
    ))
}

pub(crate) fn frames(xml: &str, to_local: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<Frame> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    doc.descendants()
        .filter(|n| n.tag_name().name() == "stack")
        .map(|n| Frame {
            function: n.attribute("where").unwrap_or("?").to_owned(),
            file: n.attribute("filename").and_then(to_local),
            line: n
                .attribute("lineno")
                .and_then(|l| l.parse().ok())
                .unwrap_or(0),
        })
        .collect()
}

pub(crate) fn variables(xml: &str) -> Vec<Variable> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    let Some(resp) = doc
        .descendants()
        .find(|n| n.tag_name().name() == "response")
    else {
        return Vec::new();
    };
    properties(resp)
}

fn properties(node: roxmltree::Node<'_, '_>) -> Vec<Variable> {
    node.children()
        .filter(|n| n.tag_name().name() == "property")
        .map(|p| {
            let kind = p.attribute("type").unwrap_or("").to_owned();
            let raw = p
                .children()
                .find(|c| c.tag_name().name() == "value")
                .unwrap_or(p)
                .children()
                .filter_map(|c| c.text())
                .collect::<String>();
            let encoded = p.attribute("encoding") == Some("base64");
            let text = if encoded {
                base64::engine::general_purpose::STANDARD
                    .decode(raw.trim())
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or(raw)
            } else {
                raw
            };
            let count = p.attribute("numchildren").unwrap_or("0");
            let value = match kind.as_str() {
                "string" => format!("\"{text}\""),
                "array" => format!("array({count})"),
                "object" => format!(
                    "{} {{{count}}}",
                    p.attribute("classname").unwrap_or("object")
                ),
                "null" => "null".to_owned(),
                "uninitialized" => "(uninitialized)".to_owned(),
                _ => text,
            };
            let children = properties(p);
            Variable {
                name: p.attribute("name").unwrap_or("?").to_owned(),
                fullname: p.attribute("fullname").unwrap_or_default().to_owned(),
                has_children: !children.is_empty()
                    || p.attribute("children") == Some("1")
                    || count.parse::<usize>().is_ok_and(|n| n > 0),
                kind,
                value,
                children,
            }
        })
        .collect()
}

/// Base64 for `eval` and conditions.
pub(crate) fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s)
}

/// Quotes a DBGp argument value (e.g. a property's full name).
pub(crate) fn quote_arg(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The percent-decoded path part of a `file://` URI, `/`-separated.
pub(crate) fn uri_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let raw = rest.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 2 < raw.len()
            && let Some(b) = std::str::from_utf8(&raw[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            bytes.push(b);
            i += 3;
            continue;
        }
        bytes.push(raw[i]);
        i += 1;
    }
    String::from_utf8(bytes).ok()
}

/// `file:///C:/a%20b/x.php` -> `C:\a b\x.php` (and `/home/x.php` on Unix).
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 2 < raw.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&raw[i + 1..i + 3]).ok()?, 16)
        {
            bytes.push(b);
            i += 3;
            continue;
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let s = String::from_utf8(bytes).ok()?;
    // Windows: "/C:/x" -> "C:/x".
    let s = match s.as_bytes() {
        [b'/', d, b':', ..] if d.is_ascii_alphabetic() => s[1..].to_owned(),
        _ => s,
    };
    Some(PathBuf::from(if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    }))
}

/// Inverse of [`uri_to_path`], percent-encoding what DBGp arguments need.
pub fn path_to_uri(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s);
    let mut out = String::from(if s.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"/:._-~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_round_trip() {
        let p = if cfg!(windows) {
            PathBuf::from(r"C:\My Projects\a.php")
        } else {
            PathBuf::from("/my projects/a.php")
        };
        let u = path_to_uri(&p);
        assert!(u.contains("%20"));
        assert_eq!(uri_to_path(&u), Some(p));
    }

    #[test]
    fn parses_variables() {
        let xml = r#"<?xml version="1.0"?><response xmlns="urn:debugger_protocol_v1" command="context_get" transaction_id="5">
            <property name="$name" fullname="$name" type="string" encoding="base64"><![CDATA[QWRh]]></property>
            <property name="$n" type="int"><![CDATA[42]]></property>
            <property name="$list" type="array" children="1" numchildren="1">
                <property name="0" type="bool"><![CDATA[1]]></property>
            </property></response>"#;
        let vars = variables(xml);
        assert_eq!(vars.len(), 3);
        assert_eq!(vars[0].value, "\"Ada\"");
        assert_eq!(vars[1].value, "42");
        assert_eq!(vars[2].value, "array(1)");
        assert_eq!(vars[2].children[0].name, "0");
    }
}
