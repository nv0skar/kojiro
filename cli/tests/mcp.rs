//! `kojiro mcp` end to end: the binary over stdio, a scratch data folder and HOME (its own
//! kernel, never the real one), and a stub OpenAI-compatible server that always answers "pong".

mod common;

use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
use serde_json::{Value, json};

fn text(r: &rmcp::model::CallToolResult) -> String {
    serde_json::to_value(&r.content).unwrap().as_array().unwrap().iter().filter_map(|c| c["text"].as_str()).collect()
}

#[tokio::test]
async fn chats_search_and_ask_over_stdio() {
    let sc = common::Scratch::new("mcp").await;
    let data = sc.data.clone();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_kojiro"));
    cmd.arg("mcp").env("HOME", &sc.home).env("KOJIRO_DIR", &sc.data);
    let svc = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();

    let names: Vec<String> = svc.list_all_tools().await.unwrap().into_iter().map(|t| t.name.to_string()).collect();
    for t in ["get_settings", "update_settings", "list_chats", "read_chat", "search", "read_page", "list_roots", "ask"] {
        assert!(names.contains(&t.to_string()), "missing {t}: {names:?}");
    }
    let call = |name: &'static str, args: Value| {
        let p: CallToolRequestParams = serde_json::from_value(json!({"name": name, "arguments": args})).unwrap();
        svc.call_tool(p)
    };

    let r = call("ask", json!({"message": "ping"})).await.unwrap();
    let reply = text(&r);
    assert!(reply.starts_with("pong"), "{reply}");
    let id = reply.split("<!-- chat ").nth(1).unwrap()[..8].to_string();

    let list = text(&call("list_chats", json!({})).await.unwrap());
    assert!(list.contains("\"ping\"") && list.contains(&id), "{list}");
    let chat = text(&call("read_chat", json!({"chat": id})).await.unwrap());
    assert!(chat.contains("ping") && chat.contains("pong"), "{chat}");
    // Continue the same chat: the reply lands in it.
    let again = text(&call("ask", json!({"message": "again", "chat": id})).await.unwrap());
    assert!(again.contains(&id), "{again}");
    let hits = text(&call("search", json!({"query": "again"})).await.unwrap());
    assert!(hits.contains(&id[..8]), "{hits}");

    let s = text(&call("get_settings", json!({})).await.unwrap());
    assert!(!s.contains("sk-secret") && s.contains('…'), "{s}");
    // Writing the redacted form back keeps the key.
    let v: Value = serde_json::from_str(&s).unwrap();
    call("update_settings", json!({"patch": {"providers": v["providers"], "system_prompt": "be brief"}})).await.unwrap();
    let saved = std::fs::read_to_string(data.join("settings.json")).unwrap();
    assert!(saved.contains("sk-secret") && saved.contains("be brief"), "{saved}");

    svc.cancel().await.ok();
}
