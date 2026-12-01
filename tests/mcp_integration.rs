use serde_json::Value;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};
use tokenlyra_mcp::mcp::handle_json_line;
use tokenlyra_mcp::TokenLyraEngine;

#[test]
fn full_mcp_jsonrpc_workflow() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("tokenlyra_e2e_{nanos}"));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"
pub fn compute(x: i32) -> i32 {
    let step1 = x * 2;
    let step2 = step1 + 10;
    let step3 = step2 - 4;
    step3
}

pub struct Engine {
    pub active: bool,
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("src/caller.rs"),
        "use crate::compute;\npub fn run() -> i32 { compute(5) }\n",
    )
    .unwrap();

    let mut engine = TokenLyraEngine::new(&root, false);

    // 1. Initialize
    let init: Value = serde_json::from_str(
        &handle_json_line(
            &mut engine,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "tokenlyra-mcp");

    // 2. Notification produces no response
    assert!(handle_json_line(
        &mut engine,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
    )
    .is_none());

    // 3. Skeleton reduces body
    let skel: Value = serde_json::from_str(
        &handle_json_line(
            &mut engine,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"lyra_skeleton","arguments":{"path":"src/lib.rs"}}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let skel_text = skel["result"]["content"][0]["text"].as_str().unwrap();
    assert!(skel_text.contains("pub fn compute(x: i32) -> i32 { /* 4 lines */ }"));
    assert!(!skel_text.contains("let step2"));

    // 4. Global symbol search (without path!) extracts compute automatically
    let sym: Value = serde_json::from_str(
        &handle_json_line(
            &mut engine,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"lyra_symbol","arguments":{"symbol":"compute"}}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let sym_text = sym["result"]["content"][0]["text"].as_str().unwrap();
    assert!(sym_text.contains("let step2 = step1 + 10;"));
    assert!(!sym_text.contains("pub struct Engine"));

    // 5. References finder locates caller.rs
    let refs: Value = serde_json::from_str(
        &handle_json_line(
            &mut engine,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"lyra_refs","arguments":{"symbol":"compute"}}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let refs_text = refs["result"]["content"][0]["text"].as_str().unwrap();
    assert!(refs_text.contains("src/caller.rs:"));

    // 6. Read once, then read cached unchanged
    let r1: Value = serde_json::from_str(
        &handle_json_line(
            &mut engine,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"lyra_read","arguments":{"path":"src/lib.rs"}}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert!(r1["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("pub struct Engine"));

    let r2: Value = serde_json::from_str(
        &handle_json_line(
            &mut engine,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"lyra_read","arguments":{"path":"src/lib.rs"}}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert!(r2["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("CACHED UNCHANGED"));

    // 7. Stats show saved tokens
    let stats: Value = serde_json::from_str(
        &handle_json_line(
            &mut engine,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"lyra_stats","arguments":{}}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let stats_text = stats["result"]["content"][0]["text"].as_str().unwrap();
    assert!(stats_text.contains("TokenLyra Savings:"));

    let _ = fs::remove_dir_all(&root);
}
