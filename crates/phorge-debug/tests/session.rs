//! Plays Xdebug's side of a DBGp session against the real client.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use phorge_debug::{DebugCommand, DebugEvent, listen, path_to_uri};

fn packet(xml: &str) -> Vec<u8> {
    let mut v = format!("{}\0", xml.len()).into_bytes();
    v.extend_from_slice(xml.as_bytes());
    v.push(0);
    v
}

fn response(cmd: &str, id: &str, extra: &str, body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="iso-8859-1"?><response xmlns="urn:debugger_protocol_v1" xmlns:xdebug="https://xdebug.org/dbgp/xdebug" command="{cmd}" transaction_id="{id}" {extra}>{body}</response>"#
    )
}

#[test]
fn breakpoint_pause_step_and_finish() {
    let file = if cfg!(windows) {
        PathBuf::from(r"C:\demo\index.php")
    } else {
        PathBuf::from("/demo/index.php")
    };
    let uri = path_to_uri(&file);
    let bps = BTreeMap::from([(file.clone(), BTreeSet::from([12]))]);
    let (dbg, events) = listen(0, bps);
    let next = || events.recv_timeout(Duration::from_secs(5)).expect("event");
    let DebugEvent::Listening(port) = next() else {
        panic!("not listening")
    };

    let fake_uri = uri.clone();
    let engine = std::thread::spawn(move || {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let init = format!(
            r#"<?xml version="1.0"?><init xmlns="urn:debugger_protocol_v1" fileuri="{fake_uri}" language="PHP" protocol_version="1.0"/>"#
        );
        s.write_all(&packet(&init)).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut seen = Vec::new();
        loop {
            let mut buf = Vec::new();
            if r.read_until(0, &mut buf).unwrap() == 0 {
                break;
            }
            buf.pop();
            let line = String::from_utf8(buf).unwrap();
            let mut parts = line.split_whitespace();
            let cmd = parts.next().unwrap().to_owned();
            let id = parts.nth(1).unwrap().to_owned();
            seen.push(line.clone());
            let reply = match cmd.as_str() {
                "breakpoint_set" => response(&cmd, &id, r#"id="7""#, ""),
                "run" => response(&cmd, &id, r#"status="break" reason="ok""#, ""),
                "stack_get" => response(
                    &cmd,
                    &id,
                    "",
                    &format!(
                        r#"<stack where="{{main}}" level="0" type="file" filename="{fake_uri}" lineno="12"/>"#
                    ),
                ),
                "context_get" => response(
                    &cmd,
                    &id,
                    "",
                    r#"<property name="$user" type="object" classname="App\Model\User" numchildren="1" children="1"><property name="name" type="string" encoding="base64"><![CDATA[QWRh]]></property></property>"#,
                ),
                "step_over" => response(&cmd, &id, r#"status="stopping" reason="ok""#, ""),
                "stop" => {
                    s.write_all(&packet(&response(&cmd, &id, r#"status="stopped""#, "")))
                        .unwrap();
                    break;
                }
                _ => response(&cmd, &id, r#"success="1""#, ""),
            };
            s.write_all(&packet(&reply)).unwrap();
        }
        seen
    });

    assert!(matches!(next(), DebugEvent::SessionStarted { file: Some(f) } if f == file));
    assert!(matches!(next(), DebugEvent::Running));
    let DebugEvent::Paused { frames, variables } = next() else {
        panic!("expected pause")
    };
    assert_eq!(frames[0].line, 12);
    assert_eq!(frames[0].file.as_deref(), Some(file.as_path()));
    assert_eq!(variables[0].value, r"App\Model\User {1}");
    assert_eq!(variables[0].children[0].value, "\"Ada\"");

    dbg.send(DebugCommand::StepOver);
    assert!(matches!(next(), DebugEvent::Running));
    assert!(matches!(next(), DebugEvent::SessionEnded));

    let seen = engine.join().unwrap();
    assert!(
        seen.iter()
            .any(|l| l.starts_with("breakpoint_set") && l.contains(&uri) && l.ends_with("-n 12"))
    );
    assert!(seen.iter().any(|l| l.starts_with("step_over")));
}
