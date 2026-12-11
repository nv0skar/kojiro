//! Import/export. Markdown matches ~/ai/knowledge/chats (front matter + `## User` / `## Assistant`
//! sections, one linear thread); JSON is lossless (every branch, attachments by path).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use jiff::Timestamp;
use uuid::Uuid;

use crate::store::{Chat, Role};

fn iso(secs: u64) -> String {
    Timestamp::from_second(secs as i64).map_or_else(|_| String::new(), |t| t.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

fn secs(s: &str) -> Option<u64> {
    s.trim().parse::<Timestamp>().ok().map(|t| t.as_second().max(0) as u64)
}

fn slug(title: &str) -> String {
    let s: String = title.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    s.split('-').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-").chars().take(30).collect()
}

/// Current branch of `chat` in the knowledge-base Markdown format.
pub fn to_markdown(chat: &Chat) -> String {
    let created = chat.msgs.iter().map(|m| m.created).min().unwrap_or(chat.updated);
    let mut out = format!(
        "---\ntitle: {:?}\nid: {}\ncreated: {}\nupdated: {}\npinned: {}\n---\n\n# {}\n",
        chat.title, chat.id, iso(created), iso(chat.updated), chat.pinned, chat.title
    );
    for m in chat.thread() {
        out += if m.role == Role::User { "\n## User\n\n" } else { "\n## Assistant\n\n" };
        for f in &m.files {
            out += &format!("> Attachment: {}\n\n", f.name);
        }
        out += m.text.trim();
        out += "\n\n";
    }
    out
}

/// Parses one knowledge-base Markdown chat into a linear thread.
pub fn from_markdown(src: &str) -> Option<Chat> {
    let rest = src.strip_prefix("---\n")?;
    let (front, body) = rest.split_once("\n---\n")?;
    let field = |k: &str| front.lines().find_map(|l| l.strip_prefix(&format!("{k}:")).map(str::trim));
    let mut chat = Chat::new();
    chat.title = field("title").map(|t| t.trim_matches('"').replace("\\\"", "\"")).unwrap_or_default();
    if let Some(id) = field("id").and_then(|i| i.parse::<Uuid>().ok()) {
        chat.id = id;
    }
    chat.pinned = field("pinned") == Some("true");
    let (created, updated) = (field("created").and_then(secs), field("updated").and_then(secs));
    // Split strictly on the section markers; `##` headings inside answers stay content.
    let mut turns: Vec<(Role, String)> = vec![];
    for line in body.lines() {
        match line.trim_end() {
            "## User" => turns.push((Role::User, String::new())),
            "## Assistant" => turns.push((Role::Assistant, String::new())),
            l => {
                if let Some((_, t)) = turns.last_mut() {
                    t.push_str(l);
                    t.push('\n');
                }
            }
        }
    }
    // No `id`: derive one from title + first message, so re-importing the same file yields the
    // same chat and message ids (merge instead of duplicating messages).
    if field("id").and_then(|i| i.parse::<Uuid>().ok()).is_none() {
        let first = turns.first().map(|(_, t)| t.trim()).unwrap_or_default();
        chat.id = Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("kojiro-md\n{}\n{first}", chat.title).as_bytes());
    }
    let n = turns.len().max(1) as u64;
    let (t0, t1) = (created.unwrap_or(0), updated.or(created).unwrap_or(0));
    for (i, (role, text)) in turns.into_iter().enumerate() {
        let text = text.trim().to_string();
        let mid = stable_msg_id(chat.id, i, role, &text);
        let id = chat.push_with_id(mid, chat.head, role, text, vec![], None);
        // Spread timestamps across the conversation so ordering survives.
        if let Some(m) = chat.msgs.iter_mut().find(|m| m.id == id) {
            m.created = t0 + (t1.saturating_sub(t0)) * i as u64 / n;
        }
    }
    chat.updated = t1;
    (!chat.msgs.is_empty()).then_some(chat)
}

pub fn file_name(chat: &Chat) -> String {
    let date = Timestamp::from_second(chat.updated as i64).map_or_else(|_| "0000-00-00".into(), |t| t.strftime("%Y-%m-%d").to_string());
    format!("{date}_{}_{}.md", slug(&chat.title), &chat.id.to_string()[..8])
}

/// Message id that is the same every time the same message of the same chat is imported, so
/// re-imports merge instead of duplicating.
pub fn stable_msg_id(chat: Uuid, index: usize, role: Role, text: &str) -> Uuid {
    let tag = if role == Role::User { "u" } else { "a" };
    Uuid::new_v5(&chat, format!("{index}:{tag}:{text}").as_bytes())
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MergeStats {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
}

impl std::fmt::Display for MergeStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} new · {} updated · {} unchanged", self.added, self.updated, self.unchanged)
    }
}

/// Fingerprint for chats imported without a matching id: same title and same first message.
fn fingerprint(c: &Chat) -> (String, String) {
    let first = c.thread().into_iter().next().map(|m| m.text.trim().to_string()).unwrap_or_default();
    (c.title.trim().to_lowercase(), first)
}

/// Merge `incoming` into `existing`, returning the chats that changed (to be saved) and stats.
///
/// - Same id, or same title + first message: messages are unioned by id (nothing is lost, new
///   messages are added); title / folder / pinned / head follow whichever side is newer.
/// - Otherwise the chat is new.
pub fn merge(existing: &[Chat], incoming: Vec<Chat>) -> (Vec<Chat>, MergeStats) {
    let mut st = MergeStats::default();
    let mut out: Vec<Chat> = vec![];
    for inc in incoming {
        let base = existing
            .iter()
            .chain(out.iter())
            .find(|c| c.id == inc.id)
            .or_else(|| existing.iter().find(|c| fingerprint(c) == fingerprint(&inc)))
            .cloned();
        let Some(mut cur) = base else {
            st.added += 1;
            out.retain(|c| c.id != inc.id);
            out.push(inc);
            continue;
        };
        let before = (cur.msgs.len(), cur.title.clone(), cur.folder.clone(), cur.pinned, cur.head);
        let known: std::collections::HashSet<Uuid> = cur.msgs.iter().map(|m| m.id).collect();
        cur.msgs.extend(inc.msgs.iter().filter(|m| !known.contains(&m.id)).cloned());
        if inc.updated > cur.updated {
            (cur.title, cur.folder, cur.pinned, cur.updated) = (inc.title.clone(), inc.folder.clone(), inc.pinned, inc.updated);
            if inc.head.is_some() {
                cur.head = inc.head;
            }
        }
        cur.msgs.sort_by_key(|m| m.created);
        if (cur.msgs.len(), cur.title.clone(), cur.folder.clone(), cur.pinned, cur.head) == before {
            st.unchanged += 1;
        } else {
            st.updated += 1;
            out.retain(|c| c.id != cur.id);
            out.push(cur);
        }
    }
    (out, st)
}

/// Writes each chat as `<dir>/<date>_<slug>_<id8>.md`. Returns how many were written.
pub fn export_markdown(chats: &[Chat], dir: &Path) -> Result<usize> {
    std::fs::create_dir_all(dir)?;
    for c in chats {
        std::fs::write(dir.join(file_name(c)), to_markdown(c))?;
    }
    Ok(chats.len())
}

/// One JSON file with every chat, every branch.
pub fn export_json(chats: &[Chat], file: &Path) -> Result<()> {
    Ok(std::fs::write(file, serde_json::to_vec_pretty(chats)?)?)
}

/// Accepts `.md` files, `.json` (kojiro export: one chat or a list), or directories of them.
pub fn import(paths: &[PathBuf]) -> Result<Vec<Chat>> {
    let mut out = vec![];
    let mut stack: Vec<PathBuf> = paths.to_vec();
    while let Some(p) = stack.pop() {
        if p.is_dir() {
            // Skip hidden dirs (.git, .box, …) when walking an archive.
            stack.extend(std::fs::read_dir(&p)?.flatten().map(|e| e.path()).filter(|q| !q.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))));
            continue;
        }
        match p.extension().and_then(|e| e.to_str()) {
            Some("md") => out.extend(from_markdown(&std::fs::read_to_string(&p)?)),
            Some("json") => {
                let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p)?).with_context(|| p.display().to_string())?;
                match v {
                    serde_json::Value::Array(_) => out.extend(serde_json::from_value::<Vec<Chat>>(v)?),
                    _ => out.push(serde_json::from_value::<Chat>(v)?),
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn knowledge_roundtrip() {
        let src = "---\ntitle: \"hi\"\nid: 0abdf82c-a6a3-4b1a-b89b-5cacd2db72b9\ncreated: 2025-02-04T13:06:58.593Z\nupdated: 2025-02-04T13:12:32.401Z\npinned: true\n---\n\n# hi\n\n## User\n\nhi\n\n## Assistant\n\n## Heading inside\n\nHello!\n";
        let c = super::from_markdown(src).unwrap();
        assert_eq!((c.title.as_str(), c.pinned, c.thread().len()), ("hi", true, 2));
        assert!(c.thread()[1].text.starts_with("## Heading inside"));
        let back = super::from_markdown(&super::to_markdown(&c)).unwrap();
        assert_eq!(back.thread().iter().map(|m| &m.text).collect::<Vec<_>>(), c.thread().iter().map(|m| &m.text).collect::<Vec<_>>());
    }

    #[test]
    fn whole_archive_parses() {
        let dir = dirs::home_dir().unwrap().join("ai/knowledge/chats");
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        let paths: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "md")).collect();
        let chats = super::import(&[dir]).unwrap();
        println!("parsed {}/{} chats", chats.len(), paths.len());
        // Files without front matter are context summaries, not chats; they are skipped.
        let with_fm = paths.iter().filter(|p| std::fs::read_to_string(p).is_ok_and(|s| s.starts_with("---\n"))).count();
        assert_eq!(chats.len(), with_fm);
    }
}

#[cfg(test)]
#[test]
fn md_without_id_reimports_cleanly() {
    let src = "---\ntitle: \"t\"\n---\n\n# t\n\n## User\n\nhi\n\n## Assistant\n\nhello\n";
    let (a, b) = (from_markdown(src).unwrap(), from_markdown(src).unwrap());
    assert_eq!(a.id, b.id);
    let (changed, st) = merge(&[a], vec![b]);
    assert!(changed.is_empty(), "{st}");
}
