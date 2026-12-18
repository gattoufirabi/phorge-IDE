//! `.http` request files (JetBrains HTTP client / VS Code REST Client
//! format): requests separated by `###`, `@name = value` variables used as
//! `{{name}}`, headers, then a body after a blank line. Requests are sent
//! with curl.

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// The text after `###`, or `METHOD url`.
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Byte range of the request block in the file.
    pub range: std::ops::Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub status_line: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub millis: u128,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

const METHODS: [&str; 9] = [
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT",
];

/// Variables (`@name = value`, file-wide) and requests of a file.
pub fn parse(text: &str) -> (HashMap<String, String>, Vec<HttpRequest>) {
    let mut vars = HashMap::new();
    let mut requests = Vec::new();
    // Blocks between `###` separator lines.
    let mut blocks: Vec<(usize, usize, String)> = Vec::new();
    let mut start = 0;
    let mut name = String::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("###") {
            blocks.push((start, at, std::mem::take(&mut name)));
            start = at + line.len();
            name = rest.trim().to_owned();
        }
        at += line.len();
    }
    blocks.push((start, text.len(), name));
    for (from, to, name) in blocks {
        let block = &text[from..to];
        let mut req: Option<HttpRequest> = None;
        let mut in_body = false;
        let mut body: Vec<&str> = Vec::new();
        for line in block.lines() {
            let t = line.trim();
            if req.is_none() {
                if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
                    continue;
                }
                if let Some(def) = t.strip_prefix('@') {
                    if let Some((k, v)) = def.split_once('=') {
                        vars.insert(k.trim().to_owned(), v.trim().to_owned());
                    }
                    continue;
                }
                // `GET url [HTTP/1.1]`, or just a URL (GET).
                let mut parts = t.split_whitespace();
                let first = parts.next().unwrap_or("");
                let (method, url) = if METHODS.contains(&first.to_ascii_uppercase().as_str()) {
                    (
                        first.to_ascii_uppercase(),
                        parts.next().unwrap_or("").to_owned(),
                    )
                } else {
                    ("GET".to_owned(), first.to_owned())
                };
                req = Some(HttpRequest {
                    name: if name.is_empty() {
                        format!("{method} {url}")
                    } else {
                        name.clone()
                    },
                    method,
                    url,
                    headers: Vec::new(),
                    body: String::new(),
                    range: from..to,
                });
                continue;
            }
            if in_body {
                body.push(line);
                continue;
            }
            if t.is_empty() {
                in_body = true;
                continue;
            }
            if t.starts_with('#') || t.starts_with("//") {
                continue;
            }
            if let (Some(r), Some((k, v))) = (req.as_mut(), t.split_once(':')) {
                r.headers.push((k.trim().to_owned(), v.trim().to_owned()));
            }
        }
        if let Some(mut r) = req {
            while body.last().is_some_and(|l| l.trim().is_empty()) {
                body.pop();
            }
            r.body = body.join("\n");
            requests.push(r);
        }
    }
    (vars, requests)
}

/// The request whose block holds `byte` (the caret), else the first one.
pub fn request_at(text: &str, byte: usize) -> Option<(HashMap<String, String>, HttpRequest)> {
    let (vars, reqs) = parse(text);
    let req = reqs
        .iter()
        .find(|r| r.range.contains(&byte) || r.range.end == byte)
        .or_else(|| reqs.first())?
        .clone();
    Some((vars, req))
}

/// Replaces `{{name}}` with variables (which may use other variables).
pub fn substitute(s: &str, vars: &HashMap<String, String>) -> Result<String, String> {
    let mut out = s.to_owned();
    for _ in 0..8 {
        let Some(start) = out.find("{{") else {
            return Ok(out);
        };
        let Some(len) = out[start..].find("}}") else {
            return Ok(out);
        };
        let name = out[start + 2..start + len].trim().to_owned();
        let value = vars.get(&name).ok_or_else(|| {
            format!("{{{{{name}}}}} is not defined: add `@{name} = …` to the file")
        })?;
        out.replace_range(start..start + len + 2, value);
    }
    Ok(out)
}

/// Splits curl `-i` output: interim answers (100 Continue, proxy
/// CONNECT) are skipped.
pub fn parse_response(raw: &[u8], millis: u128) -> Result<HttpResponse, String> {
    let text = String::from_utf8_lossy(raw);
    let mut rest: &str = &text;
    loop {
        let (head, body) = rest
            .split_once("\r\n\r\n")
            .or_else(|| rest.split_once("\n\n"))
            .unwrap_or((rest, ""));
        let mut lines = head.lines();
        let status_line = lines.next().unwrap_or("").trim().to_owned();
        if !status_line.starts_with("HTTP/") {
            return Err(format!(
                "unexpected answer: {}",
                status_line.chars().take(80).collect::<String>()
            ));
        }
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let interim =
            (100..200).contains(&status) || status_line.contains("Connection established");
        if interim && body.starts_with("HTTP/") {
            rest = body;
            continue;
        }
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            .collect();
        return Ok(HttpResponse {
            status,
            status_line,
            headers,
            body: body.to_owned(),
            millis,
        });
    }
}

/// Sends a request with curl. Blocking: run it on a thread.
pub fn send(req: &HttpRequest, vars: &HashMap<String, String>) -> Result<HttpResponse, String> {
    let url = substitute(&req.url, vars)?;
    if url.is_empty() {
        return Err("the request has no URL".into());
    }
    let mut cmd = Command::new("curl");
    // -g: braces and brackets in URLs are literal.
    cmd.args([
        "-sS",
        "-i",
        "-g",
        "--max-time",
        "60",
        "-X",
        &req.method,
        &url,
    ]);
    for (k, v) in &req.headers {
        cmd.arg("-H").arg(format!("{k}: {}", substitute(v, vars)?));
    }
    let body = substitute(&req.body, vars)?;
    if !body.is_empty() {
        cmd.args(["--data-binary", "@-"]);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::tasks::no_window(&mut cmd);
    let started = Instant::now();
    let mut child = cmd.spawn().map_err(|e| format!("cannot run curl: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(body.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let millis = started.elapsed().as_millis();
    if !out.status.success() && out.stdout.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.trim().trim_start_matches("curl: ").to_owned());
    }
    parse_response(&out.stdout, millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "@baseUrl = http://localhost:8080\n@id = 7\n@api = {{baseUrl}}/api\n\n### List users\nGET {{api}}/users\nAccept: application/json\n\n### Create\nPOST {{baseUrl}}/users HTTP/1.1\nContent-Type: application/json\n# a comment\n\n{\n  \"name\": \"Ada\"\n}\n\n###\nhttps://example.com/{{id}}\n";

    #[test]
    fn parses_requests_and_variables() {
        let (vars, reqs) = parse(FILE);
        assert_eq!(vars["id"], "7");
        assert_eq!(reqs.len(), 3);
        assert_eq!(reqs[0].name, "List users");
        assert_eq!(
            (reqs[0].method.as_str(), reqs[0].url.as_str()),
            ("GET", "{{api}}/users")
        );
        assert_eq!(
            reqs[0].headers,
            [("Accept".to_owned(), "application/json".to_owned())]
        );
        assert_eq!(reqs[1].method, "POST");
        assert_eq!(reqs[1].headers.len(), 1, "comments are not headers");
        assert_eq!(reqs[1].body, "{\n  \"name\": \"Ada\"\n}");
        assert_eq!(reqs[2].name, "GET https://example.com/{{id}}");
        assert_eq!(
            substitute(&reqs[0].url, &vars).unwrap(),
            "http://localhost:8080/api/users"
        );
        assert_eq!(
            substitute(&reqs[2].url, &vars).unwrap(),
            "https://example.com/7"
        );
        assert!(substitute("{{nope}}", &vars).unwrap_err().contains("@nope"));
    }

    #[test]
    fn picks_the_request_under_the_caret() {
        let at = FILE.find("\"Ada\"").unwrap();
        assert_eq!(request_at(FILE, at).unwrap().1.name, "Create");
        assert_eq!(
            request_at(FILE, 0).unwrap().1.name,
            "List users",
            "variables part: first request"
        );
        assert_eq!(request_at(FILE, FILE.len()).unwrap().1.method, "GET");
        assert!(request_at("# nothing here\n", 0).is_none());
    }

    #[test]
    fn parses_curl_output() {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\nContent-Type: application/json\r\nX-Id: 3\r\n\r\n{\"ok\":true}";
        let r = parse_response(raw, 12).unwrap();
        assert_eq!(r.status, 201);
        assert_eq!(r.header("content-type"), Some("application/json"));
        assert_eq!(r.body, "{\"ok\":true}");
        assert!(parse_response(b"garbage", 0).is_err());
    }

    /// A real round trip against a local one-shot server.
    #[test]
    fn sends_with_curl() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = "{\"echo\":true}";
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            req
        });
        let file = format!(
            "@base = http://127.0.0.1:{port}\n\nPOST {{{{base}}}}/x\nX-Test: yes\n\nhello\n"
        );
        let (vars, req) = request_at(&file, 0).unwrap();
        let r = send(&req, &vars).unwrap();
        let seen = server.join().unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, "{\"echo\":true}");
        assert!(seen.starts_with("POST /x"), "{seen}");
        assert!(seen.contains("X-Test: yes"));
    }
}
