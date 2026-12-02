//! A scripted `diskdiet mcp` session over stdin/stdout, in a fake home.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::Value;

fn sandbox() -> PathBuf {
    let d = std::env::temp_dir().join(format!("diskdiet-mcp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("code/app/node_modules/dep")).unwrap();
    std::fs::write(d.join("code/app/package.json"), "{}").unwrap();
    std::fs::write(d.join("code/app/node_modules/dep/i.js"), vec![b'x'; 4096]).unwrap();
    d.canonicalize().unwrap()
}

#[test]
fn scripted_session() {
    let home = sandbox();
    let code = home.join("code");
    let script = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#.to_string(),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.into(),
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#.into(),
        r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#.into(),
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"clean","arguments":{"ids":["0"]}}}"#.into(),
        format!(
            r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"scan","arguments":{{"paths":["{}"],"no_caches":true,"no_docker":true,"no_ai":true,"no_ai_tools":true,"min_size":"0B"}}}}}}"#,
            code.display()
        ),
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"clean","arguments":{"ids":["0"]}}}"#.into(),
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"stats","arguments":{}}}"#.into(),
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"forecast","arguments":{}}}"#.into(),
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"diff","arguments":{"since_days":7}}}"#.into(),
        r#"{"jsonrpc":"2.0","id":10,"method":"nope"}"#.into(),
        "not json".into(),
    ]
    .join("\n");
    let mut child = Command::new(env!("CARGO_BIN_EXE_diskdiet"))
        .arg("mcp")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("DOCKER_HOST", "unix:///nonexistent")
        .env("DISKDIET_NO_BREW", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{script}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let replies: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("every line is JSON"))
        .collect();
    // The notification gets no reply.
    assert_eq!(replies.len(), 11);
    let by_id = |id: i64| replies.iter().find(|r| r["id"] == id).unwrap();

    assert_eq!(by_id(1)["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(by_id(1)["result"]["serverInfo"]["name"], "diskdiet");
    let tools: Vec<&str> = by_id(2)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools, ["scan", "clean", "stats", "forecast", "diff"]);
    assert!(by_id(3)["result"].is_object());
    assert_eq!(by_id(4)["result"]["isError"], true, "clean before scan");

    let scan = &by_id(5)["result"]["structuredContent"];
    let item = &scan["items"][0];
    assert_eq!(item["id"], "0");
    assert_eq!(item["category"], "project");
    assert_eq!(item["default_selected"], true);

    let clean = &by_id(6)["result"]["structuredContent"];
    assert_eq!(clean["dry_run"], true);
    assert_eq!(clean["would_clean"].as_array().unwrap().len(), 1);
    assert!(home.join("code/app/node_modules/dep/i.js").exists());

    assert!(by_id(7)["result"]["structuredContent"]
        .get("total_freed")
        .is_some());
    assert!(by_id(8)["result"]["structuredContent"]
        .get("threshold")
        .is_some());
    assert!(by_id(9)["result"]["structuredContent"]
        .get("folders")
        .is_some());
    assert_eq!(by_id(10)["error"]["code"], -32601);
    assert!(replies.iter().any(|r| r["error"]["code"] == -32700));
    let _ = std::fs::remove_dir_all(home);
}
