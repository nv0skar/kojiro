//! Peer-to-peer sync between kojiro kernels: a Mac and the iPhone app's in-process kernel, two
//! Macs. Each chat is mirrored into a [Loro](https://loro.dev) document; kernels exchange the
//! operations the other hasn't seen (by version vector), merge them, and write the result back
//! to their own database. There's no server in the middle: whichever kernel listens
//! (`kojiro sync serve`) is only the one the others dial. Modelled on siyuan-sync's engine.
//!
//! # Data model
//!
//! One document per chat, `<data>/peers/chats/<id>.loro`:
//! - map `chat`: `title`, `folder`, `pinned`, `source`, `distill` (−1 unset, 0, 1), `updated`,
//!   `head`, `deleted`. Each is a last-writer-wins register (Loro's map semantics: the causally
//!   later write wins, ties broken by peer).
//! - map `msgs`: message id → the message as JSON (`parent`, `role`, `text`, `files`, `reply_to`,
//!   `created`, `thought`, `trace`). Messages are append-mostly and keyed by their uuid, so two
//!   kernels adding replies concurrently add siblings (branches), never conflicts; an edited
//!   message is last-writer-wins as a whole.
//! - map `gone`: message id → true, the tombstones of pruned messages.
//!
//! Attachments travel as file names (`<uuid>-name`, already unique): after a merge each kernel
//! asks the other for the files it lacks, and stores them in its own `files/` folder. The chat's
//! working folder (`cwd`) is a path on one machine and stays local. Vectors, document pages and
//! the distiller's knowledge aren't synced: each kernel recomputes its own.
//!
//! # Safety
//!
//! - The database stays the kernel's source of truth; the documents only mirror it. Local
//!   changes go into the documents before every exchange, and merged documents go back into
//!   the database after it.
//! - Deletions are tombstones (`chat.deleted`, `gone`), and Loro keeps the history: what a merge
//!   replaced is still in the document.
//! - Before this kernel applies a peer's changes for the first time, every chat it has is written
//!   to `peers/backups/` (zstd JSON).
//! - A chat with a reply being written isn't touched until the reply is saved.
//!
//! # Protocol
//!
//! One WebSocket per sync, the secret in `Authorization: Bearer` at the handshake, JSON messages
//! (binary as base64): the client says what it has (`Hello`, version vectors), the server answers
//! with what the client lacks (`Hi`), the client sends what the server lacks (`Push`), then each
//! side sends the attachments the other asked for (`Files`), and the server closes (`Bye`).

use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use futures::{SinkExt, StreamExt};
use loro::{ExportMode, LoroDoc, LoroValue, ValueOrContainer, VersionVector};
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        handshake::server::{ErrorResponse, Request, Response},
        http::{HeaderValue, StatusCode},
        protocol::WebSocketConfig,
    },
};
use uuid::Uuid;

use crate::{
    proto::Meta,
    store::{Attachment, Chat, Msg, Peer, Role, now},
};

/// What the engine needs from a kernel. A trait so that tests run two engines in one process.
pub trait Host: Send + Sync {
    /// Every chat the kernel has (its index).
    fn chats(&self) -> Vec<Meta>;
    /// One chat, as the kernel sees it now (including changes not yet written).
    fn chat(&self, id: Uuid) -> impl Future<Output = Option<Chat>> + Send;
    /// Whether the chat was deleted here.
    fn deleted(&self, id: Uuid) -> impl Future<Output = bool> + Send;
    /// A reply is being written in it: leave it for the next sync.
    fn busy(&self, id: Uuid) -> bool;
    /// Store a merged chat (the kernel's own save: index, events, embeddings queue).
    fn save(&self, chat: Chat);
    fn delete(&self, id: Uuid) -> impl Future<Output = ()> + Send;
    /// Messages a peer pruned: their rows, chunks and queue entries.
    fn drop_msgs(&self, ids: Vec<Uuid>);
    /// Where attachments live.
    fn files(&self) -> PathBuf;
}

/// What changed in the index since the chat was last mirrored.
pub fn fingerprint(m: &Meta) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&m.title, &m.folder, m.pinned, m.updated, m.msgs, m.distill, &m.preview).hash(&mut h);
    h.finish()
}

/// The largest attachment sent to a peer.
const MAX_FILE: u64 = 64 << 20;
/// How long a peer may take to answer one message.
const PATIENCE: Duration = Duration::from_secs(120);

#[derive(Clone, Default, Serialize, Deserialize)]
struct Entry {
    /// The index fingerprint when the chat was last mirrored.
    fp: u64,
    /// The document's version (base64), and the version last written to the database.
    vv: String,
    imported: String,
    /// The chat was deleted, as of the last mirror.
    deleted: bool,
}

/// How the last exchange with a peer went.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Seen {
    ok: Option<u64>,
    error: Option<String>,
    at: u64,
    sent: usize,
    received: usize,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    chats: BTreeMap<Uuid, Entry>,
    peers: BTreeMap<String, Seen>,
    /// The backup before the first merge was taken.
    backed_up: bool,
}

/// The outcome of one exchange.
#[derive(Debug, Default, Clone)]
pub struct Report {
    /// Chats sent to the peer and received from it.
    pub sent: usize,
    pub received: usize,
    /// Chats written to this kernel's database (merged, deleted) and attachments fetched.
    pub applied: usize,
    pub files: usize,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sent {} · received {} · applied {} · files {}", self.sent, self.received, self.applied, self.files)
    }
}

/// The documents, their bookkeeping, and one exchange at a time.
pub struct Engine {
    root: PathBuf,
    peer: u64,
    state: Mutex<State>,
    turn: tokio::sync::Mutex<()>,
}

#[derive(Serialize, Deserialize)]
enum Wire {
    Hello { vvs: BTreeMap<Uuid, String> },
    Hi { vvs: BTreeMap<Uuid, String>, updates: BTreeMap<Uuid, String> },
    Push { updates: BTreeMap<Uuid, String>, want: Vec<String> },
    Files { files: BTreeMap<String, String>, want: Vec<String> },
    Bye,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn vv_of(b64: &str) -> VersionVector {
    B64.decode(b64).ok().and_then(|b| VersionVector::decode(&b).ok()).unwrap_or_default()
}

fn b64_vv(vv: &VersionVector) -> String {
    B64.encode(vv.encode())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn text(m: &loro::LoroMap, key: &str) -> Option<String> {
    match m.get(key)? {
        ValueOrContainer::Value(LoroValue::String(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn int(m: &loro::LoroMap, key: &str) -> Option<i64> {
    match m.get(key)? {
        ValueOrContainer::Value(LoroValue::I64(n)) => Some(n),
        _ => None,
    }
}

fn flag(m: &loro::LoroMap, key: &str) -> bool {
    matches!(m.get(key), Some(ValueOrContainer::Value(LoroValue::Bool(true))))
}

/// Sets `key` unless it already holds `v` (no operation, so no version change, when nothing did).
fn set(m: &loro::LoroMap, key: &str, v: LoroValue) -> Result<()> {
    let same = match m.get(key) {
        Some(ValueOrContainer::Value(old)) => old == v,
        _ => false,
    };
    if !same {
        m.insert(key, v)?;
    }
    Ok(())
}

fn opt(s: &Option<String>) -> LoroValue {
    s.as_ref().map_or(LoroValue::Null, |s| LoroValue::from(s.as_str()))
}

/// A message as stored in a document: attachments by file name.
#[derive(Serialize, Deserialize, PartialEq)]
struct Wired {
    parent: Option<Uuid>,
    role: String,
    text: String,
    files: Vec<(String, String, String)>,
    reply_to: Option<Uuid>,
    created: u64,
    #[serde(default)]
    thought: String,
    #[serde(default)]
    trace: serde_json::Value,
}

fn file_name(a: &Attachment) -> String {
    a.path.file_name().map_or_else(|| a.name.clone(), |n| n.to_string_lossy().into_owned())
}

fn wire_msg(m: &Msg) -> String {
    let trace = if m.steps.is_empty() && m.plan.is_empty() && m.refs.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::json!({"steps": m.steps, "plan": m.plan, "refs": m.refs})
    };
    let w = Wired {
        parent: m.parent,
        role: if m.role == Role::User { "user" } else { "assistant" }.into(),
        text: m.text.clone(),
        files: m.files.iter().map(|a| (file_name(a), a.name.clone(), a.mime.clone())).collect(),
        reply_to: m.reply_to,
        created: m.created,
        thought: m.thought.clone(),
        trace,
    };
    serde_json::to_string(&w).unwrap_or_default()
}

fn unwire_msg(id: Uuid, json: &str, files: &Path) -> Option<Msg> {
    let w: Wired = serde_json::from_str(json).ok()?;
    fn get<T: serde::de::DeserializeOwned + Default>(trace: &serde_json::Value, k: &str) -> T {
        trace.get(k).cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
    }
    Some(Msg {
        id,
        parent: w.parent,
        role: if w.role == "user" { Role::User } else { Role::Assistant },
        text: w.text,
        files: w.files.into_iter().map(|(file, name, mime)| Attachment { name, mime, path: files.join(file) }).collect(),
        reply_to: w.reply_to,
        created: w.created,
        thought: w.thought,
        steps: get(&w.trace, "steps"),
        plan: get(&w.trace, "plan"),
        refs: get(&w.trace, "refs"),
    })
}

/// A file name a peer may ask for or send: one plain component, nothing that climbs out.
fn safe_name(n: &str) -> bool {
    !n.is_empty() && !n.contains(['/', '\\']) && n != "." && n != ".." && !n.starts_with('.')
}

impl Engine {
    /// The engine over `root` (`<data>/peers`), creating it.
    pub fn open(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(root.join("chats"))?;
        let id_file = root.join("peer-id");
        let peer = match std::fs::read_to_string(&id_file).ok().and_then(|s| s.trim().parse::<u64>().ok()) {
            Some(p) => p,
            None => {
                // A stable Loro peer per kernel, so version vectors don't grow a peer per load.
                let p = u64::from_le_bytes(Uuid::new_v4().as_bytes()[..8].try_into()?) >> 1;
                std::fs::write(&id_file, p.to_string())?;
                p
            }
        };
        let state = std::fs::read(root.join("state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Ok(Self { root, peer, state: Mutex::new(state), turn: tokio::sync::Mutex::new(()) })
    }

    fn save_state(&self) -> Result<()> {
        let bytes = serde_json::to_vec(&*lock(&self.state))?;
        write_atomic(&self.root.join("state.json"), &bytes)
    }

    fn doc_path(&self, id: Uuid) -> PathBuf {
        self.root.join("chats").join(format!("{id}.loro"))
    }

    fn load(&self, id: Uuid) -> Result<LoroDoc> {
        let doc = LoroDoc::new();
        if let Ok(bytes) = std::fs::read(self.doc_path(id)) {
            doc.import(&bytes).with_context(|| format!("reading the sync copy of chat {id}"))?;
        }
        doc.set_peer_id(self.peer)?;
        Ok(doc)
    }

    fn store(&self, id: Uuid, doc: &LoroDoc) -> Result<String> {
        doc.commit();
        write_atomic(&self.doc_path(id), &doc.export(ExportMode::Snapshot)?)?;
        Ok(b64_vv(&doc.oplog_vv()))
    }

    /// Mirrors a chat into its document. `known`: the document matched the database after the
    /// last sync, so its messages missing from the chat were pruned here.
    fn export(doc: &LoroDoc, chat: &Chat, known: bool) -> Result<()> {
        let meta = doc.get_map("chat");
        set(&meta, "title", chat.title.as_str().into())?;
        set(&meta, "folder", opt(&chat.folder))?;
        set(&meta, "pinned", chat.pinned.into())?;
        set(&meta, "source", opt(&chat.source))?;
        set(&meta, "distill", LoroValue::I64(chat.distill.map_or(-1, i64::from)))?;
        set(&meta, "updated", LoroValue::I64(chat.updated as i64))?;
        set(&meta, "head", opt(&chat.head.map(|h| h.to_string())))?;
        set(&meta, "deleted", false.into())?;
        let (msgs, gone) = (doc.get_map("msgs"), doc.get_map("gone"));
        for m in &chat.msgs {
            set(&msgs, &m.id.to_string(), wire_msg(m).into())?;
        }
        if known {
            let here: std::collections::HashSet<String> = chat.msgs.iter().map(|m| m.id.to_string()).collect();
            for k in msgs.keys().map(|k| k.to_string()).collect::<Vec<_>>() {
                if !here.contains(&k) && !flag(&gone, &k) {
                    gone.insert(&k, true)?;
                }
            }
        }
        Ok(())
    }

    /// The chat a document describes, or `None` when it's deleted (or empty). `local` keeps what
    /// stays on this machine (the working folder).
    fn materialize(id: Uuid, doc: &LoroDoc, local: Option<&Chat>, files: &Path) -> Option<Chat> {
        let meta = doc.get_map("chat");
        if flag(&meta, "deleted") || meta.is_empty() {
            return None;
        }
        let (msgs, gone) = (doc.get_map("msgs"), doc.get_map("gone"));
        let mut list: Vec<Msg> = vec![];
        msgs.for_each(|k, v| {
            if flag(&gone, k) {
                return;
            }
            if let (Ok(mid), ValueOrContainer::Value(LoroValue::String(s))) = (k.parse::<Uuid>(), v)
                && let Some(m) = unwire_msg(mid, &s, files)
            {
                list.push(m);
            }
        });
        // Chronological; within one second (`created` is in seconds) a parent before its replies.
        let parents: HashMap<Uuid, Option<Uuid>> = list.iter().map(|m| (m.id, m.parent)).collect();
        let depth = |mut id: Uuid| {
            let mut d = 0usize;
            while let Some(Some(p)) = parents.get(&id) {
                (id, d) = (*p, d + 1);
                if d > parents.len() {
                    break; // a cycle can't come from kojiro, but never loop on one
                }
            }
            d
        };
        let mut keyed: Vec<(u64, usize, Uuid, Msg)> = list.into_iter().map(|m| (m.created, depth(m.id), m.id, m)).collect();
        keyed.sort_by_key(|(c, d, id, _)| (*c, *d, *id));
        let list: Vec<Msg> = keyed.into_iter().map(|(.., m)| m).collect();
        Some(Chat {
            id,
            title: text(&meta, "title").unwrap_or_default(),
            folder: text(&meta, "folder"),
            pinned: flag(&meta, "pinned"),
            updated: int(&meta, "updated").unwrap_or(0).max(0) as u64,
            head: text(&meta, "head").and_then(|h| h.parse().ok()).filter(|h| list.iter().any(|m| m.id == *h)).or_else(|| list.last().map(|m| m.id)),
            source: text(&meta, "source"),
            distill: match int(&meta, "distill") {
                Some(0) => Some(false),
                Some(1) => Some(true),
                _ => None,
            },
            cwd: local.and_then(|c| c.cwd.clone()),
            msgs: list,
        })
    }

    fn same(a: &Chat, b: &Chat) -> bool {
        serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
    }

    /// Writes one chat's merged document back to the kernel, if it changed there.
    async fn import<H: Host>(&self, host: &H, id: Uuid, index: &HashMap<Uuid, u64>) -> Result<bool> {
        let doc = self.load(id)?;
        let vv = b64_vv(&doc.oplog_vv());
        let cur = host.chat(id).await;
        let mut applied = false;
        let deleted = match Self::materialize(id, &doc, cur.as_ref(), &host.files()) {
            None => {
                let gone = !doc.get_map("chat").is_empty();
                if gone && cur.is_some() {
                    host.delete(id).await;
                    applied = true;
                }
                gone
            }
            Some(c) => {
                if cur.as_ref().is_none_or(|cur| !Self::same(cur, &c)) {
                    if let Some(cur) = &cur {
                        let pruned: Vec<Uuid> = cur.msgs.iter().filter(|m| !c.msgs.iter().any(|n| n.id == m.id)).map(|m| m.id).collect();
                        if !pruned.is_empty() {
                            host.drop_msgs(pruned);
                        }
                    }
                    lock(&self.state).chats.entry(id).or_default().fp = fingerprint(&Meta::of(&c));
                    host.save(c);
                    applied = true;
                }
                false
            }
        };
        let mut st = lock(&self.state);
        let e = st.chats.entry(id).or_default();
        (e.vv, e.imported, e.deleted) = (vv.clone(), vv, deleted);
        if !applied && let Some(fp) = index.get(&id) {
            e.fp = *fp;
        }
        Ok(applied)
    }

    /// Brings the documents up to date with the kernel: what changed here since the last sync.
    async fn prepare<H: Host>(&self, host: &H) -> Result<usize> {
        // Merges not yet written back (a chat was busy) go first: exporting over them would read
        // their messages as pruned here.
        self.finish(host).await?;
        let index = host.chats();
        let mut exported = 0;
        for m in &index {
            let fp = fingerprint(m);
            let entry = lock(&self.state).chats.get(&m.id).cloned();
            if entry.as_ref().is_some_and(|e| e.fp == fp && !e.deleted) || host.busy(m.id) {
                continue;
            }
            let Some(chat) = host.chat(m.id).await else { continue };
            let doc = self.load(m.id)?;
            let before = doc.oplog_vv();
            Self::export(&doc, &chat, entry.is_some())?;
            doc.commit();
            let vv = if doc.oplog_vv() != before { exported += 1; self.store(m.id, &doc)? } else { b64_vv(&before) };
            let mut st = lock(&self.state);
            let e = st.chats.entry(m.id).or_default();
            (e.fp, e.vv, e.imported, e.deleted) = (fp, vv.clone(), vv, false);
        }
        // Chats deleted here since the last sync become tombstones.
        let here: std::collections::HashSet<Uuid> = index.iter().map(|m| m.id).collect();
        let missing: Vec<Uuid> = lock(&self.state).chats.iter().filter(|(id, e)| !e.deleted && !here.contains(id)).map(|(id, _)| *id).collect();
        for id in missing {
            if !host.deleted(id).await {
                continue;
            }
            let doc = self.load(id)?;
            doc.get_map("chat").insert("deleted", true)?;
            let vv = self.store(id, &doc)?;
            exported += 1;
            let mut st = lock(&self.state);
            let e = st.chats.entry(id).or_default();
            (e.vv, e.imported, e.deleted) = (vv.clone(), vv, true);
        }
        self.save_state()?;
        Ok(exported)
    }

    /// Writes every merged document not yet in the database back to the kernel.
    async fn finish<H: Host>(&self, host: &H) -> Result<usize> {
        let due: Vec<Uuid> = lock(&self.state).chats.iter().filter(|(_, e)| e.vv != e.imported).map(|(id, _)| *id).collect();
        let index: HashMap<Uuid, u64> = if due.is_empty() { HashMap::new() } else { host.chats().iter().map(|m| (m.id, fingerprint(m))).collect() };
        let mut applied = 0;
        for id in due {
            if host.busy(id) {
                continue;
            }
            applied += self.import(host, id, &index).await? as usize;
        }
        self.save_state()?;
        Ok(applied)
    }

    fn versions(&self) -> BTreeMap<Uuid, String> {
        lock(&self.state).chats.iter().map(|(id, e)| (*id, e.vv.clone())).collect()
    }

    /// The operations of every document the other side lacks, given its versions.
    fn updates_for(&self, theirs: &BTreeMap<Uuid, String>) -> Result<BTreeMap<Uuid, String>> {
        let mine = self.versions();
        let mut out = BTreeMap::new();
        for (id, vv) in mine {
            let (ours, them) = (vv_of(&vv), theirs.get(&id).map(|v| vv_of(v)).unwrap_or_default());
            if matches!(ours.partial_cmp(&them), Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)) {
                continue;
            }
            let doc = self.load(id)?;
            out.insert(id, B64.encode(doc.export(ExportMode::updates(&them))?));
        }
        Ok(out)
    }

    /// Merges a peer's operations into the documents; the ids of those that changed.
    async fn apply<H: Host>(&self, host: &H, updates: &BTreeMap<Uuid, String>) -> Result<Vec<Uuid>> {
        if !updates.is_empty() && !lock(&self.state).backed_up {
            self.backup(host).await?;
        }
        let mut changed = vec![];
        for (id, data) in updates {
            let doc = self.load(*id)?;
            let before = doc.oplog_vv();
            doc.import(&B64.decode(data)?).with_context(|| format!("merging chat {id}"))?;
            if doc.oplog_vv() == before {
                continue;
            }
            let vv = self.store(*id, &doc)?;
            lock(&self.state).chats.entry(*id).or_default().vv = vv;
            changed.push(*id);
        }
        self.save_state()?;
        Ok(changed)
    }

    /// Every chat this kernel has, before the first merge from a peer: `backups/<time>.json.zst`.
    async fn backup<H: Host>(&self, host: &H) -> Result<()> {
        let dir = self.root.join("backups");
        std::fs::create_dir_all(&dir)?;
        let mut chats = vec![];
        for m in host.chats() {
            if let Some(c) = host.chat(m.id).await {
                chats.push(c);
            }
        }
        let json = serde_json::to_vec(&chats)?;
        write_atomic(&dir.join(format!("{}.json.zst", now())), &zstd::encode_all(&json[..], 3)?)?;
        lock(&self.state).backed_up = true;
        Ok(())
    }

    /// Attachments the changed chats reference that aren't here.
    fn wanted(&self, ids: &[Uuid], files: &Path) -> Vec<String> {
        let mut out = vec![];
        for id in ids {
            let Ok(doc) = self.load(*id) else { continue };
            doc.get_map("msgs").for_each(|_, v| {
                if let ValueOrContainer::Value(LoroValue::String(s)) = v
                    && let Ok(w) = serde_json::from_str::<Wired>(&s)
                {
                    for (f, _, _) in w.files {
                        if safe_name(&f) && !files.join(&f).exists() && !out.contains(&f) {
                            out.push(f);
                        }
                    }
                }
            });
        }
        out
    }

    fn read_files(want: &[String], files: &Path) -> BTreeMap<String, String> {
        want.iter()
            .filter(|f| safe_name(f))
            .filter_map(|f| {
                let p = files.join(f);
                let ok = p.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE);
                ok.then(|| std::fs::read(&p).ok()).flatten().map(|b| (f.clone(), B64.encode(b)))
            })
            .collect()
    }

    fn write_files(got: &BTreeMap<String, String>, files: &Path) -> Result<usize> {
        std::fs::create_dir_all(files)?;
        let mut n = 0;
        for (f, data) in got {
            let p = files.join(f);
            if safe_name(f) && !p.exists() {
                write_atomic(&p, &B64.decode(data)?)?;
                n += 1;
            }
        }
        Ok(n)
    }

    fn note(&self, peer: &str, r: &Result<Report>) {
        let mut st = lock(&self.state);
        let s = st.peers.entry(peer.to_string()).or_default();
        s.at = now();
        match r {
            Ok(r) => (s.ok, s.error, s.sent, s.received) = (Some(now()), None, r.sent, r.received),
            Err(e) => s.error = Some(format!("{e:#}")),
        }
        drop(st);
        self.save_state().ok();
    }

    /// Syncs with one peer (this side dials).
    pub async fn sync_with<H: Host>(&self, host: &H, peer: &Peer) -> Result<Report> {
        let r = async {
            let _turn = self.turn.lock().await;
            self.prepare(host).await?;
            let mut req = peer.url.as_str().into_client_request().with_context(|| format!("{} isn't a ws:// or wss:// address", peer.url))?;
            let secret = peer.secret();
            if !secret.is_empty() {
                req.headers_mut().insert("Authorization", HeaderValue::from_str(&format!("Bearer {secret}"))?);
            }
            let (mut ws, _) = tokio::time::timeout(PATIENCE, tokio_tungstenite::connect_async_with_config(req, Some(config()), false))
                .await
                .context("connecting timed out")?
                .with_context(|| format!("connecting to {}", peer.url))?;
            send(&mut ws, &Wire::Hello { vvs: self.versions() }).await?;
            let Wire::Hi { vvs, updates } = recv(&mut ws).await? else { bail!("{} answered out of turn", peer.name) };
            let changed = self.apply(host, &updates).await?;
            let push = self.updates_for(&vvs)?;
            let mut report = Report { sent: push.len(), received: changed.len(), ..Default::default() };
            send(&mut ws, &Wire::Push { updates: push, want: self.wanted(&changed, &host.files()) }).await?;
            let Wire::Files { files, want } = recv(&mut ws).await? else { bail!("{} answered out of turn", peer.name) };
            report.files = Self::write_files(&files, &host.files())?;
            send(&mut ws, &Wire::Files { files: Self::read_files(&want, &host.files()), want: vec![] }).await?;
            let Wire::Bye = recv(&mut ws).await? else { bail!("{} answered out of turn", peer.name) };
            ws.close(None).await.ok();
            report.applied = self.finish(host).await?;
            Ok(report)
        }
        .await;
        self.note(&peer.name, &r);
        r
    }

    /// Answers one peer that dialled in (already authorized).
    async fn answer<H: Host>(&self, host: &H, mut ws: WebSocketStream<TcpStream>, who: &str) -> Result<Report> {
        let _turn = self.turn.lock().await;
        self.prepare(host).await?;
        let Wire::Hello { vvs } = recv(&mut ws).await? else { bail!("{who} spoke out of turn") };
        let updates = self.updates_for(&vvs)?;
        let mut report = Report { sent: updates.len(), ..Default::default() };
        send(&mut ws, &Wire::Hi { vvs: self.versions(), updates }).await?;
        let Wire::Push { updates, want } = recv(&mut ws).await? else { bail!("{who} spoke out of turn") };
        let changed = self.apply(host, &updates).await?;
        report.received = changed.len();
        send(&mut ws, &Wire::Files { files: Self::read_files(&want, &host.files()), want: self.wanted(&changed, &host.files()) }).await?;
        let Wire::Files { files, .. } = recv(&mut ws).await? else { bail!("{who} spoke out of turn") };
        report.files = Self::write_files(&files, &host.files())?;
        send(&mut ws, &Wire::Bye).await?;
        report.applied = self.finish(host).await?;
        Ok(report)
    }

    /// For `kojiro sync status`: what is mirrored and how each peer's last exchange went.
    pub fn report(&self) -> String {
        let st = lock(&self.state);
        let deleted = st.chats.values().filter(|e| e.deleted).count();
        let pending = st.chats.values().filter(|e| e.vv != e.imported).count();
        let mut out = format!("{} chats mirrored ({deleted} deleted, {pending} waiting to be written)", st.chats.len());
        for (name, s) in &st.peers {
            let ok = s.ok.map_or("never".into(), |t| format!("{}s ago", now().saturating_sub(t)));
            out += &format!("\n{name}: last success {ok} (sent {}, received {})", s.sent, s.received);
            if let Some(e) = &s.error {
                out += &format!("; last error {}s ago: {e}", now().saturating_sub(s.at));
            }
        }
        out
    }
}

fn config() -> WebSocketConfig {
    // A first sync carries every chat; attachments are capped separately.
    WebSocketConfig::default().max_message_size(Some(1 << 30)).max_frame_size(Some(1 << 30))
}

async fn send<S>(ws: &mut WebSocketStream<S>, w: &Wire) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let bytes = zstd::encode_all(&serde_json::to_vec(w)?[..], 3)?;
    ws.send(Message::Binary(bytes.into())).await.context("sending to the peer")
}

async fn recv<S>(ws: &mut WebSocketStream<S>) -> Result<Wire>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        let msg = tokio::time::timeout(PATIENCE, ws.next()).await.context("the peer stopped answering")?;
        match msg {
            Some(Ok(Message::Binary(b))) => return Ok(serde_json::from_slice(&zstd::decode_all(&b[..])?)?),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(_)) | None => bail!("the peer closed the connection"),
            Some(Err(e)) => return Err(e).context("reading from the peer"),
        }
    }
}

/// Constant-time comparison, so the secret can't be guessed byte by byte from timings.
fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Serves peers on `listen` until the task is aborted. Refuses a non-loopback address without a
/// secret: anyone who can reach it would read and write every chat.
pub async fn serve<H: Host + 'static>(engine: Arc<Engine>, host: Arc<H>, listen: String, secret: String) -> Result<()> {
    let addr: std::net::SocketAddr = listen.parse().with_context(|| format!("{listen} isn't an address:port"))?;
    if secret.is_empty() && !addr.ip().is_loopback() {
        bail!("refusing to serve chats on {addr} without a secret: set peers.token (or peers.token_env)");
    }
    let listener = TcpListener::bind(addr).await.with_context(|| format!("listening on {addr}"))?;
    loop {
        let (tcp, from) = listener.accept().await?;
        let (engine, host, secret) = (engine.clone(), host.clone(), secret.clone());
        tokio::spawn(async move {
            let check = |req: &Request, res: Response| -> std::result::Result<Response, ErrorResponse> {
                let bearer = req.headers().get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
                if secret.is_empty() || same_secret(bearer, &secret) {
                    Ok(res)
                } else {
                    let mut e = ErrorResponse::new(Some("wrong secret".into()));
                    *e.status_mut() = StatusCode::UNAUTHORIZED;
                    Err(e)
                }
            };
            let r = async {
                let ws = tokio_tungstenite::accept_hdr_async_with_config(tcp, check, Some(config())).await?;
                engine.answer(&*host, ws, &from.to_string()).await
            }
            .await;
            let name = format!("{} (dialled in)", from.ip());
            engine.note(&name, &r);
            if let Err(e) = r {
                eprintln!("sync: {from}: {e:#}");
            }
        });
    }
}

/// An in-memory kernel for tests (here and the kernel's): chats, deletions, its own files folder.
#[cfg(test)]
pub(crate) mod mem {
    use super::*;
    use std::collections::HashSet;

    /// An in-memory kernel: chats, deletions, its own files folder.
    pub(crate) struct Mem {
        chats: Mutex<HashMap<Uuid, Chat>>,
        gone: Mutex<HashSet<Uuid>>,
        pub(crate) files: PathBuf,
    }

    impl Mem {
        pub(crate) fn new(dir: &Path) -> Arc<Self> {
            std::fs::create_dir_all(dir.join("files")).unwrap();
            Arc::new(Self { chats: Mutex::new(HashMap::new()), gone: Mutex::new(HashSet::new()), files: dir.join("files") })
        }
        pub(crate) fn put(&self, c: Chat) {
            lock(&self.gone).remove(&c.id);
            lock(&self.chats).insert(c.id, c);
        }
        pub(crate) fn get(&self, id: Uuid) -> Option<Chat> {
            lock(&self.chats).get(&id).cloned()
        }
        pub(crate) fn remove(&self, id: Uuid) {
            lock(&self.chats).remove(&id);
            lock(&self.gone).insert(id);
        }
    }

    impl Host for Mem {
        fn chats(&self) -> Vec<Meta> {
            lock(&self.chats).values().map(Meta::of).collect()
        }
        async fn chat(&self, id: Uuid) -> Option<Chat> {
            self.get(id)
        }
        async fn deleted(&self, id: Uuid) -> bool {
            lock(&self.gone).contains(&id)
        }
        fn busy(&self, _: Uuid) -> bool {
            false
        }
        fn save(&self, chat: Chat) {
            self.put(chat)
        }
        async fn delete(&self, id: Uuid) {
            self.remove(id)
        }
        fn drop_msgs(&self, _: Vec<Uuid>) {}
        fn files(&self) -> PathBuf {
            self.files.clone()
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use super::mem::Mem;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kojiro-peer-{name}-{}-{}", std::process::id(), Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    struct Side {
        engine: Arc<Engine>,
        host: Arc<Mem>,
    }

    fn side(name: &str) -> Side {
        let d = scratch(name);
        Side { engine: Arc::new(Engine::open(d.join("peers")).unwrap()), host: Mem::new(&d) }
    }

    /// `b` serves on a free loopback port; returns the peer entry `a` dials.
    async fn serving(b: &Side, secret: &str) -> Peer {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let listen = format!("127.0.0.1:{port}");
        tokio::spawn(serve(b.engine.clone(), b.host.clone(), listen.clone(), secret.into()));
        for _ in 0..50 {
            if TcpStream::connect(&listen).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Peer { name: "b".into(), url: format!("ws://{listen}"), token: secret.into(), token_env: None }
    }

    fn chat(title: &str, texts: &[&str]) -> Chat {
        let mut c = Chat::new();
        c.title = title.into();
        for (i, t) in texts.iter().enumerate() {
            c.push(c.head, if i % 2 == 0 { Role::User } else { Role::Assistant }, t.to_string(), vec![], None);
        }
        c
    }

    fn texts(c: &Chat) -> Vec<String> {
        c.msgs.iter().map(|m| m.text.clone()).collect()
    }

    #[tokio::test]
    async fn chats_meet_in_both_kernels() -> Result<()> {
        let (a, b) = (side("a"), side("b"));
        let peer = serving(&b, "s3cret").await;
        let ca = chat("from a", &["hi", "hello"]);
        let cb = chat("from b", &["question", "answer"]);
        a.host.put(ca.clone());
        b.host.put(cb.clone());
        let r = a.engine.sync_with(&*a.host, &peer).await?;
        assert_eq!((r.sent, r.received), (1, 1), "{r}");
        assert_eq!(texts(&b.host.get(ca.id).unwrap()), ["hi", "hello"]);
        assert_eq!(texts(&a.host.get(cb.id).unwrap()), ["question", "answer"]);
        assert_eq!(b.host.get(ca.id).unwrap().title, "from a");
        // Nothing new: nothing travels.
        let r = a.engine.sync_with(&*a.host, &peer).await?;
        assert_eq!((r.sent, r.received, r.applied), (0, 0, 0), "{r}");
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_replies_become_branches_and_renames_merge() -> Result<()> {
        let (a, b) = (side("a"), side("b"));
        let peer = serving(&b, "k").await;
        let c = chat("shared", &["start"]);
        a.host.put(c.clone());
        a.engine.sync_with(&*a.host, &peer).await?;
        // Both kernels answer the same message while apart; a renames it, b pins it.
        let mut ca = a.host.get(c.id).unwrap();
        ca.push(ca.head, Role::Assistant, "from a".into(), vec![], None);
        ca.title = "renamed on a".into();
        ca.updated += 1;
        a.host.put(ca);
        let mut cb = b.host.get(c.id).unwrap();
        cb.push(cb.head, Role::Assistant, "from b".into(), vec![], None);
        cb.pinned = true;
        cb.updated += 2;
        b.host.put(cb);
        a.engine.sync_with(&*a.host, &peer).await?;
        for host in [&a.host, &b.host] {
            let got = host.get(c.id).unwrap();
            let mut t = texts(&got);
            t.sort();
            assert_eq!(t, ["from a", "from b", "start"]);
            assert_eq!(got.title, "renamed on a");
            assert!(got.pinned);
            // Both replies hang off the first message: two branches, nothing lost.
            assert!(got.msgs.iter().filter(|m| m.parent == Some(c.msgs[0].id)).count() == 2);
        }
        Ok(())
    }

    #[tokio::test]
    async fn deletions_and_prunes_travel_as_tombstones() -> Result<()> {
        let (a, b) = (side("a"), side("b"));
        let peer = serving(&b, "k").await;
        let keep = chat("keep", &["one", "two", "three"]);
        let drop = chat("drop", &["bye"]);
        a.host.put(keep.clone());
        a.host.put(drop.clone());
        a.engine.sync_with(&*a.host, &peer).await?;
        assert!(b.host.get(drop.id).is_some());
        // b deletes one chat and prunes the last message of the other.
        b.host.remove(drop.id);
        let mut k = b.host.get(keep.id).unwrap();
        let last = k.msgs.last().unwrap().id;
        k.msgs.retain(|m| m.id != last);
        k.head = k.msgs.last().map(|m| m.id);
        k.updated += 1;
        b.host.put(k);
        a.engine.sync_with(&*a.host, &peer).await?;
        assert!(a.host.get(drop.id).is_none(), "the deletion reached a");
        assert_eq!(texts(&a.host.get(keep.id).unwrap()), ["one", "two"]);
        // A later edit on a doesn't bring the pruned message back.
        let mut k = a.host.get(keep.id).unwrap();
        k.title = "kept".into();
        a.host.put(k);
        a.engine.sync_with(&*a.host, &peer).await?;
        assert_eq!(texts(&b.host.get(keep.id).unwrap()), ["one", "two"]);
        assert_eq!(b.host.get(keep.id).unwrap().title, "kept");
        Ok(())
    }

    #[tokio::test]
    async fn attachments_follow_their_messages() -> Result<()> {
        let (a, b) = (side("a"), side("b"));
        let peer = serving(&b, "k").await;
        let name = format!("{}-plot.png", Uuid::new_v4());
        std::fs::write(a.host.files.join(&name), b"\x89PNG fake")?;
        let mut c = chat("with a file", &[]);
        let file = Attachment { name: "plot.png".into(), mime: "image/png".into(), path: a.host.files.join(&name) };
        c.push(None, Role::User, "look".into(), vec![file], None);
        a.host.put(c.clone());
        let r = a.engine.sync_with(&*a.host, &peer).await?;
        assert_eq!(std::fs::read(b.host.files.join(&name))?, b"\x89PNG fake", "{r}");
        let got = b.host.get(c.id).unwrap();
        assert_eq!(got.msgs[0].files[0].path, b.host.files.join(&name), "paths point into b's own folder");
        Ok(())
    }

    #[tokio::test]
    async fn a_wrong_secret_is_refused() {
        let (a, b) = (side("a"), side("b"));
        let mut peer = serving(&b, "right").await;
        peer.token = "wrong".into();
        a.host.put(chat("private", &["x"]));
        assert!(a.engine.sync_with(&*a.host, &peer).await.is_err());
        assert!(b.host.chats().is_empty());
    }

    #[tokio::test]
    async fn the_first_merge_backs_up_what_was_here() -> Result<()> {
        let (a, b) = (side("a"), side("b"));
        let peer = serving(&b, "k").await;
        a.host.put(chat("mine", &["x"]));
        b.host.put(chat("theirs", &["y"]));
        a.engine.sync_with(&*a.host, &peer).await?;
        let backups: Vec<_> = std::fs::read_dir(a.engine.root.join("backups"))?.flatten().collect();
        assert_eq!(backups.len(), 1);
        let chats: Vec<Chat> = serde_json::from_slice(&zstd::decode_all(&std::fs::read(backups[0].path())?[..])?)?;
        assert_eq!(chats[0].title, "mine");
        Ok(())
    }

    #[test]
    fn peer_file_names_cannot_climb_out() {
        assert!(safe_name("0b4c-plot.png"));
        for bad in ["../etc/passwd", "a/b", "..", ".hidden", "", "a\\b"] {
            assert!(!safe_name(bad), "{bad}");
        }
    }
}
