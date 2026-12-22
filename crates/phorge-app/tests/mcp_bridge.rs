//! The whole way an assistant takes to the IDE: it starts `phorge --mcp`,
//! which joins it to the running instance's MCP server.

use std::sync::mpsc::channel;
use std::time::Duration;

use phorge_ai::{Ai, AiEvent, McpServer, McpStatus, ToolSpec};

#[test]
fn an_assistant_reaches_the_ide() {
    let (tx, rx) = channel();
    let ai = Ai::new(move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    let file = std::env::temp_dir().join(format!("phorge-bridge-{}.json", std::process::id()));
    let tools = vec![ToolSpec {
        name: "editor_context".into(),
        description: "x".into(),
        schema: serde_json::json!({"type": "object"}),
        read_only: true,
    }];
    let server = ai.serve_ide(tools, file.clone()).unwrap();
    let client = |name: &str, file: &std::path::Path| McpServer {
        name: name.into(),
        command: env!("CARGO_BIN_EXE_phorge").into(),
        args: vec!["--mcp".into(), file.display().to_string()],
        ..Default::default()
    };
    ai.connect_mcp(
        vec![
            client("ide", &file),
            client("gone", &file.with_extension("none")),
        ],
        None,
    );
    let status = |n: &str| ai.hub.status().get(n).cloned();
    loop {
        match rx.recv_timeout(Duration::from_secs(30)).expect("an answer") {
            AiEvent::McpChanged => {}
            e => panic!("{e:?}"),
        }
        let settled = |s: Option<McpStatus>| s.is_some_and(|s| s != McpStatus::Connecting);
        if settled(status("ide")) && settled(status("gone")) {
            break;
        }
    }
    assert_eq!(
        status("ide"),
        Some(McpStatus::Connected {
            tools: vec!["editor_context".into()]
        })
    );
    let Some(McpStatus::Failed(why)) = status("gone") else {
        panic!("a missing link file is reported");
    };
    assert!(why.contains("Cannot reach Phorge"), "{why}");
    drop(server);
    assert!(!file.exists());
}
