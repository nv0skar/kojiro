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

use std::{
    collections::{BTreeMap, HashMap},
    io::{BufRead, Seek},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

use serde_json::Value;
use uuid::Uuid;

use crate::store::{Chat, Role};

pub const NS: Uuid = Uuid::from_u128(0x6b6f_6a69_726f_5f73_6361_6e5f_6e73_0001);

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

/// The harness a chat was imported from, by its session file: Claude Code, octomind (None for
/// Markdown imports and kojiro's own chats).
pub fn harness_of(source: &str) -> Option<&'static str> {
    if source.contains("/.claude/projects/") {
        Some(Source::ClaudeCode.name())
    } else if source.contains("/octomind/") {
        Some(Source::Octomind.name())
    } else {
        None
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
                    _ => None, // tool_use / tool_result (steps), thinking, images
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n\n"))
        }
        _ => None,
    }
}

/// A Claude Code session file read up to `offset`. Sessions only grow, so a rescan reads just
/// what was appended: the parse state (chat, uuid map) carries over.
#[derive(Clone)]
struct ClaudeSession {
    chat: Chat,
    path: String,
    /// Claude uuid → kept kojiro id; skipped records forward to their parent.
    map: HashMap<String, Option<Uuid>>,
    last: u64,
    offset: u64,
    /// Tool calls seen before the reply they belong to has a message.
    pending: Vec<crate::store::Step>,
}

impl ClaudeSession {
    fn new(path: &Path) -> Self {
        let session = path.file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned());
        let mut chat = Chat::new();
        chat.id = Uuid::new_v5(&NS, format!("claude-code:{session}").as_bytes());
        Self { chat, path: path.to_string_lossy().into_owned(), map: HashMap::new(), last: 0, offset: 0, pending: vec![] }
    }

    /// Reads the complete lines appended since the last read. A line still being written (no
    /// newline yet) is left for the next read.
    fn read(&mut self, path: &Path) -> std::io::Result<()> {
        let mut f = std::fs::File::open(path)?;
        f.seek(std::io::SeekFrom::Start(self.offset))?;
        let mut src = std::io::BufReader::new(f);
        let mut line = String::new();
        loop {
            line.clear();
            let n = src.read_line(&mut line)?;
            if n == 0 || !line.ends_with('\n') {
                return Ok(());
            }
            self.offset += n as u64;
            self.record(&line);
        }
    }

    fn record(&mut self, line: &str) {
        let Ok(d) = serde_json::from_str::<Value>(line) else { return };
        let (Some(t), Some(uuid)) = (d["type"].as_str(), d["uuid"].as_str()) else { return };
        if self.chat.cwd.is_none() {
            self.chat.cwd = d["cwd"].as_str().map(String::from);
        }
        // A kojiro chat continued in Claude Code (`claude::materialize`): its records keep the
        // chat's id and their own, so the session's new turns land in that chat.
        let kojiro = d["kojiroChat"].as_str().and_then(|c| c.parse::<Uuid>().ok());
        if let Some(k) = kojiro
            && self.chat.msgs.is_empty()
        {
            self.chat.id = k;
        }
        let parent = d["parentUuid"].as_str().and_then(|p| self.map.get(p).copied().flatten());
        let role = match t {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => {
                self.map.insert(uuid.into(), parent);
                return;
            }
        };
        if d["isSidechain"].as_bool() != Some(true) {
            self.steps(&d, parent);
        }
        let text = if d["isSidechain"].as_bool() == Some(true) || d["isMeta"].as_bool() == Some(true) { None } else { text_of(&d["message"]["content"]) };
        let Some(text) = text.filter(|t| !t.trim().is_empty() && !t.starts_with("<command-") && !t.starts_with("<local-command")) else {
            self.map.insert(uuid.into(), parent);
            return;
        };
        // Consecutive assistant records of one turn merge into one message.
        if role == Role::Assistant && let Some(p) = parent && let Some(m) = self.chat.msgs.iter_mut().find(|m| m.id == p && m.role == Role::Assistant) {
            m.text.push_str("\n\n");
            m.text.push_str(&text);
            self.map.insert(uuid.into(), Some(p));
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let id = match kojiro {
            Some(_) => uuid.parse().unwrap_or_else(|_| Uuid::new_v5(&self.chat.id, uuid.as_bytes())),
            None => Uuid::new_v5(&self.chat.id, uuid.as_bytes()),
        };
        self.chat.push_with_id(id, parent, role, text, vec![], None);
        let ts = secs(&d["timestamp"]);
        if let Some(m) = self.chat.msgs.last_mut() {
            m.created = ts;
            if m.role == Role::Assistant {
                m.steps = pending;
            } else {
                self.pending = pending; // not a reply: keep them for the next one
            }
        }
        self.last = self.last.max(ts);
        self.map.insert(uuid.into(), Some(id));
    }

    /// `tool_use` blocks become steps of the reply they belong to (held until it has a message);
    /// `tool_result` blocks complete the step they answer.
    fn steps(&mut self, d: &Value, parent: Option<Uuid>) {
        use crate::store::Step;
        let Some(blocks) = d["message"]["content"].as_array() else { return };
        for b in blocks {
            match b["type"].as_str() {
                Some("tool_use") => {
                    let name = b["name"].as_str().unwrap_or("tool");
                    let input = &b["input"];
                    let arg = ["command", "file_path", "pattern", "url", "query", "description", "path"].iter().find_map(|k| input[*k].as_str()).unwrap_or_default();
                    let short: String = arg.lines().next().unwrap_or_default().chars().take(80).collect();
                    let kind = match name {
                        "Bash" | "BashOutput" | "KillShell" => "execute",
                        "Read" | "NotebookRead" => "read",
                        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "edit",
                        "Grep" | "Glob" | "LS" => "search",
                        "WebFetch" | "WebSearch" => "fetch",
                        "Task" | "Agent" => "agent",
                        "TodoWrite" => "think",
                        _ => "other",
                    };
                    let step = Step {
                        id: b["id"].as_str().unwrap_or_default().into(),
                        kind: kind.into(),
                        title: if short.is_empty() { name.into() } else { format!("{name}({short})") },
                        status: "in_progress".into(),
                        input: Step::cut(&input["command"].as_str().map(String::from).unwrap_or_else(|| serde_json::to_string_pretty(input).unwrap_or_default()), Step::INPUT),
                        output: String::new(),
                        path: input["file_path"].as_str().or(input["path"].as_str()).unwrap_or_default().into(),
                        at: 0,
                    };
                    // The reply it belongs to, when it already has a message (its parent chain).
                    match parent.and_then(|p| self.chat.msgs.iter_mut().find(|m| m.id == p && m.role == Role::Assistant)) {
                        Some(m) => {
                            let at = m.text.len();
                            Step::upsert_at(&mut m.steps, step, at)
                        }
                        None => self.pending.push(step),
                    }
                }
                Some("tool_result") => {
                    let id = b["tool_use_id"].as_str().unwrap_or_default();
                    let out = match &b["content"] {
                        Value::String(t) => t.clone(),
                        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
                        _ => String::new(),
                    };
                    let failed = b["is_error"].as_bool() == Some(true);
                    let done = |s: &mut Step| {
                        s.output = Step::cut(out.trim_end(), Step::OUTPUT);
                        s.status = if failed { "failed" } else { "completed" }.into();
                    };
                    if let Some(s) = self.pending.iter_mut().find(|s| s.id == id) {
                        done(s);
                    } else if let Some(s) = self.chat.msgs.iter_mut().rev().flat_map(|m| m.steps.iter_mut()).find(|s| s.id == id) {
                        done(s);
                    }
                }
                _ => {}
            }
        }
    }

    /// The chat so far, with title and head (None until it has a user message and a reply).
    fn session(&self) -> Option<(Chat, HashMap<String, Option<Uuid>>)> {
        let mut chat = self.chat.clone();
        let first = chat.msgs.iter().find(|m| m.role == Role::User)?;
        chat.title = first.text.lines().next().unwrap_or_default().chars().take(60).collect();
        chat.head = chat.msgs.last().map(|m| m.id);
        chat.updated = self.last;
        chat.source = Some(self.path.clone());
        (chat.msgs.len() >= 2).then(|| (chat, self.map.clone()))
    }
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
    let src = std::io::BufReader::new(zstd::Decoder::new(std::fs::File::open(path).ok()?).ok()?);
    let name = path.file_name()?.to_string_lossy().trim_end_matches(".jsonl.zst").to_string();
    let mut chat = Chat::new();
    chat.id = Uuid::new_v5(&NS, format!("octomind:{name}").as_bytes());
    let (mut i, mut last) = (0, 0);
    for line in src.lines().map_while(Result::ok) {
        let Ok(d) = serde_json::from_str::<Value>(&line) else { continue };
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
    chat.source = Some(path.to_string_lossy().into_owned());
    (chat.msgs.len() >= 2).then_some(chat)
}

/// Chats found per source.
pub type Found = Vec<(Source, Vec<Chat>)>;

/// Every conversation found on this machine, per source.
pub fn scan() -> Found {
    scan_full().0
}

/// Like [`scan`], plus the ids of previously separate chats now folded into a fork tree
/// (callers delete those if they were imported before).
pub fn scan_full() -> (Found, Vec<Uuid>) {
    let (found, absorbed, _) = scan_cached();
    (found, absorbed)
}

/// [`scan_full`], or None when no session file was added, changed or removed since the last
/// scan in this process. For periodic rescans: unchanged files are not read again.
pub fn scan_changes() -> Option<(Found, Vec<Uuid>)> {
    let (found, absorbed, changed) = scan_cached();
    changed.then_some((found, absorbed))
}

type Session = (Chat, HashMap<String, Option<Uuid>>);
/// Size and modification time: a file is parsed again only when these change.
type Stamp = (u64, SystemTime);
type Cache<T> = Mutex<BTreeMap<PathBuf, (Stamp, Option<T>)>>;

static CLAUDE: Mutex<BTreeMap<PathBuf, (Stamp, ClaudeSession)>> = Mutex::new(BTreeMap::new());
static OCTOMIND: Cache<Chat> = Mutex::new(BTreeMap::new());

/// Sessions kojiro itself runs through an agent (its chats' turns, forks for commands): their
/// transcripts are kojiro chats already, never harness chats to import. Kept in `own-sessions`
/// in the data folder, one id per line.
pub fn own_session(id: &str) {
    use std::io::Write as _;
    if id.is_empty() || own_sessions().contains(id) {
        return;
    }
    OWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(load_own).insert(id.to_string());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::store::dir().join("own-sessions")) {
        writeln!(f, "{id}").ok();
    }
}

static OWN: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);

fn load_own() -> std::collections::HashSet<String> {
    std::fs::read_to_string(crate::store::dir().join("own-sessions")).unwrap_or_default().lines().map(String::from).collect()
}

fn own_sessions() -> std::collections::HashSet<String> {
    OWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(load_own).clone()
}

/// Whether a Claude Code transcript is one of kojiro's own agent sessions: listed, or in the
/// scratch folders its sandboxed agents run in.
fn is_own(path: &Path, own: &std::collections::HashSet<String>) -> bool {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = path.parent().and_then(Path::file_name).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    own.contains(&stem) || dir.contains("-kojiro-agent-")
}

fn scan_cached() -> (Found, Vec<Uuid>, bool) {
    let [claude, octomind] = roots();
    let own = own_sessions();
    let (sessions, a) = claude_cached(files(claude, true, ".jsonl").into_iter().filter(|p| !is_own(p, &own)).collect());
    let (om, b) = cached(&OCTOMIND, files(octomind, false, ".jsonl.zst"), octomind_session);
    let (cc, absorbed) = fold_forks(sessions);
    (vec![(Source::ClaudeCode, cc), (Source::Octomind, om)], absorbed, a || b)
}

/// The folders the harnesses keep their sessions in: Claude Code, octomind.
pub fn roots() -> [PathBuf; 2] {
    [home().join(".claude/projects"), home().join(".local/share/octomind/sessions")]
}

/// Claude Code sessions through the cache: a grown file is read from where the last read
/// stopped; a new, shrunk or replaced one from the start.
fn claude_cached(paths: Vec<PathBuf>) -> (Vec<Session>, bool) {
    let mut cache = CLAUDE.lock().unwrap_or_else(|e| e.into_inner());
    let before = cache.len();
    let live: std::collections::HashSet<&PathBuf> = paths.iter().collect();
    cache.retain(|p, _| live.contains(p));
    let mut changed = cache.len() != before;
    let mut out = Vec::new();
    for p in paths {
        let Some(stamp) = p.metadata().ok().and_then(|m| Some((m.len(), m.modified().ok()?))) else { continue };
        let fresh = match cache.get(&p) {
            Some((st, _)) if *st == stamp => false,
            Some((_, s)) if stamp.0 >= s.offset => {
                changed = true;
                false
            }
            _ => true,
        };
        if fresh {
            changed = true;
            cache.insert(p.clone(), (stamp, ClaudeSession::new(&p)));
        }
        let (st, s) = cache.get_mut(&p).expect("inserted above");
        if *st != stamp || fresh {
            *st = stamp;
            s.read(&p).ok();
        }
        out.extend(s.session());
    }
    (out, changed)
}

/// Parses each of `paths` through `cache`: only new or modified files are read. Returns the
/// parsed values and whether any file was added, modified or removed since the last call.
fn cached<T: Clone>(cache: &Cache<T>, paths: Vec<PathBuf>, parse: fn(&PathBuf) -> Option<T>) -> (Vec<T>, bool) {
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    let before = cache.len();
    let live: std::collections::HashSet<&PathBuf> = paths.iter().collect();
    cache.retain(|p, _| live.contains(p));
    let mut changed = cache.len() != before;
    let mut out = Vec::new();
    for p in paths {
        let Some(stamp) = p.metadata().ok().and_then(|m| Some((m.len(), m.modified().ok()?))) else { continue };
        let entry = match cache.get(&p) {
            Some(e) if e.0 == stamp => e,
            _ => {
                changed = true;
                let v = parse(&p);
                cache.entry(p).insert_entry((stamp, v)).into_mut()
            }
        };
        out.extend(entry.1.clone());
    }
    (out, changed)
}

#[cfg(test)]
mod tests {
    /// A growing session is read from where the last read stopped; a record still being
    /// written (no newline yet) waits for the next read.
    #[test]
    fn session_reads_appended_lines() {
        use std::io::Write;
        let rec = |uuid: &str, parent: Option<&str>, kind: &str, text: &str| {
            let content = if kind == "user" { serde_json::json!(text) } else { serde_json::json!([{ "type": "text", "text": text }]) };
            format!("{}\n", serde_json::json!({ "type": kind, "uuid": uuid, "parentUuid": parent, "timestamp": "2026-12-23T10:00:00Z", "message": { "content": content } }))
        };
        let path = std::env::temp_dir().join(format!("kojiro-session-{}.jsonl", std::process::id()));
        std::fs::write(&path, rec("u1", None, "user", "why?") + &rec("a1", Some("u1"), "assistant", "because")).unwrap();
        let mut s = super::ClaudeSession::new(&path);
        s.read(&path).unwrap();
        assert_eq!(s.session().unwrap().0.msgs.len(), 2);

        let next = rec("u2", Some("a1"), "user", "and then?");
        let (half, rest) = next.split_at(10);
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(half.as_bytes()).unwrap();
        let at = s.offset;
        s.read(&path).unwrap();
        assert_eq!((s.offset, s.session().unwrap().0.msgs.len()), (at, 2)); // partial line untouched
        f.write_all(rest.as_bytes()).unwrap();
        s.read(&path).unwrap();
        let chat = s.session().unwrap().0;
        assert_eq!(chat.msgs.len(), 3);
        assert_eq!(chat.thread().last().unwrap().text, "and then?");
        std::fs::remove_file(&path).ok();
    }

    /// Files are parsed once per change; unchanged rescans report no change and skip parsing.
    #[test]
    fn cache_reads_only_changes() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static PARSES: AtomicUsize = AtomicUsize::new(0);
        static CACHE: super::Cache<String> = std::sync::Mutex::new(std::collections::BTreeMap::new());
        fn parse(p: &std::path::PathBuf) -> Option<String> {
            PARSES.fetch_add(1, SeqCst);
            std::fs::read_to_string(p).ok()
        }
        let dir = std::env::temp_dir().join(format!("kojiro-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, "one").unwrap();
        std::fs::write(&b, "two").unwrap();
        let run = |paths: Vec<std::path::PathBuf>| super::cached(&CACHE, paths, parse);
        assert_eq!(run(vec![a.clone(), b.clone()]), (vec!["one".into(), "two".into()], true));
        assert!(!run(vec![a.clone(), b.clone()]).1);
        assert_eq!(PARSES.load(SeqCst), 2);
        std::fs::write(&a, "one, longer").unwrap(); // size changes even within one mtime tick
        assert_eq!(run(vec![a.clone(), b.clone()]), (vec!["one, longer".into(), "two".into()], true));
        assert_eq!(PARSES.load(SeqCst), 3);
        assert_eq!(run(vec![a.clone()]), (vec!["one, longer".into()], true)); // b removed
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    #[ignore = "reads this machine's Claude Code / octomind history"]
    fn scan_local() {
        let t = std::time::Instant::now();
        let (all, absorbed) = super::scan_full();
        println!("first scan: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let again = super::scan_changes();
        println!("rescan: {:?}, changed: {}", t.elapsed(), again.is_some());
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


#[cfg(test)]
mod step_tests {
    use super::*;

    /// A Claude Code turn with a tool call: the reply carries the step, completed with its output.
    #[test]
    fn tool_calls_become_steps() {
        let mut s = ClaudeSession::new(Path::new("/tmp/x.jsonl"));
        let lines = [
            r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"run the tests"},"timestamp":"2026-12-01T10:00:00Z","cwd":"/p"}"#,
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}]},"timestamp":"2026-12-01T10:00:01Z"}"#,
            r#"{"type":"user","uuid":"r1","parentUuid":"a1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"test result: ok. 3 passed"}]},"timestamp":"2026-12-01T10:00:02Z"}"#,
            r#"{"type":"assistant","uuid":"a2","parentUuid":"r1","message":{"role":"assistant","content":[{"type":"text","text":"All 3 pass."}]},"timestamp":"2026-12-01T10:00:03Z"}"#,
        ];
        for l in lines {
            s.record(l);
        }
        let (chat, _) = s.session().expect("a user message and a reply");
        let reply = chat.msgs.iter().find(|m| m.role == Role::Assistant).unwrap();
        assert_eq!(reply.text, "All 3 pass.");
        assert_eq!(reply.steps.len(), 1);
        let st = &reply.steps[0];
        assert_eq!((st.kind.as_str(), st.title.as_str(), st.status.as_str()), ("execute", "Bash(cargo test)", "completed"));
        assert_eq!((st.input.as_str(), st.output.as_str()), ("cargo test", "test result: ok. 3 passed"));
        assert_eq!(chat.cwd.as_deref(), Some("/p"));
    }
}
