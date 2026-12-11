//! Discover conversations from other tools and convert them into kojiro chats.
//!
//! - Claude Code: `~/.claude/projects/*/<session>.jsonl` — records linked by `uuid`/`parentUuid`
//!   (a tree, mapped onto kojiro branches). Text blocks are kept, tool calls become a short
//!   `⚙ name` line, tool results / bookkeeping records are skipped.
//! - octomind: `~/.local/share/octomind/sessions/*.jsonl.zst` — linear role/content records;
//!   injected `<system-note>` turns are dropped.
//!
//! Chat and message ids are derived from the source (UUID v5), so scanning again merges with
//! what was imported before instead of duplicating it (see [`crate::io::merge`]).

use std::{collections::HashMap, path::PathBuf};

use serde_json::Value;
use uuid::Uuid;

use crate::store::{Chat, Role};

const NS: Uuid = Uuid::from_u128(0x6b6f_6a69_726f_5f73_6361_6e5f_6e73_0001);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    ClaudeCode,
    Octomind,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Octomind => "octomind",
        }
    }
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

fn files(dir: PathBuf, depth2: bool, ext: &str) -> Vec<PathBuf> {
    let level = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let all = if depth2 { level(dir).into_iter().filter(|p| p.is_dir()).flat_map(level).collect() } else { level(dir) };
    all.into_iter().filter(|p| p.to_string_lossy().ends_with(ext)).collect()
}

fn secs(v: &Value) -> u64 {
    match v {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(s) => s.parse::<jiff::Timestamp>().map_or(0, |t| t.as_second().max(0) as u64),
        _ => 0,
    }
}

/// Readable text of a message `content` (string or content blocks).
fn text_of(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => {
            let parts: Vec<String> = blocks
                .iter()
                .filter_map(|b| match b["type"].as_str()? {
                    "text" => b["text"].as_str().map(String::from),
                    "tool_use" => Some(format!("`⚙ {}`", b["name"].as_str().unwrap_or("tool"))),
                    _ => None, // tool_result, thinking, images
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n\n"))
        }
        _ => None,
    }
}

/// One session file → chat, plus Claude uuid → kojiro message id (None: skipped record).
fn claude_session(path: &PathBuf) -> Option<(Chat, HashMap<String, Option<Uuid>>)> {
    let src = std::fs::read_to_string(path).ok()?;
    let session = path.file_stem()?.to_string_lossy().into_owned();
    let mut chat = Chat::new();
    chat.id = Uuid::new_v5(&NS, format!("claude-code:{session}").as_bytes());
    // Claude uuid → kept kojiro id; skipped records forward to their parent.
    let mut map: HashMap<String, Option<Uuid>> = HashMap::new();
    let mut last = 0;
    for line in src.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else { continue };
        let (Some(t), Some(uuid)) = (d["type"].as_str(), d["uuid"].as_str()) else { continue };
        let parent = d["parentUuid"].as_str().and_then(|p| map.get(p).copied().flatten());
        let role = match t {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => {
                map.insert(uuid.into(), parent);
                continue;
            }
        };
        let text = if d["isSidechain"].as_bool() == Some(true) || d["isMeta"].as_bool() == Some(true) { None } else { text_of(&d["message"]["content"]) };
        let Some(text) = text.filter(|t| !t.trim().is_empty() && !t.starts_with("<command-") && !t.starts_with("<local-command")) else {
            map.insert(uuid.into(), parent);
            continue;
        };
        // Consecutive assistant records of one turn merge into one message.
        if role == Role::Assistant && let Some(p) = parent && let Some(m) = chat.msgs.iter_mut().find(|m| m.id == p && m.role == Role::Assistant) {
            m.text.push_str("\n\n");
            m.text.push_str(&text);
            map.insert(uuid.into(), Some(p));
            continue;
        }
        let id = Uuid::new_v5(&chat.id, uuid.as_bytes());
        chat.push_with_id(id, parent, role, text, vec![], None);
        let ts = secs(&d["timestamp"]);
        if let Some(m) = chat.msgs.last_mut() {
            m.created = ts;
        }
        last = last.max(ts);
        map.insert(uuid.into(), Some(id));
    }
    let first = chat.msgs.iter().find(|m| m.role == Role::User)?;
    chat.title = first.text.lines().next().unwrap_or_default().chars().take(60).collect();
    chat.head = chat.msgs.last().map(|m| m.id);
    chat.updated = last;
    chat.folder = Some(Source::ClaudeCode.name().into());
    (chat.msgs.len() >= 2).then_some((chat, map))
}

/// Resumed / forked Claude Code sessions copy the parent's records (same uuids) into a new file.
/// Fold every session that shares history with an earlier one into that one's chat, so the
/// divergence shows up as branches of one tree. Returns the chats and the ids of the
/// standalone chats they replace.
fn fold_forks(mut sessions: Vec<(Chat, HashMap<String, Option<Uuid>>)>) -> (Vec<Chat>, Vec<Uuid>) {
    sessions.sort_by_key(|(c, _)| c.msgs.iter().map(|m| m.created).min().unwrap_or(0));
    let mut owner: HashMap<String, usize> = HashMap::new(); // uuid → index of the chat that owns it
    let mut out: Vec<(Chat, HashMap<String, Option<Uuid>>)> = Vec::new();
    let mut absorbed = Vec::new();
    for (chat, map) in sessions {
        // Message id → the Claude uuid it was created from.
        let rev: HashMap<Uuid, &str> = map.iter().filter_map(|(u, id)| id.filter(|id| *id == Uuid::new_v5(&chat.id, u.as_bytes())).map(|id| (id, u.as_str()))).collect();
        let Some(&o) = rev.values().find_map(|u| owner.get(*u)) else {
            for u in rev.values() {
                owner.insert((*u).to_string(), out.len());
            }
            out.push((chat, map));
            continue;
        };
        absorbed.push(chat.id);
        let (dst, dmap) = &mut out[o];
        for m in &chat.msgs {
            let Some(u) = rev.get(&m.id) else { continue };
            if dmap.get(*u).copied().flatten().is_some() {
                continue; // shared history
            }
            let parent = m.parent.and_then(|p| rev.get(&p)).and_then(|pu| dmap.get(*pu).copied().flatten());
            let id = Uuid::new_v5(&dst.id, u.as_bytes());
            dst.push_with_id(id, parent, m.role, m.text.clone(), vec![], None);
            if let Some(n) = dst.msgs.last_mut() {
                n.created = m.created;
            }
            dmap.insert((*u).to_string(), Some(id));
            owner.insert((*u).to_string(), o);
        }
        // The most recently active branch is the one shown.
        if chat.updated > dst.updated {
            dst.updated = chat.updated;
            dst.head = chat.head.and_then(|h| rev.get(&h)).and_then(|u| dmap.get(*u).copied().flatten()).or(dst.head);
        }
    }
    (out.into_iter().map(|(c, _)| c).collect(), absorbed)
}

fn octomind_session(path: &PathBuf) -> Option<Chat> {
    let raw = zstd::decode_all(std::fs::File::open(path).ok()?).ok()?;
    let src = String::from_utf8_lossy(&raw);
    let name = path.file_name()?.to_string_lossy().trim_end_matches(".jsonl.zst").to_string();
    let mut chat = Chat::new();
    chat.id = Uuid::new_v5(&NS, format!("octomind:{name}").as_bytes());
    let (mut i, mut last) = (0, 0);
    for line in src.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else { continue };
        let role = match d["role"].as_str() {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            _ => continue,
        };
        let Some(text) = text_of(&d["content"]) else { continue };
        // Drop injected notes; skip turns that were only a note.
        let text = text.split("<system-note>").map(|p| p.split_once("</system-note>").map_or(p, |(_, rest)| rest)).collect::<String>();
        let text = text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        let id = crate::io::stable_msg_id(chat.id, i, role, &text);
        chat.push_with_id(id, chat.head, role, text, vec![], None);
        let ts = secs(&d["timestamp"]);
        if let Some(m) = chat.msgs.last_mut() {
            m.created = ts;
        }
        last = last.max(ts);
        i += 1;
    }
    let first = chat.msgs.iter().find(|m| m.role == Role::User)?;
    chat.title = first.text.lines().next().unwrap_or_default().chars().take(60).collect();
    chat.updated = last;
    chat.folder = Some(Source::Octomind.name().into());
    (chat.msgs.len() >= 2).then_some(chat)
}

/// Every conversation found on this machine, per source.
pub fn scan() -> Vec<(Source, Vec<Chat>)> {
    scan_full().0
}

/// Like [`scan`], plus the ids of previously separate chats now folded into a fork tree
/// (callers delete those if they were imported before).
pub fn scan_full() -> (Vec<(Source, Vec<Chat>)>, Vec<Uuid>) {
    let (cc, absorbed) = fold_forks(files(home().join(".claude/projects"), true, ".jsonl").iter().filter_map(claude_session).collect());
    let om = files(home().join(".local/share/octomind/sessions"), false, ".jsonl.zst").iter().filter_map(octomind_session).collect();
    (vec![(Source::ClaudeCode, cc), (Source::Octomind, om)], absorbed)
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "reads this machine's Claude Code / octomind history"]
    fn scan_local() {
        let (all, absorbed) = super::scan_full();
        println!("folded {} forked sessions", absorbed.len());
        for (src, chats) in all {
            let msgs: usize = chats.iter().map(|c| c.msgs.len()).sum();
            println!("{}: {} chats, {msgs} messages", src.name(), chats.len());
            for c in chats.iter().take(2) {
                println!("  {:?} ({} msgs)", c.title, c.msgs.len());
            }
            // Scanning twice must merge to "unchanged".
            let (changed, st) = crate::io::merge(&chats, chats.clone());
            assert!(changed.is_empty(), "{st}");
        }
    }
}
