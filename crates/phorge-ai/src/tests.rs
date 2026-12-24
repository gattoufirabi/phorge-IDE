//! Whole turns against local servers that answer like the real APIs.

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

/// Answers each request with the next body, and records what was asked.
fn api(ai: &Ai, bodies: Vec<String>) -> (String, Receiver<(String, Value)>) {
    let (tx, rx) = channel();
    let listener = ai
        .rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    ai.rt.spawn(async move {
        for body in bodies {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut data = Vec::new();
            let (head, request) = loop {
                let mut buf = [0u8; 8192];
                let n = s.read(&mut buf).await.unwrap();
                data.extend_from_slice(&buf[..n]);
                let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if data.len() >= end + 4 + len {
                    break (head, serde_json::from_slice(&data[end + 4..]).unwrap());
                }
            };
            tx.send((head, request)).unwrap();
            let answer = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            s.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    (url, rx)
}

fn ai() -> (Ai, Receiver<AiEvent>) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let ai = Ai::new(move |e| {
        let _ = tx.lock().unwrap().send(e);
    })
    .unwrap();
    (ai, rx)
}

fn next(rx: &Receiver<AiEvent>) -> AiEvent {
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("an event") {
            AiEvent::McpChanged => {}
            e => return e,
        }
    }
}

fn endpoint(provider: Provider, base_url: &str) -> Endpoint {
    Endpoint {
        provider,
        model: match provider {
            Provider::Claude => "claude-opus-5-6",
            Provider::OpenAi => "gpt-6.3-astra",
        }
        .into(),
        effort: "medium".into(),
        base_url: base_url.into(),
        api_key: Some("test-key".into()),
    }
}

fn setup() -> Setup {
    Setup {
        system: "You are in an IDE.".into(),
        tools: vec![ToolSpec {
            name: "read_file".into(),
            description: "Reads a file".into(),
            schema: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}),
            read_only: true,
        }],
    }
}

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

fn claude_reply(blocks: &[Value], stop: &str) -> String {
    let mut ev = vec![json!({"type":"message_start","message":{
        "id":"msg_1","type":"message","role":"assistant","model":"claude-opus-5-6","content":[],
        "stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":1,"output_tokens":1}}})];
    for (i, b) in blocks.iter().enumerate() {
        let (start, delta) = match b["type"].as_str().unwrap() {
            "text" => (
                json!({"type":"text","text":""}),
                Some(json!({"type":"text_delta","text":b["text"]})),
            ),
            "tool_use" => (
                json!({"type":"tool_use","id":b["id"],"name":b["name"],"input":{}}),
                Some(json!({"type":"input_json_delta","partial_json":b["json"]})),
            ),
            _ => (b.clone(), None),
        };
        ev.push(json!({"type":"content_block_start","index":i,"content_block":start}));
        if let Some(d) = delta {
            ev.push(json!({"type":"content_block_delta","index":i,"delta":d}));
        }
        ev.push(json!({"type":"content_block_stop","index":i}));
    }
    ev.push(json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":{"output_tokens":5}}));
    ev.push(json!({"type":"message_stop"}));
    sse(&ev)
}

/// Answers the one tool call expected, then waits for the end.
fn play(rx: &Receiver<AiEvent>) -> (String, Result<(), String>, bool) {
    let mut out = String::new();
    loop {
        match next(rx) {
            AiEvent::Text { text, .. } => out.push_str(&text),
            AiEvent::Tool {
                call,
                server,
                reply,
                ..
            } => {
                assert_eq!((call.name.as_str(), server), ("read_file", None));
                assert_eq!(call.input, json!({"path": "a.php"}));
                reply
                    .send(Decision::Reply(ToolReply::ok("<?php echo 1;")))
                    .unwrap();
            }
            AiEvent::Finished { result, kept, .. } => return (out, result, kept),
            e => panic!("{e:?}"),
        }
    }
}

#[test]
fn claude_turn_with_a_tool() {
    let (ai, rx) = ai();
    let (url, asked) = api(
        &ai,
        vec![
            claude_reply(
                &[
                    json!({"type":"text","text":"Let me look. "}),
                    json!({"type":"tool_use","id":"toolu_1","name":"read_file","json":"{\"path\":\"a.php\"}"}),
                ],
                "tool_use",
            ),
            claude_reply(&[json!({"type":"text","text":"It prints 1."})], "end_turn"),
            claude_reply(&[json!({"type":"text","text":"Yes."})], "end_turn"),
        ],
    );
    let e = endpoint(Provider::Claude, &url);
    ai.send(e.clone(), setup(), vec![], None, "What is a.php?".into());
    let (text, result, kept) = play(&rx);
    assert_eq!(
        (text.as_str(), result, kept),
        ("Let me look. It prints 1.", Ok(()), true)
    );

    let (head, first) = asked.recv().unwrap();
    assert!(head.starts_with("post /v1/messages"), "{head}");
    assert!(head.contains("authorization: bearer test-key"), "{head}");
    assert!(head.contains("server-side-fallback-2026-07-01"));
    assert_eq!(first["model"], "claude-opus-5-6");
    assert_eq!(first["fallbacks"], "default");
    assert_eq!(first["output_config"]["effort"], "medium");
    assert_eq!(first["stream"], true);
    assert_eq!(first["tools"][0]["eager_input_streaming"], true);
    assert_eq!(first["tools"][0]["input_schema"]["required"][0], "path");
    let (_, second) = asked.recv().unwrap();
    let m = second["messages"].as_array().unwrap();
    assert_eq!(m.len(), 3);
    assert_eq!(m[1]["content"][1]["input"]["path"], "a.php");
    assert_eq!(m[2]["content"][0]["tool_use_id"], "toolu_1");

    // The next message carries the whole conversation, unchanged so far.
    ai.send(e, setup(), vec![], None, "Sure?".into());
    assert_eq!(play(&rx).0, "Yes.");
    let (_, third) = asked.recv().unwrap();
    let next = third["messages"].as_array().unwrap();
    assert_eq!(next.len(), 5);
    assert_eq!(next[..3], m[..]);
}

#[test]
fn claude_fallback_and_bad_json() {
    let (ai, rx) = ai();
    let (url, asked) = api(
        &ai,
        vec![
            claude_reply(
                &[
                    json!({"type":"tool_use","id":"toolu_old","name":"read_file","json":"{}"}),
                    json!({"type":"fallback","from":{"model":"claude-opus-5-6"},"to":{"model":"claude-opus-4-8"},"trigger":{"type":"refusal","category":null}}),
                    json!({"type":"tool_use","id":"toolu_new","name":"read_file","json":"{\"path\":"}),
                ],
                "tool_use",
            ),
            claude_reply(&[json!({"type":"text","text":"Sorry."})], "end_turn"),
            claude_reply(&[], "refusal"),
        ],
    );
    let e = endpoint(Provider::Claude, &url);
    ai.send(e.clone(), setup(), vec![], None, "Hi".into());
    // The broken call never reaches the application.
    let (text, result, _) = play(&rx);
    assert_eq!((text.as_str(), result), ("Sorry.", Ok(())));
    asked.recv().unwrap();
    let (_, second) = asked.recv().unwrap();
    let reply = second["messages"][1]["content"].to_string();
    assert!(
        !reply.contains("toolu_old") && reply.contains("toolu_new"),
        "{reply}"
    );
    assert!(reply.contains("fallback"));
    let results = second["messages"][2]["content"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["is_error"], true);

    ai.send(e, setup(), vec![], None, "Bad".into());
    let (_, result, kept) = play(&rx);
    assert!(result.unwrap_err().contains("declined"));
    assert!(!kept);
}

#[test]
fn openai_turn_with_a_tool() {
    let (ai, rx) = ai();
    let call = json!({"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file","arguments":"{\"path\":\"a.php\"}"});
    let think = json!({"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"x"});
    let msg = json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"It prints 1."}]});
    let (url, asked) = api(
        &ai,
        vec![
            sse(&[
                json!({"type":"response.output_item.done","output_index":0,"item":think}),
                json!({"type":"response.output_item.done","output_index":1,"item":call}),
                json!({"type":"response.completed","response":{"status":"completed"}}),
            ]),
            sse(&[
                json!({"type":"response.output_text.delta","delta":"It prints "}),
                json!({"type":"response.output_text.delta","delta":"1."}),
                json!({"type":"response.output_item.done","output_index":0,"item":msg}),
                json!({"type":"response.completed","response":{"status":"completed"}}),
            ]),
        ],
    );
    let e = endpoint(Provider::OpenAi, &url);
    ai.send(e, setup(), vec![], None, "What is a.php?".into());
    let (text, result, kept) = play(&rx);
    assert_eq!(
        (text.as_str(), result, kept),
        ("It prints 1.", Ok(()), true)
    );
    let (head, first) = asked.recv().unwrap();
    assert!(head.starts_with("post /responses"), "{head}");
    assert!(head.contains("authorization: bearer test-key"));
    assert_eq!(first["store"], false);
    assert_eq!(first["tools"][0]["name"], "read_file");
    let (_, second) = asked.recv().unwrap();
    let input = second["input"].as_array().unwrap();
    assert_eq!(input.len(), 4);
    assert_eq!((&input[1], &input[2]), (&think, &call));
    assert_eq!(input[3]["call_id"], "call_1");
    assert_eq!(input[3]["output"], "<?php echo 1;");
}

#[test]
fn images_go_with_the_message() {
    let image = Image {
        media_type: "image/png".into(),
        data: b"png!"[..].into(),
    };
    let message = |text: &str| UserMessage {
        text: text.into(),
        images: vec![image.clone()],
    };
    let (ai, rx) = ai();
    let reply = || claude_reply(&[json!({"type":"text","text":"A cat."})], "end_turn");
    let (url, asked) = api(&ai, vec![reply(), reply()]);
    let e = endpoint(Provider::Claude, &url);
    ai.send(e.clone(), setup(), vec![], None, message("What is it?"));
    assert_eq!(play(&rx).1, Ok(()));
    ai.send(e, setup(), vec![], None, message(""));
    assert_eq!(play(&rx).1, Ok(()));
    let block = json!({"type":"image","source":
        {"type":"base64","media_type":"image/png","data":"cG5nIQ=="}});
    let first = asked.recv().unwrap().1;
    assert_eq!(first["messages"][0]["content"][0], block);
    assert_eq!(first["messages"][0]["content"][1]["text"], "What is it?");
    // Without a text there is no empty block, which the API would refuse.
    let second = asked.recv().unwrap().1;
    assert_eq!(second["messages"][2]["content"], json!([block]));

    let mut chat = Vec::new();
    let run = Run {
        turn: 0,
        endpoint: endpoint(Provider::OpenAi, ""),
        emit: Arc::new(|_| {}),
        hub: ai.hub.clone(),
        http: reqwest::Client::new(),
    };
    let frozen = Frozen {
        system: String::new(),
        tools: vec![],
    };
    let mut c = openai::Chat::new(&run, &frozen, std::mem::take(&mut chat));
    c.user(&message("What is it?"));
    assert_eq!(
        c.items()[0]["content"],
        json!([
            {"type":"input_image","image_url":"data:image/png;base64,cG5nIQ==","detail":"auto"},
            {"type":"input_text","text":"What is it?"},
        ])
    );
}

#[test]
fn stopping_keeps_the_conversation_usable() {
    let (ai, rx) = ai();
    let (url, _asked) = api(
        &ai,
        vec![claude_reply(
            &[json!({"type":"tool_use","id":"t","name":"read_file","json":"{\"path\":\"a.php\"}"})],
            "tool_use",
        )],
    );
    ai.send(
        endpoint(Provider::Claude, &url),
        setup(),
        vec![],
        None,
        "Go".into(),
    );
    let AiEvent::Tool { reply, .. } = next(&rx) else {
        panic!("a tool call");
    };
    ai.stop();
    let AiEvent::Finished { result, kept, .. } = next(&rx) else {
        panic!("the end");
    };
    assert_eq!((result, kept), (Err("Stopped".into()), false));
    assert!(
        reply.send(Decision::RunMcp).is_err(),
        "nobody waits any more"
    );
}

#[test]
fn sse_split_anywhere() {
    let text = "event: a\r\ndata: {\"x\":\r\ndata: 1}\r\n\r\n: ping\n\ndata:é\n\n";
    for cut in 1..text.len() {
        let mut s = openai::Sse::default();
        let mut got = s.push(&text.as_bytes()[..cut]);
        got.extend(s.push(&text.as_bytes()[cut..]));
        assert_eq!(got, ["{\"x\":\n1}", "é"], "cut at {cut}");
    }
}

/// The IDE server and the MCP client, through a real loopback connection.
#[test]
fn ide_server_round_trip() {
    let (ai, rx) = ai();
    let dir = std::env::temp_dir().join(format!("phorge-ai-{}", std::process::id()));
    let file = dir.join("mcp.json");
    let server = ai.serve_ide(setup().tools, file.clone()).unwrap();
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let addr = v["address"].as_str().unwrap().to_owned();
    let token = v["token"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 64);

    // A wrong token gets nothing.
    ai.rt.block_on(async {
        let mut s = tokio::net::TcpStream::connect(&addr).await.unwrap();
        s.write_all("0".repeat(64).as_bytes()).await.unwrap();
        s.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n")
            .await
            .ok();
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf).await;
        assert!(buf.is_empty());
    });

    let answer = std::thread::spawn(move || {
        let AiEvent::IdeCall { call, reply } = next(&rx) else {
            panic!("an IDE call");
        };
        assert_eq!(call.input, json!({"path": "a.php"}));
        reply.send(ToolReply::ok("text of a.php")).unwrap();
    });
    let text = ai.rt.block_on(async {
        use rmcp::ServiceExt;
        let mut s = tokio::net::TcpStream::connect(&addr).await.unwrap();
        s.write_all(token.as_bytes()).await.unwrap();
        let client = ().serve(s.into_split()).await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        assert_eq!(tools[0].name, "read_file");
        let args = json!({"path": "a.php"}).as_object().unwrap().clone();
        let r = client
            .call_tool(rmcp::model::CallToolRequestParams::new("read_file").with_arguments(args))
            .await
            .unwrap();
        serde_json::to_string(&r.content).unwrap()
    });
    assert!(text.contains("text of a.php"), "{text}");
    answer.join().unwrap();
    drop(server);
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
