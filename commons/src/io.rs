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
/// A Markdown file that isn't a chat in kojiro's format (no front matter, or no `## User` /
/// `## Assistant` sections): the whole file becomes one assistant message. Title: front matter
/// `title`, else the first `# ` heading, else the file name. The id comes from the path, so
/// importing the file again updates that chat instead of adding another.
pub fn as_answer(path: &Path, src: &str) -> Chat {
    let (front, body) = match src.strip_prefix("---\n").and_then(|r| r.split_once("\n---\n")) {
        Some((f, b)) => (Some(f), b),
        None => (None, src),
    };
    let title = front
        .and_then(|f| f.lines().find_map(|l| l.strip_prefix("title:")).map(|t| t.trim().trim_matches('"').to_string()))
        .or_else(|| body.lines().find_map(|l| l.strip_prefix("# ")).map(|t| t.trim().to_string()))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| path.file_stem().map_or("Note".into(), |s| s.to_string_lossy().into_owned()));
    let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let mut chat = Chat::new();
    chat.id = Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("kojiro-md-file\n{}", path.display()).as_bytes());
    chat.title = title.chars().take(80).collect();
    let text = body.trim().to_string();
    let mid = stable_msg_id(chat.id, 0, Role::Assistant, &text);
    chat.push_with_id(mid, None, Role::Assistant, text, vec![], None);
    chat.msgs[0].created = mtime;
    chat.updated = mtime;
    chat
}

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
///   messages are added, a message's text grows to the longer version); title / folder /
///   pinned / head follow whichever side is newer.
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
        let known: std::collections::HashMap<Uuid, usize> = cur.msgs.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
        // A known message whose text grew (a reply still streaming when it was first scanned)
        // takes the longer text; a shorter one (an older export) never truncates it.
        let mut grew = false;
        for m in &inc.msgs {
            match known.get(&m.id) {
                Some(&i) if m.text.len() > cur.msgs[i].text.len() => {
                    cur.msgs[i].text = m.text.clone();
                    grew = true;
                }
                Some(_) => {}
                None => cur.msgs.push(m.clone()),
            }
        }
        if inc.updated > cur.updated {
            (cur.title, cur.folder, cur.pinned, cur.updated) = (inc.title.clone(), inc.folder.clone(), inc.pinned, inc.updated);
            if inc.head.is_some() {
                cur.head = inc.head;
            }
        }
        // The conversation went on along the branch shown here: follow it, whatever the clocks
        // say (records written within one second share a timestamp).
        if let Some(h) = inc.head
            && cur.head != Some(h)
            && std::iter::successors(cur.get(h), |m| m.parent.and_then(|p| cur.get(p))).any(|m| cur.head.is_none_or(|ch| m.id == ch))
        {
            cur.head = Some(h);
        }
        cur.msgs.sort_by_key(|m| m.created);
        if !grew && (cur.msgs.len(), cur.title.clone(), cur.folder.clone(), cur.pinned, cur.head) == before {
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
            Some("md") => {
                let src = std::fs::read_to_string(&p)?;
                if !src.trim().is_empty() {
                    out.push(from_markdown(&src).unwrap_or_else(|| as_answer(&p, &src)));
                }
            }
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

/// Math in the notation Markdown renderers understand: `\\( \\)` → `$ $`, `\\[ \\]` → `$$ $$`,
/// and `$ x^2 $` tightened to `$x^2$` (a padded `$` doesn't open math in CommonMark) when what's
/// inside looks like TeX, so prices (`$5 and $6`) stay text. Fenced code is left alone.
pub fn dollar_math(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut fenced = false;
    for line in md.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if fenced || line.trim_start().starts_with("```") {
            out.push_str(line);
            continue;
        }
        out.push_str(&tighten(&delimiters(line)));
    }
    out
}

/// `\\[ \\]` → `$$`, `\\( \\)` → `$`, unless the backslash is itself escaped: `\\\\[4pt]` is a
/// TeX row break with spacing, not a delimiter.
fn delimiters(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut slashes = 0; // backslashes just before this character
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && slashes % 2 == 0
            && let Some(&d) = chars.peek()
            && matches!(d, '[' | ']' | '(' | ')')
        {
            chars.next();
            out.push_str(if matches!(d, '[' | ']') { "$$" } else { "$" });
            slashes = 0;
            continue;
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    out
}

/// `$ … $` on one line → `$…$` when the inside has `\\`, `^`, `_` or `{`.
fn tighten(line: &str) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some(i) = rest.find('$') {
        // `$$` is display math: copy it as is.
        if rest[i..].starts_with("$$") {
            out.push_str(&rest[..i + 2]);
            rest = &rest[i + 2..];
            continue;
        }
        let Some(j) = rest[i + 1..].find('$').map(|j| i + 1 + j) else { break };
        let inner = &rest[i + 1..j];
        out.push_str(&rest[..i]);
        if inner.trim() != inner && !inner.trim().is_empty() && inner.contains(['\\', '^', '_', '{']) {
            out.push('$');
            out.push_str(inner.trim());
            out.push('$');
            rest = &rest[j + 1..];
        } else {
            // Left as written, closing `$` included, so it can't open the next pair.
            out.push_str(&rest[i..=j]);
            rest = &rest[j + 1..];
        }
    }
    out.push_str(rest);
    out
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
        // Every non-empty file becomes a chat: the ones not in chat format (context summaries)
        // as a single answer.
        let non_empty = paths.iter().filter(|p| std::fs::read_to_string(p).is_ok_and(|s| !s.trim().is_empty())).count();
        assert_eq!(chats.len(), non_empty);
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

/// New messages after the shown head move the head forward, even with equal timestamps.
#[test]
fn merge_follows_the_branch() {
    let mut a = Chat::new();
    let u = a.push(None, crate::store::Role::User, "q".into(), vec![], None);
    let r = a.push(Some(u), crate::store::Role::Assistant, "a".into(), vec![], None);
    let mut b = a.clone();
    let u2 = b.push(Some(r), crate::store::Role::User, "q2".into(), vec![], None);
    let r2 = b.push(Some(u2), crate::store::Role::Assistant, "a2".into(), vec![], None);
    b.updated = a.updated; // same second
    let (changed, _) = merge(std::slice::from_ref(&a), vec![b]);
    assert_eq!(changed[0].head, Some(r2));
}

/// Markdown that isn't in the chat format is kept whole as an answer, with a stable id.
#[test]
fn foreign_markdown_becomes_an_answer() {
    let d = std::env::temp_dir().join(format!("kojiro-md-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("loose.md"), "# Cónicas\n\nUna cónica es el lugar de ceros de una forma cuadrática.\n").unwrap();
    std::fs::write(d.join("chat.md"), "---\ntitle: \"A chat\"\n---\n\n## User\n\nhi\n\n## Assistant\n\nhello\n").unwrap();
    let mut chats = import(std::slice::from_ref(&d)).unwrap();
    chats.sort_by_key(|c| c.title.clone());
    assert_eq!(chats.iter().map(|c| (c.title.as_str(), c.msgs.len())).collect::<Vec<_>>(), vec![("A chat", 2), ("Cónicas", 1)]);
    let note = &chats[1];
    assert_eq!((note.msgs[0].role, note.msgs[0].text.starts_with("# Cónicas")), (Role::Assistant, true));
    assert_eq!(import(std::slice::from_ref(&d)).unwrap().iter().find(|c| c.title == "Cónicas").unwrap().id, note.id, "same file, same chat");
    std::fs::remove_dir_all(&d).ok();
}

/// A re-scanned reply that grew patches the imported copy; an older, shorter copy never truncates it.
#[test]
fn merge_grows_text() {
    let mut a = Chat::new();
    let u = a.push(None, crate::store::Role::User, "q".into(), vec![], None);
    a.push(Some(u), crate::store::Role::Assistant, "partial".into(), vec![], None);
    let mut b = a.clone();
    b.msgs[1].text = "partial and the rest".into();
    let (changed, st) = merge(std::slice::from_ref(&a), vec![b.clone()]);
    assert_eq!((st.updated, changed[0].msgs[1].text.as_str()), (1, "partial and the rest"));
    let (changed, _) = merge(&[b], vec![a]);
    assert!(changed.is_empty());
}

/// `KOJIRO_DIR=<copy of a kojiro data dir> cargo test -p kojiro-commons verify_archive -- --ignored --nocapture`:
/// which files of `~/ai/knowledge/chats` are already in that database (by id, or by title and
/// first message as `merge` matches them). Reads only.
#[cfg(test)]
#[tokio::test]
#[ignore = "reads a copy of a real database and ~/ai/knowledge/chats"]
async fn verify_archive() {
    let dir = dirs::home_dir().unwrap().join("ai/knowledge/chats");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "md")).collect();
    files.sort();
    let stored = crate::db::load().await.unwrap();
    let ids: std::collections::HashSet<Uuid> = stored.iter().map(|c| c.id).collect();
    let prints: std::collections::HashSet<(String, String)> = stored.iter().map(fingerprint).collect();
    let (mut by_id, mut by_print, mut missing) = (0, 0, vec![]);
    for p in &files {
        let src = std::fs::read_to_string(p).unwrap();
        if src.trim().is_empty() {
            continue;
        }
        let c = from_markdown(&src).unwrap_or_else(|| as_answer(p, &src));
        if ids.contains(&c.id) {
            by_id += 1;
        } else if prints.contains(&fingerprint(&c)) {
            by_print += 1;
        } else {
            missing.push((p.file_name().unwrap().to_string_lossy().into_owned(), from_markdown(&src).is_some()));
        }
    }
    println!("files {} · in kojiro by id {by_id} · by title+first message {by_print} · missing {}", files.len(), missing.len());
    let (chats, notes): (Vec<_>, Vec<_>) = missing.iter().partition(|(_, chat)| *chat);
    println!("missing chats: {}; missing non-chat files (would import as answers): {}", chats.len(), notes.len());
    for (f, _) in missing.iter().take(12) {
        println!("  {f}");
    }
}
