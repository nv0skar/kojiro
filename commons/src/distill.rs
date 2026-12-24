//! The distiller: reads a chat that went quiet and keeps what is worth keeping, in the memory
//! store ([`crate::memory`]: Octobrain by default).
//!
//! - **Memories**: one durable fact each: a decision, a preference,
//!   a fact about a project or setup, a lesson that was confirmed.
//! - **Notes**: reusable knowledge worth re-reading (an explanation, a procedure, a fix that
//!   worked), also memories, tagged `note` and with their topic.
//!
//! Everything lives in kojiro; the store gets only the distilled memories.
//!
//! In the literature this is memory *extraction* and *update* (Mem0, arXiv 2504.19413): a cheap
//! model ([`crate::store::Engine`], OpenAI-compatible or an ACP agent) extracts candidate items from
//! what is new since a chat's last pass; each memory is then compared with the closest ones kept
//! before, and the model decides whether to add it, update one, forget a contradicted one, or
//! skip it. The kernel runs this ([`crate::kernel`]); this module holds the prompts, the parsers
//! and the store calls.

use anyhow::{Context, Result};
use serde::Deserialize;


use crate::{
    memory::Memory,
    prompts,
    store::{Chat, Distill, Role},
};

/// The extraction request for what is new in `chat` since `since`: (system, user).
pub fn extraction(chat: &Chat, since: u64) -> (&'static str, String) {
    (prompts::EXTRACT, transcript(chat, since))
}


/// The update request for `item` against `existing` memories (title, content): (system, user).
pub fn update_request(item: &Item, existing: &[(String, String)]) -> (&'static str, String) {
    let list: Vec<String> = existing.iter().enumerate().map(|(i, (t, c))| format!("{}. {t}\n{c}", i + 1)).collect();
    (prompts::UPDATE, format!("NEW: {}\n{}\n\nEXISTING:\n{}", item.title, item.content, list.join("\n\n")))
}

/// What to do with a new memory.
#[derive(Debug, PartialEq)]
pub enum Decision {
    Add,
    /// Merge into existing memory `n` (0-based), with this title and content.
    Update(usize, String, String),
    /// Existing memory `n` is contradicted: forget it, then add the new one.
    Forget(usize),
    Skip,
}

pub fn decision(text: &str, candidates: usize) -> Result<Decision> {
    #[derive(Deserialize)]
    struct D {
        op: String,
        target: Option<usize>,
        title: Option<String>,
        content: Option<String>,
    }
    let d: D = serde_json::from_str(json_block(text)?)?;
    let target = d.target.filter(|t| (1..=candidates).contains(t)).map(|t| t - 1);
    Ok(match (d.op.as_str(), target) {
        ("update", Some(t)) => match (d.title, d.content) {
            (Some(title), Some(content)) if !content.trim().is_empty() => Decision::Update(t, title, content),
            _ => Decision::Add,
        },
        ("forget", Some(t)) => Decision::Forget(t),
        ("skip", _) => Decision::Skip,
        _ => Decision::Add, // add, or an answer that names no valid memory
    })
}

/// The JSON object in a model's answer, tolerating a fence or prose around it.
fn json_block(text: &str) -> Result<&str> {
    let start = text.find('{').context("no JSON in the answer")?;
    let end = text.rfind('}').context("no JSON in the answer")?;
    Ok(&text[start..=end])
}


/// One extracted item.
#[derive(Clone, Debug, Deserialize)]
pub struct Item {
    pub kind: String,
    pub title: String,
    pub content: String,
    #[serde(rename = "type", default = "insight")]
    pub memory_type: String,
    #[serde(default = "half")]
    pub importance: f32,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub topic: Option<String>,
}

fn insight() -> String {
    "insight".into()
}

fn half() -> f32 {
    0.5
}

/// What the model reads: the thread's messages newer than `since` (unix seconds), with the two
/// before them for context, each cut to 4,000 characters, the whole to 40,000 (newest kept).
pub fn transcript(chat: &Chat, since: u64) -> String {
    let thread = chat.thread();
    let first_new = thread.iter().position(|m| m.created > since).unwrap_or(thread.len());
    let mut parts: Vec<String> = thread[first_new.saturating_sub(2)..]
        .iter()
        .map(|m| {
            let who = if m.role == Role::User { "USER" } else { "ASSISTANT" };
            let text: String = m.text.chars().take(4000).collect();
            format!("[{who}]\n{text}")
        })
        .collect();
    while parts.iter().map(String::len).sum::<usize>() > 40_000 && parts.len() > 1 {
        parts.remove(0);
    }
    format!("Conversation: {}\n\n{}", chat.title, parts.join("\n\n"))
}

/// The model's JSON, tolerating a fenced block around it.
pub fn parse(text: &str) -> Result<Vec<Item>> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        items: Vec<Item>,
    }
    let a: Answer = serde_json::from_str(json_block(text)?)?;
    Ok(a.items.into_iter().filter(|i| !i.title.trim().is_empty() && !i.content.trim().is_empty()).collect())
}

/// Where a chat's knowledge came from, appended to what it produced.
pub fn from_chat(chat: &Chat) -> String {
    format!("From kojiro chat “{}” ({}).", chat.title, &chat.id.to_string()[..8])
}

/// The same for pages of a document.
pub fn from_doc(path: &str, first: usize, last: usize) -> String {
    let name = std::path::Path::new(path).file_name().map_or(path.to_string(), |n| n.to_string_lossy().into_owned());
    if first == last { format!("From {name}, page {first}.") } else { format!("From {name}, pages {first}–{last}.") }
}

/// The extraction request for some pages of a document: (system, user).
pub fn doc_extraction(path: &str, pages: &[(usize, String)]) -> (&'static str, String) {
    let body: Vec<String> = pages.iter().map(|(n, t)| format!("[page {n}]\n{}", t.chars().take(6000).collect::<String>())).collect();
    (prompts::EXTRACT_DOC, format!("Document: {path}\n\n{}", body.join("\n\n")))
}

/// Stores an extracted item in the configured memory store ([`crate::memory`]), tagged
/// `kojiro` (and `note` with its topic for notes). The store's id for it, when it has one.
pub async fn memorize(cfg: &Distill, item: &Item, from: &str) -> Result<Option<String>> {
    let mut tags = vec!["kojiro".to_string()];
    if item.kind == "note" {
        tags.push("note".into());
        tags.extend(item.topic.as_deref().map(slug));
    }
    tags.extend(item.tags.iter().map(|t| t.to_lowercase()).filter(|t| t != "kojiro" && t != "note").take(5));
    let m = Memory { title: item.title.clone(), content: format!("{}\n\n{from}", item.content.trim()), kind: item.memory_type.clone(), importance: (f64::from(item.importance.clamp(0., 1.)) * 100.).round() / 100., tags };
    cfg.store().add(&m).await
}

/// Rewrites a memory.
pub async fn update(cfg: &Distill, id: &str, title: &str, content: &str, from: &str) -> Result<()> {
    cfg.store().update(id, title, &format!("{}\n\n{from}", content.trim())).await
}

/// Removes a memory.
pub async fn forget(cfg: &Distill, id: &str) -> Result<()> {
    cfg.store().forget(id).await
}

/// A topic as a tag: lowercase, words joined by dashes.
fn slug(topic: &str) -> String {
    topic.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_and_drops_empty_items() {
        let a = "```json\n{\"items\": [{\"kind\": \"memory\", \"title\": \"Oscar pins iceoryx2\", \"content\": \"Pinned to 0.10.0.\", \"type\": \"decision\", \"tags\": [\"ipc\"]}, {\"kind\": \"note\", \"title\": \"\", \"content\": \"x\"}]}\n```";
        let items = parse(a).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].memory_type.as_str(), items[0].importance), ("decision", 0.5));
    }

    #[test]
    fn decisions_fall_back_to_add() {
        assert_eq!(decision(r#"{"op": "update", "target": 2, "title": "t", "content": "c"}"#, 3).unwrap(), Decision::Update(1, "t".into(), "c".into()));
        assert_eq!(decision(r#"{"op": "forget", "target": 1}"#, 1).unwrap(), Decision::Forget(0));
        assert_eq!(decision(r#"{"op": "skip"}"#, 1).unwrap(), Decision::Skip);
        assert_eq!(decision(r#"{"op": "update", "target": 9, "title": "t", "content": "c"}"#, 3).unwrap(), Decision::Add); // no such memory
        assert_eq!(decision(r#"{"op": "update", "target": 1}"#, 3).unwrap(), Decision::Add); // nothing to merge
    }

    #[test]
    fn transcript_starts_two_before_the_new_part() {
        let mut c = Chat::new();
        let mut parent = None;
        for (i, t) in ["a", "b", "c", "d", "e"].iter().enumerate() {
            parent = Some(c.push(parent, if i % 2 == 0 { Role::User } else { Role::Assistant }, (*t).into(), vec![], None));
            c.msgs.last_mut().unwrap().created = i as u64 * 10;
        }
        let t = transcript(&c, 25); // "d" (30) and "e" (40) are new
        assert!(t.contains("\nb") && t.contains("\nc") && t.contains("\nd") && !t.contains("\na\n"));
    }
}
