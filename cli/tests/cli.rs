//! The chat-management verbs end to end, on scratch data with the stub provider.

mod common;

#[tokio::test(flavor = "multi_thread")]
async fn verbs_change_chats() {
    let sc = common::Scratch::new("cli").await;
    let (out, err) = sc.run(&["chat", "--no-docs", "ping"]);
    assert_eq!(out.trim(), "pong");
    let id = err.rsplit("chat ").next().unwrap().trim().to_string();
    assert_eq!(id.len(), 8, "{err}");

    sc.run(&["rename", &id, "Renamed"]);
    sc.run(&["pin", &id]);
    sc.run(&["mv", &id, "Math"]);
    let (ls, _) = sc.run(&["ls", "--pinned", "--folder", "Math"]);
    assert!(ls.contains("Renamed"), "{ls}");
    assert!(sc.run(&["settings", "get", "/folders"]).0.contains("Math"));

    // Retry: a second reply beside the first, so two branches.
    sc.run(&["retry", &id, "--no-docs"]);
    let (tree, _) = sc.run(&["show", &id, "--tree"]);
    assert_eq!(tree.lines().count(), 2, "{tree}");
    let (ids, _) = sc.run(&["show", &id, "--ids"]);
    let first = ids.lines().next().unwrap().split_whitespace().next().unwrap().to_string();

    // Reply to the question, then fork at it.
    sc.run(&["chat", "--no-docs", "-c", &id, "--reply-to", &first, "more"]);
    let (_, ferr) = sc.run(&["fork", &id, "--at", &first]);
    assert!(ferr.contains("forked Renamed (fork)"), "{ferr}");
    sc.run(&["unpin", &id]);
    sc.run(&["mv", &id, "-"]);
    let (ls, _) = sc.run(&["ls"]);
    assert!(ls.contains("Renamed (fork)") && !ls.contains("📌"), "{ls}");

    // Settings: keys hidden unless asked, a patch keeps them.
    let (s, _) = sc.run(&["settings", "get", "/providers/0/key"]);
    assert_eq!(s.trim(), "\"…\"");
    sc.run(&["settings", "set", r#"{"auto_sort": false}"#]);
    let (s, _) = sc.run(&["settings", "get", "--reveal", "/providers/0/key"]);
    assert_eq!(s.trim(), "\"sk-secret\"");
    let (s, _) = sc.run(&["settings", "get", "/auto_sort"]);
    assert_eq!(s.trim(), "false");
}
