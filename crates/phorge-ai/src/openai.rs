//! The OpenAI Responses API, also spoken by local servers such as Ollama.
//! OpenAI has no official Rust library, so this is plain HTTP.

use std::time::Duration;

use serde_json::{Value, json};

use crate::{Frozen, Run, Step, ToolCall, ToolReply, UserMessage, clip};

pub const BASE_URL: &str = "https://api.openai.com/v1";

pub(crate) struct Chat<'a> {
    run: &'a Run,
    setup: &'a Frozen,
    items: Vec<Value>,
}

impl<'a> Chat<'a> {
    pub fn new(run: &'a Run, setup: &'a Frozen, items: Vec<Value>) -> Self {
        Self { run, setup, items }
    }

    pub fn items(&self) -> &Vec<Value> {
        &self.items
    }

    pub fn user(&mut self, message: &UserMessage) {
        if message.images.is_empty() {
            self.items
                .push(json!({ "role": "user", "content": message.text }));
            return;
        }
        let mut parts: Vec<Value> = message
            .images
            .iter()
            .map(|i| {
                json!({
                    "type": "input_image",
                    "image_url": format!("data:{};base64,{}", i.media_type, i.base64()),
                    "detail": "auto",
                })
            })
            .collect();
        if !message.text.is_empty() {
            parts.push(json!({ "type": "input_text", "text": message.text }));
        }
        self.items.push(json!({ "role": "user", "content": parts }));
    }

    fn body(&self) -> Value {
        let e = &self.run.endpoint;
        let tools: Vec<Value> = self
            .setup
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.schema,
                    "strict": false,
                })
            })
            .collect();
        let mut body = json!({
            "model": e.model,
            "instructions": self.setup.system,
            "input": self.items,
            "tools": tools,
            "stream": true,
            // Nothing is kept on the server, so the reasoning comes back
            // encrypted and is sent again with the conversation.
            "store": false,
        });
        if e.base_url.is_empty() {
            body["include"] = json!(["reasoning.encrypted_content"]);
        }
        if !e.effort.is_empty() {
            body["reasoning"] = json!({ "effort": e.effort });
        }
        body
    }

    async fn request(&self) -> Result<reqwest::Response, String> {
        let e = &self.run.endpoint;
        let base = if e.base_url.is_empty() {
            BASE_URL
        } else {
            e.base_url.trim_end_matches('/')
        };
        let body = self.body();
        let mut wait = Duration::from_secs(1);
        for attempt in 0.. {
            let mut req = self.run.http.post(format!("{base}/responses")).json(&body);
            if let Some(key) = e.api_key.as_deref().filter(|k| !k.is_empty()) {
                req = req.bearer_auth(key);
            }
            let res = req
                .send()
                .await
                .map_err(|e| format!("Cannot reach {base}: {}", e.without_url()))?;
            let status = res.status();
            if status.is_success() {
                return Ok(res);
            }
            let text = res.text().await.unwrap_or_default();
            let v: Value = serde_json::from_str(&text).unwrap_or_default();
            // No credit left is a 429 too, and waiting does not help there.
            let quota = v["error"]["code"] == "insufficient_quota";
            if attempt < 2 && !quota && (status.as_u16() == 429 || status.is_server_error()) {
                tokio::time::sleep(wait).await;
                wait *= 3;
                continue;
            }
            let msg = v["error"]["message"]
                .as_str()
                .map_or_else(|| clip(&text, 400), str::to_owned);
            return Err(format!("{status}: {msg}"));
        }
        Err("no answer".into())
    }

    pub async fn step(&mut self) -> Result<Step, String> {
        let mut res = self.request().await?;
        let mut sse = Sse::default();
        let mut items: Vec<Value> = Vec::new();
        let mut end: Option<Value> = None;
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|e| format!("The connection was lost: {}", e.without_url()))?
        {
            for data in sse.push(&chunk) {
                let Ok(ev) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                match ev["type"].as_str().unwrap_or_default() {
                    "response.output_text.delta" | "response.refusal.delta" => {
                        self.run.text(ev["delta"].as_str().unwrap_or_default());
                    }
                    "response.output_item.done" => items.push(ev["item"].clone()),
                    "response.completed" | "response.incomplete" | "response.failed" => {
                        end = Some(ev["response"].clone());
                    }
                    "error" => {
                        let msg = ev["message"]
                            .as_str()
                            .or_else(|| ev["error"]["message"].as_str());
                        return Err(msg.unwrap_or("The API reported an error").to_owned());
                    }
                    _ => {}
                }
            }
        }
        let Some(end) = end else {
            return Err("The answer ended early: the connection was lost.".into());
        };
        self.finish(items, &end)
    }

    fn finish(&mut self, items: Vec<Value>, end: &Value) -> Result<Step, String> {
        let calls: Vec<&Value> = items
            .iter()
            .filter(|i| i["type"] == "function_call")
            .collect();
        match end["status"].as_str().unwrap_or("completed") {
            "completed" => {}
            "incomplete" if calls.is_empty() => {
                let why = end["incomplete_details"]["reason"]
                    .as_str()
                    .unwrap_or("unknown reason");
                self.run.text(&format!("\n\n*(cut off: {why})*"));
            }
            "incomplete" => {
                return Err(
                    "The answer was cut off in the middle of a tool call; nothing was run.".into(),
                );
            }
            _ => {
                return Err(end["error"]["message"]
                    .as_str()
                    .unwrap_or("The request failed")
                    .to_owned());
            }
        }
        let calls: Vec<_> = calls.into_iter().map(parse_call).collect();
        self.items.extend(items);
        Ok(if calls.is_empty() {
            Step::Done
        } else {
            Step::Calls(calls)
        })
    }

    pub fn results(&mut self, results: Vec<(ToolCall, ToolReply)>) {
        for (call, r) in results {
            let output = if r.is_error {
                format!("Error: {}", r.text)
            } else {
                r.text
            };
            self.items.push(json!({
                "type": "function_call_output",
                "call_id": call.id,
                "output": output,
            }));
        }
    }
}

fn parse_call(item: &Value) -> (ToolCall, Option<ToolReply>) {
    let args = item["arguments"].as_str().unwrap_or("{}");
    let args = if args.trim().is_empty() { "{}" } else { args };
    let parsed = serde_json::from_str::<serde_json::Map<String, Value>>(args);
    let broken = parsed
        .as_ref()
        .err()
        .map(|e| ToolReply::error(format!("invalid JSON arguments: {e}")));
    (
        ToolCall {
            id: item["call_id"].as_str().unwrap_or_default().to_owned(),
            name: item["name"].as_str().unwrap_or_default().to_owned(),
            input: Value::Object(parsed.unwrap_or_default()),
        },
        broken,
    )
}

/// Splits a server-sent event stream into the `data` of its events.
#[derive(Default)]
pub(crate) struct Sse {
    buf: Vec<u8>,
    data: Vec<String>,
}

impl Sse {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(end) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(std::mem::take(&mut self.data).join("\n"));
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                self.data.push(d.strip_prefix(' ').unwrap_or(d).to_owned());
            }
        }
        out
    }
}
