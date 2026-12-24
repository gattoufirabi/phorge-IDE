//! The Claude API, through Anthropic's Rust SDK.

use anthropic::types::beta::messages::{
    BetaBase64ImageSourceMediaType, BetaCacheControl, BetaContentBlock, BetaContentBlockParam,
    BetaEffortLevel, BetaFallbacksParam, BetaImageBlockParamSource, BetaMessage, BetaMessageParam,
    BetaOutputConfig, BetaStopReason, BetaTool, BetaToolInputSchema, BetaToolResultBlockParam,
    BetaToolUseBlock, MessageCreateParams,
};
use anthropic::{Client, ClientBuilder};
use serde_json::{Value, json};

use crate::{Frozen, Run, Step, ToolCall, ToolReply, UserMessage};

pub(crate) type Message = BetaMessageParam;

const MAX_TOKENS: i64 = 64_000;

pub(crate) struct Chat<'a> {
    run: &'a Run,
    client: Client,
    setup: &'a Frozen,
    messages: Vec<Message>,
    /// The calls of the last reply: their results are built from them.
    calls: Vec<BetaToolUseBlock>,
}

/// Models whose refused requests the API can hand to another Claude model.
fn takes_fallbacks(model: &str) -> bool {
    ["claude-fable-5", "claude-opus-5", "claude-sonnet-5-"]
        .iter()
        .any(|p| model.starts_with(p))
}

/// The credentials: the key given, else what the SDK finds (environment
/// variables, or the profile of `ant auth login`).
fn client(run: &Run) -> Result<Client, String> {
    let e = &run.endpoint;
    let mut b = match e.api_key.as_deref() {
        Some(key) if !key.is_empty() => Client::builder().api_key(key),
        _ => ClientBuilder::from_env(),
    };
    if !e.base_url.is_empty() {
        b = b.base_url(&e.base_url);
    }
    b.build().map_err(|e| {
        format!("No Claude API key: add one in the AI settings, or run `ant auth login`. ({e})")
    })
}

impl<'a> Chat<'a> {
    pub fn new(run: &'a Run, setup: &'a Frozen, messages: Vec<Message>) -> Result<Self, String> {
        Ok(Self {
            client: client(run)?,
            run,
            setup,
            messages,
            calls: Vec::new(),
        })
    }

    pub fn messages(&self) -> &Vec<Message> {
        &self.messages
    }

    pub fn user(&mut self, message: UserMessage) {
        if message.images.is_empty() {
            self.messages.push(BetaMessageParam::user(message.text));
            return;
        }
        // Claude reads pictures best before the text about them.
        let mut blocks: Vec<BetaContentBlockParam> = message
            .images
            .iter()
            .map(|i| {
                let source = BetaImageBlockParamSource::base64(
                    i.base64(),
                    BetaBase64ImageSourceMediaType::from_raw(&i.media_type),
                );
                BetaContentBlockParam::image(source)
            })
            .collect();
        // Empty text is refused by the API.
        if !message.text.is_empty() {
            blocks.push(BetaContentBlockParam::text(message.text));
        }
        self.messages.push(BetaMessageParam::user(blocks));
    }

    fn params(&self) -> MessageCreateParams {
        let e = &self.run.endpoint;
        let mut p = MessageCreateParams::new(e.model.as_str(), self.messages.clone(), MAX_TOKENS)
            .system(self.setup.system.as_str())
            .cache_control(BetaCacheControl::ephemeral());
        for t in &self.setup.tools {
            p = p.add_tool(
                BetaTool::new(&t.name, BetaToolInputSchema::from_raw(t.schema.clone()))
                    .description(t.description.as_str())
                    .eager_input_streaming(true),
            );
        }
        if !e.effort.is_empty() {
            p = p.output_config(
                BetaOutputConfig::new().effort(BetaEffortLevel::from_raw(&e.effort)),
            );
        }
        if takes_fallbacks(&e.model) {
            p = p
                .add_beta("server-side-fallback-2026-07-01")
                .fallbacks(BetaFallbacksParam::Default);
        }
        p
    }

    pub async fn step(&mut self) -> Result<Step, String> {
        let mut stream = self
            .client
            .beta()
            .messages()
            .create_stream(self.params())
            .accumulate()
            .await
            .map_err(|e| e.to_string())?;
        while let Some(event) = stream.try_next().await.map_err(|e| e.to_string())? {
            if let Some(text) = event.text_delta() {
                self.run.text(text);
            }
        }
        let reply = stream.final_message().await.map_err(|e| e.to_string())?;
        self.finish(reply)
    }

    /// Adds the reply to the conversation, unless it cannot be sent back.
    fn finish(&mut self, reply: BetaMessage) -> Result<Step, String> {
        let stop = reply.stop_reason.clone();
        let calls: Vec<BetaToolUseBlock> = reply.tool_uses().cloned().collect();
        match stop {
            Some(BetaStopReason::ToolUse) => {
                self.keep(reply);
                let out = calls.iter().map(parse_call).collect();
                self.calls = calls;
                Ok(Step::Calls(out))
            }
            Some(BetaStopReason::PauseTurn) => {
                self.keep(reply);
                Ok(Step::Continue)
            }
            Some(BetaStopReason::Refusal) => {
                let why = reply
                    .stop_details
                    .as_ref()
                    .and_then(|d| serde_json::to_value(d).ok())
                    .and_then(|v| v["explanation"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                Err(format!("Claude declined this request. {why}")
                    .trim_end()
                    .into())
            }
            Some(BetaStopReason::MaxTokens) if !calls.is_empty() => {
                Err("The answer was cut off in the middle of a tool call; nothing was run.".into())
            }
            Some(BetaStopReason::ModelContextWindowExceeded) => {
                Err("The conversation is too long for this model: start a new chat.".into())
            }
            Some(BetaStopReason::SchemaEnforcementFailed) => {
                Err("The answer did not match its schema; try again.".into())
            }
            other => {
                if other == Some(BetaStopReason::MaxTokens) {
                    self.run.text("\n\n*(cut off: the answer was too long)*");
                }
                self.keep(reply);
                Ok(Step::Done)
            }
        }
    }

    fn keep(&mut self, mut reply: BetaMessage) {
        reply.content = sendable(std::mem::take(&mut reply.content));
        if !reply.content.is_empty() {
            self.messages.push(reply.into());
        }
    }

    pub fn results(&mut self, results: Vec<(ToolCall, ToolReply)>) {
        let blocks: Vec<BetaToolResultBlockParam> = std::mem::take(&mut self.calls)
            .iter()
            .zip(results)
            .map(|(call, (_, r))| {
                // Empty text is refused by the API.
                let text = if r.text.is_empty() {
                    "(no output)".to_owned()
                } else {
                    r.text
                };
                if r.is_error {
                    call.error_result(text)
                } else {
                    call.result(text)
                }
            })
            .collect();
        self.messages.push(BetaMessageParam::user(blocks));
    }
}

fn parse_call(b: &BetaToolUseBlock) -> (ToolCall, Option<ToolReply>) {
    let parsed = b.parse_input::<serde_json::Map<String, Value>>();
    let broken = parsed
        .as_ref()
        .err()
        .map(|e| ToolReply::error(json!({ "INVALID_JSON": e.to_string() }).to_string()));
    (
        ToolCall {
            id: b.id.clone(),
            name: b.name.clone(),
            input: Value::Object(parsed.unwrap_or_default()),
        },
        broken,
    )
}

/// What of a reply may be sent back: no empty text, and, when another model
/// took over from one that refused, neither the reasoning nor the tool calls
/// of the first (the `fallback` block itself has to stay).
fn sendable(content: Vec<BetaContentBlock>) -> Vec<BetaContentBlock> {
    let last = content.iter().rposition(|b| b.kind() == "fallback");
    content
        .into_iter()
        .enumerate()
        .filter(|(i, b)| match b {
            BetaContentBlock::Text(t) => !t.text.is_empty(),
            b => last.is_none_or(|l| *i >= l) || b.kind() == "fallback",
        })
        .map(|(_, b)| b)
        .collect()
}
