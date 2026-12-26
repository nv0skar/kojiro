//! Chats in a local Turso database. One row per chat (carrying the head) and one per message.
//! A save writes the chat and all its messages in one transaction; message text is updated
//! in place when it changed (imports patch replies that grew).

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use tokio::sync::{Mutex, OnceCell, mpsc::UnboundedReceiver, oneshot};
use turso::{Builder, Connection, Database};
use uuid::Uuid;

use crate::{
    proto::{Hit, How, Meta, Source},
    store::{Chat, Msg, Role, dir},
};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS chats (id TEXT PRIMARY KEY, title TEXT NOT NULL, folder TEXT, updated INTEGER NOT NULL, head TEXT);
CREATE TABLE IF NOT EXISTS msgs (
    id TEXT PRIMARY KEY, chat TEXT NOT NULL, parent TEXT, role TEXT NOT NULL, text TEXT NOT NULL,
    files TEXT NOT NULL, reply_to TEXT, created INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS msgs_chat ON msgs (chat, created);
-- Semantic search: message chunks as int8 vectors. `len` is the message's byte length when it was
-- embedded; an empty message gets one row without a vector so it isn't queued again.
CREATE TABLE IF NOT EXISTS chunks (
    id TEXT PRIMARY KEY, chat TEXT NOT NULL, msg TEXT NOT NULL, len INTEGER NOT NULL, start INTEGER NOT NULL, embedding BLOB);
CREATE INDEX IF NOT EXISTS chunks_msg ON chunks (msg);
-- Messages waiting for embeddings. Small, so the embedder never scans the messages.
CREATE TABLE IF NOT EXISTS pending (msg TEXT PRIMARY KEY, chat TEXT NOT NULL, created INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS pending_created ON pending (created);
-- Knowledge folders: references and metadata only; page text lives in <data>/docs/<doc>/<page>.md.
-- doc_pages.how: NULL waiting, 'text', 'vision', 'text*' (wanted vision, had none), 'error: …'.
CREATE TABLE IF NOT EXISTS roots (name TEXT PRIMARY KEY, path TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS docs (
    id TEXT PRIMARY KEY, root TEXT NOT NULL, rel TEXT NOT NULL, kind TEXT NOT NULL,
    size INTEGER NOT NULL, mtime INTEGER NOT NULL, pages INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS docs_root ON docs (root);
CREATE TABLE IF NOT EXISTS doc_pages (doc TEXT NOT NULL, page INTEGER NOT NULL, how TEXT, PRIMARY KEY (doc, page));
CREATE TABLE IF NOT EXISTS doc_chunks (id TEXT PRIMARY KEY, doc TEXT NOT NULL, page INTEGER NOT NULL, start INTEGER NOT NULL, embedding BLOB NOT NULL);
CREATE INDEX IF NOT EXISTS doc_chunks_doc ON doc_chunks (doc);
-- The distiller: how far each chat was distilled (its `updated`), and what it produced.
CREATE TABLE IF NOT EXISTS distilled (chat TEXT PRIMARY KEY, upto INTEGER NOT NULL);
-- Deleted chats, so a harness session still on disk isn't imported again.
CREATE TABLE IF NOT EXISTS deleted (id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS knowledge (
    id TEXT PRIMARY KEY, chat TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL, content TEXT NOT NULL,
    memory TEXT, created INTEGER NOT NULL, embedding BLOB NOT NULL);
-- Which chats (or documents) each knowledge item came from: the one that added it, and any that
-- later merged into it. A deleted chat's memories are forgotten only when nothing else holds them.
CREATE TABLE IF NOT EXISTS memory_sources (knowledge TEXT NOT NULL, chat TEXT NOT NULL, PRIMARY KEY (knowledge, chat));
CREATE INDEX IF NOT EXISTS memory_sources_chat ON memory_sources (chat);
-- What the distiller did: add, update, forget, skip, error (`memory` is the Octobrain id).
CREATE TABLE IF NOT EXISTS distill_log (at INTEGER NOT NULL, chat TEXT NOT NULL, op TEXT NOT NULL, memory TEXT, title TEXT NOT NULL, error TEXT);
CREATE INDEX IF NOT EXISTS distill_log_at ON distill_log (at);";

enum Db {
    Local(#[allow(dead_code)] Database),
    Synced(turso::sync::Database),
}

/// One connection, behind a lock: statements and transactions from concurrent tasks never interleave.
static DB: OnceCell<(Db, Mutex<Connection>)> = OnceCell::const_new();

async fn migrate(c: &Connection) -> Result<()> {
    c.execute_batch(SCHEMA).await?;
    // v2: pinned chats.
    let mut cols = c.query("PRAGMA table_info(chats)", ()).await?;
    let mut pinned = false;
    while let Some(r) = cols.next().await? {
        pinned |= r.get::<String>(1)? == "pinned";
    }
    if !pinned {
        c.execute("ALTER TABLE chats ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0", ()).await?;
    }
    // v4: where a harness conversation came from.
    let mut cols = c.query("PRAGMA table_info(chats)", ()).await?;
    let mut source = false;
    while let Some(r) = cols.next().await? {
        source |= r.get::<String>(1)? == "source";
    }
    drop(cols);
    if !source {
        c.execute("ALTER TABLE chats ADD COLUMN source TEXT", ()).await?;
    }
    // v5: a reply's reasoning.
    let mut cols = c.query("PRAGMA table_info(msgs)", ()).await?;
    let mut thought = false;
    while let Some(r) = cols.next().await? {
        thought |= r.get::<String>(1)? == "thought";
    }
    drop(cols);
    if !thought {
        c.execute("ALTER TABLE msgs ADD COLUMN thought TEXT NOT NULL DEFAULT ''", ()).await?;
    }
    // v6: documents are read on demand. `docs.queued`: read its pages (documents indexed before
    // stay queued); `roots.on_demand`: new files of the folder wait until asked for.
    for (table, col, sql) in [
        ("docs", "queued", "ALTER TABLE docs ADD COLUMN queued INTEGER NOT NULL DEFAULT 1"),
        ("roots", "on_demand", "ALTER TABLE roots ADD COLUMN on_demand INTEGER NOT NULL DEFAULT 0"),
        // v8: a chat's working folder (agents start there; Claude Code continues there).
        ("chats", "cwd", "ALTER TABLE chats ADD COLUMN cwd TEXT"),
        // v9: per-chat distillation (NULL: follow the switch, 1: always, 0: never).
        ("chats", "distill", "ALTER TABLE chats ADD COLUMN distill INTEGER"),
        // v10: what the agent did for a reply (its steps and plan), as JSON.
        ("msgs", "trace", "ALTER TABLE msgs ADD COLUMN trace TEXT NOT NULL DEFAULT ''"),
    ] {
        let mut cols = c.query(&format!("PRAGMA table_info({table})"), ()).await?;
        let mut has = false;
        while let Some(r) = cols.next().await? {
            has |= r.get::<String>(1)? == col;
        }
        drop(cols);
        if !has {
            c.execute(sql, ()).await?;
        }
    }
    // v7: knowledge from before sources were recorded came from its own chat.
    c.execute("INSERT OR IGNORE INTO memory_sources (knowledge, chat) SELECT id, chat FROM knowledge", ()).await?;
    // v3: queue every message that has no vectors yet (once: later saves queue their own).
    let mut r = c.query("SELECT (SELECT count(*) FROM chunks) + (SELECT count(*) FROM pending)", ()).await?;
    let started = r.next().await?.is_some_and(|row| row.get::<i64>(0).unwrap_or(0) > 0);
    drop(r);
    if !started {
        c.execute("INSERT OR IGNORE INTO pending (msg, chat, created) SELECT id, chat, created FROM msgs", ()).await?;
    }
    Ok(())
}

/// Local file by default; with `Settings.sync`, an embedded replica of a Turso Cloud database
/// (its own file, so turning sync off falls back to the untouched local db).
async fn conn() -> Result<&'static Mutex<Connection>> {
    let (_, c) = DB
        .get_or_try_init(|| async {
            let local = dir().join("kojiro.db");
            let Some(cfg) = crate::store::Settings::load().sync.filter(|s| !s.url.is_empty()) else {
                let db = Builder::new_local(&local.to_string_lossy()).build().await?;
                let c = db.connect()?;
                migrate(&c).await?;
                return anyhow::Ok((Db::Local(db), Mutex::new(c)));
            };
            let path = dir().join("kojiro-sync.db");
            let fresh = !path.exists();
            let db = turso::sync::Builder::new_remote(&path.to_string_lossy())
                .with_remote_url(cfg.url)
                .with_auth_token(cfg.token)
                .with_client_name("kojiro")
                .bootstrap_if_empty(true)
                .build()
                .await?;
            let mut c = db.connect().await?;
            migrate(&c).await?;
            if fresh && local.exists() {
                // First sync on this device: carry the local chats over (ids are stable, so
                // replicas from other devices merge instead of duplicating).
                let src = Builder::new_local(&local.to_string_lossy()).build().await?.connect()?;
                let tx = c.transaction().await?;
                for chat in read(&src).await? {
                    write(&tx, chat).await?;
                }
                tx.commit().await?;
            }
            anyhow::Ok((Db::Synced(db), Mutex::new(c)))
        })
        .await?;
    Ok(c)
}

/// Sends local writes to Turso Cloud. No-op without sync configured.
async fn push() -> Result<()> {
    if let Some((Db::Synced(db), _)) = DB.get() {
        db.push().await?;
    }
    Ok(())
}

/// Push local writes, then pull remote ones. Ok(true) when remote changes arrived.
/// No-op without sync configured.
pub async fn sync() -> Result<bool> {
    conn().await?;
    let Some((Db::Synced(db), _)) = DB.get() else { return Ok(false) };
    db.push().await?;
    Ok(db.pull().await?)
}

pub fn synced() -> bool {
    matches!(DB.get(), Some((Db::Synced(_), _)))
}

fn id(s: Option<String>) -> Option<Uuid> { s.and_then(|s| s.parse().ok()) }
fn sid(u: Option<Uuid>) -> Option<String> { u.map(|u| u.to_string()) }

/// Every chat with all its messages (first sync of a device, tests). The kernel reads by chat.
pub async fn load() -> Result<Vec<Chat>> {
    read(&*conn().await?.lock().await).await
}

const MSG_COLS: &str = "chat, id, parent, role, text, files, reply_to, created, thought, trace";

/// A reply's steps and plan, stored together in `msgs.trace` (empty: none).
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Trace {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    steps: Vec<crate::store::Step>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    plan: Vec<crate::store::PlanItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    refs: Vec<crate::store::Ref>,
}

/// A row of [`MSG_COLS`].
fn msg(r: &turso::Row) -> Result<Msg> {
    let trace: Trace = serde_json::from_str(&r.get::<String>(9).unwrap_or_default()).unwrap_or_default();
    Ok(Msg {
        id: r.get::<String>(1)?.parse()?,
        parent: id(r.get(2)?),
        role: if r.get::<String>(3)? == "user" { Role::User } else { Role::Assistant },
        text: r.get(4)?,
        files: serde_json::from_str(&r.get::<String>(5)?).unwrap_or_default(),
        reply_to: id(r.get(6)?),
        created: r.get::<i64>(7)? as u64,
        thought: r.get(8)?,
        steps: trace.steps,
        plan: trace.plan,
        refs: trace.refs,
    })
}

/// Every chat without its messages: the kernel's in-memory index.
async fn index(c: &Connection) -> Result<Vec<Meta>> {
    let sql = format!(
        "SELECT c.id, c.title, c.folder, c.updated, c.pinned, (SELECT count(*) FROM msgs WHERE chat = c.id),
         (SELECT substr(text, 1, {}) FROM msgs WHERE id = c.head), c.cwd, c.source IS NOT NULL, c.distill, c.source FROM chats c",
        Meta::PREVIEW
    );
    let (mut out, mut rows) = (Vec::new(), c.query(&sql, ()).await?);
    while let Some(r) = rows.next().await? {
        let via = r.get::<Option<String>>(10)?.as_deref().and_then(crate::scan::harness_of).map(String::from);
        let folder: Option<String> = r.get(2)?;
        out.push(Meta {
            id: r.get::<String>(0)?.parse()?,
            title: r.get(1)?,
            // Imports used to file themselves under their harness's name: that's not a folder.
            folder: folder.filter(|f| Some(f) != via.as_ref()),
            via,
            updated: r.get::<i64>(3)? as u64,
            pinned: r.get::<i64>(4)? != 0,
            msgs: r.get::<i64>(5)? as usize,
            preview: r.get::<Option<String>>(6)?.unwrap_or_default(),
            cwd: r.get(7)?,
            harness: r.get::<i64>(8)? != 0,
            distill: r.get::<Option<i64>>(9)?.map(|v| v != 0),
        });
    }
    Ok(out)
}

async fn get(c: &Connection, chat: Uuid) -> Result<Option<Chat>> {
    let mut rows = c.query("SELECT title, folder, updated, head, pinned, source, cwd, distill FROM chats WHERE id = ?1", [chat.to_string()]).await?;
    let Some(r) = rows.next().await? else { return Ok(None) };
    let mut out = Chat { id: chat, title: r.get(0)?, folder: r.get(1)?, updated: r.get::<i64>(2)? as u64, head: id(r.get(3)?), pinned: r.get::<i64>(4)? != 0, source: r.get(5)?, cwd: r.get(6)?, distill: r.get::<Option<i64>>(7)?.map(|v| v != 0), msgs: vec![] };
    drop(rows);
    let mut rows = c.query(&format!("SELECT {MSG_COLS} FROM msgs WHERE chat = ?1 ORDER BY created"), [chat.to_string()]).await?;
    while let Some(r) = rows.next().await? {
        out.msgs.push(msg(&r)?);
    }
    Ok(Some(out))
}

/// Chats whose title or messages contain `q` (case-insensitive for ASCII, like SQL `LIKE`).
/// Titles first, then up to `limit` messages.
async fn search(c: &Connection, q: &str, limit: usize) -> Result<Vec<Hit>> {
    let pat = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let mut out = Vec::new();
    let mut rows = c.query("SELECT id, title FROM chats WHERE title LIKE ?1 ESCAPE '\\' LIMIT ?2", (pat.clone(), limit as i64)).await?;
    while let Some(r) = rows.next().await? {
        out.push(Hit { source: Source::Chat { chat: r.get::<String>(0)?.parse()?, msg: None }, snippet: r.get(1)?, how: How::Text, score: 0. });
    }
    let mut rows = c.query("SELECT chat, id, text FROM msgs WHERE text LIKE ?1 ESCAPE '\\' ORDER BY created DESC LIMIT ?2", (pat, limit as i64)).await?;
    while let Some(r) = rows.next().await? {
        let text: String = r.get(2)?;
        out.push(Hit { source: Source::Chat { chat: r.get::<String>(0)?.parse()?, msg: Some(r.get::<String>(1)?.parse()?) }, snippet: snippet(&text, q), how: How::Text, score: 0. });
    }
    Ok(out)
}

/// About 120 characters of `text` around the first match of `q`, on one line.
fn snippet(text: &str, q: &str) -> String {
    let at = text.to_lowercase().find(&q.to_lowercase()).map_or(0, |i| text.to_lowercase()[..i].chars().count());
    let start = at.saturating_sub(40);
    let s: String = text.chars().skip(start).take(120).collect();
    format!("{}{}", if start > 0 { "…" } else { "" }, s.split_whitespace().collect::<Vec<_>>().join(" "))
}

async fn read(c: &Connection) -> Result<Vec<Chat>> {
    let mut chats = Vec::new();
    let mut rows = c.query("SELECT id, title, folder, updated, head, pinned, source, cwd, distill FROM chats ORDER BY updated DESC", ()).await?;
    while let Some(r) = rows.next().await? {
        chats.push(Chat {
            id: r.get::<String>(0)?.parse()?,
            title: r.get(1)?,
            folder: r.get(2)?,
            updated: r.get::<i64>(3)? as u64,
            head: id(r.get(4)?),
            pinned: r.get::<i64>(5)? != 0,
            source: r.get(6)?,
            cwd: r.get(7)?,
            distill: r.get::<Option<i64>>(8)?.map(|v| v != 0),
            msgs: Vec::new(),
        });
    }
    let ix: HashMap<Uuid, usize> = chats.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    let mut rows = c.query(&format!("SELECT {MSG_COLS} FROM msgs ORDER BY created"), ()).await?;
    while let Some(r) = rows.next().await? {
        let Some(&i) = ix.get(&r.get::<String>(0)?.parse()?) else { continue };
        chats[i].msgs.push(msg(&r)?);
    }
    Ok(chats)
}

pub async fn save(chat: Chat) -> Result<()> {
    store(chat).await?;
    push().await
}

/// Writes one chat atomically: a crash can't leave `head` pointing at an unwritten message.
async fn store(chat: Chat) -> Result<()> {
    let mut c = conn().await?.lock().await;
    let tx = c.transaction().await?;
    write(&tx, chat).await?;
    Ok(tx.commit().await?)
}

/// Upserts the chat and its messages; call inside a transaction.
async fn write(c: &Connection, chat: Chat) -> Result<()> {
    // Saving it again (an explicit import) brings a deleted chat back.
    c.execute("DELETE FROM deleted WHERE id = ?1", [chat.id.to_string()]).await?;
    c.execute(
        "INSERT OR REPLACE INTO chats (id, title, folder, updated, head, pinned, source, cwd, distill) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        (chat.id.to_string(), chat.title, chat.folder, chat.updated as i64, sid(chat.head), chat.pinned as i64, chat.source, chat.cwd, chat.distill.map(i64::from)),
    )
    .await?;
    for m in chat.msgs {
        let (id, created, len) = (m.id.to_string(), m.created as i64, m.text.len() as i64);
        c.execute(
            "INSERT INTO msgs (id, chat, parent, role, text, files, reply_to, created, thought, trace) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (id) DO UPDATE SET text = excluded.text, files = excluded.files, thought = excluded.thought, trace = excluded.trace
             WHERE text <> excluded.text OR files <> excluded.files OR thought <> excluded.thought OR trace <> excluded.trace",
            (
                m.id.to_string(),
                chat.id.to_string(),
                sid(m.parent),
                if m.role == Role::User { "user" } else { "assistant" },
                m.text,
                serde_json::to_string(&m.files)?,
                sid(m.reply_to),
                m.created as i64,
                m.thought,
                if m.steps.is_empty() && m.plan.is_empty() && m.refs.is_empty() { String::new() } else { serde_json::to_string(&Trace { steps: m.steps, plan: m.plan, refs: m.refs })? },
            ),
        )
        .await?;
        // New or changed text waits for embeddings.
        c.execute(
            "INSERT OR IGNORE INTO pending (msg, chat, created) SELECT ?1, ?2, ?3
             WHERE NOT EXISTS (SELECT 1 FROM chunks WHERE msg = ?1 AND len = ?4)",
            (id.clone(), chat.id.to_string(), created, len),
        )
        .await?;
    }
    Ok(())
}

pub async fn delete(chat: Uuid) -> Result<()> {
    remove(chat).await?;
    push().await
}

async fn remove(chat: Uuid) -> Result<()> {
    let mut c = conn().await?.lock().await;
    let tx = c.transaction().await?;
    for table in ["msgs", "chunks", "pending"] {
        tx.execute(&format!("DELETE FROM {table} WHERE chat = ?1"), [chat.to_string()]).await?;
    }
    tx.execute("DELETE FROM chats WHERE id = ?1", [chat.to_string()]).await?;
    tx.execute("INSERT OR IGNORE INTO deleted (id) VALUES (?1)", [chat.to_string()]).await?;
    // What the distiller kept from it: gone unless another chat also holds it.
    tx.execute("DELETE FROM distilled WHERE chat = ?1", [chat.to_string()]).await?;
    tx.execute("DELETE FROM memory_sources WHERE chat = ?1", [chat.to_string()]).await?;
    tx.execute("DELETE FROM knowledge WHERE chat = ?1 AND id NOT IN (SELECT knowledge FROM memory_sources)", [chat.to_string()]).await?;
    Ok(tx.commit().await?)
}

async fn deleted(c: &Connection, ids: Vec<Uuid>) -> Result<HashSet<Uuid>> {
    let mut out = HashSet::new();
    for id in ids {
        let mut rows = c.query("SELECT 1 FROM deleted WHERE id = ?1", [id.to_string()]).await?;
        if rows.next().await?.is_some() {
            out.insert(id);
        }
    }
    Ok(out)
}

pub type Reply<T> = oneshot::Sender<Result<T>>;

/// A queued operation (see [`writer`]). Reads queue too, so they see every earlier write.
pub enum Op {
    Save(Chat),
    Delete(Uuid),
    /// Messages pruned from a chat: their rows, chunks and queue entries.
    DeleteMsgs(Vec<Uuid>),
    /// Push + pull. Replies whether the remote had changes.
    Sync(Reply<bool>),
    Get(Uuid, Reply<Option<Chat>>),
    Index(Reply<Vec<Meta>>),
    Search(String, usize, Reply<Vec<Hit>>),
    /// Up to n messages waiting for embeddings, newest first: (chat, message, text).
    Pending(usize, Reply<Vec<(Uuid, Uuid, String)>>),
    /// A message's chunks (offset, vector; none for an empty message), replacing its old ones.
    Embedded { chat: Uuid, msg: Uuid, len: usize, chunks: Vec<(usize, Vec<f32>)> },
    /// The chunks nearest a query vector: (chat, message, cosine distance, text around the chunk).
    Nearest(Vec<f32>, usize, Reply<Vec<(Uuid, Uuid, f64, String)>>),
    /// (messages with vectors, messages waiting).
    Progress(Reply<(usize, usize)>),
    /// Chats due for distilling: quiet since, how many, whether the switch is on.
    Due(u64, usize, bool, Reply<Vec<Uuid>>),
    /// How far a chat was distilled (its `updated` then), 0 if never.
    Upto(Uuid, Reply<u64>),
    /// The Octobrain memories deleting this chat would leave without a source.
    Orphans(Uuid, Reply<Vec<String>>),
    /// A line of the distiller's log.
    Logged(LogEntry),
    DistillStats(Reply<DistillStats>),
    /// Every attachment path messages refer to.
    FilePaths(Reply<HashSet<String>>),
    /// Which of these chats were deleted.
    Deleted(Vec<Uuid>, Reply<HashSet<Uuid>>),
    Distilled(Uuid, u64),
    /// What the distiller produced, with its vector for deduplication.
    Learned(Knowledge),
    Roots(Reply<Vec<RootStatus>>),
    /// A knowledge folder: name, path, and whether its files wait until asked for.
    AddRoot(String, String, bool),
    RemoveRoot(String),
    /// Read (or stop reading) a root's documents: one file, a folder in it, or all of it.
    Queue { root: String, path: Option<String>, on: bool },
    /// Read one document (it was opened before being read: `@`, read_page).
    QueueDoc(Uuid),
    /// A knowledge folder's new name: (old, new).
    RenameRoot(String, String),
    /// A root's documents with how far each was read.
    Files(String, Reply<Vec<DocFile>>),
    /// A root's documents: (id, relative path, size, mtime).
    Manifest(String, Reply<Vec<(Uuid, String, u64, u64)>>),
    /// A new or changed document: its pages are (re)queued, old text and vectors dropped.
    DocSet { id: Uuid, root: String, rel: String, kind: String, size: u64, mtime: u64, pages: usize },
    DocGone(Uuid),
    /// The next page waiting to be read (finishing one document before the next).
    NextPage(Reply<Option<PageJob>>),
    PageDone { doc: Uuid, page: usize, how: String, chunks: Vec<(usize, Vec<f32>)> },
    /// Queue again the pages that wanted a vision model and had none (all roots, or one).
    Reread(Option<String>),
    /// Drops what no longer belongs to anything (vectors and queue entries of deleted messages,
    /// pages and vectors of dropped documents, documents of removed roots), then truncates the
    /// WAL. Replies (rows removed, the documents that remain).
    Compact(Reply<(usize, Vec<Uuid>)>),
    /// Documents whose pages have all been read.
    DocsRead(Reply<Vec<ReadDoc>>),
    /// The document chunks nearest a query vector: (doc, page, cosine distance, chunk offset).
    NearestDocs(Vec<f32>, usize, Reply<Vec<(Uuid, usize, f64, usize)>>),
    /// Full paths of documents (missing ones are left out).
    DocPaths(Vec<Uuid>, Reply<Vec<(Uuid, String)>>),
    /// The n closest items kept before, nearest first: (cosine distance, item).
    Nearby(Vec<f32>, usize, Reply<Vec<(f64, Kept)>>),
    /// An item was merged with new knowledge (its memory updated in Octobrain).
    Relearned { id: String, chat: Uuid, title: String, content: String, embedding: Vec<f32> },
    /// An item was contradicted (its memory forgotten in Octobrain).
    Unlearned(String),
}

/// A knowledge folder and how far its reading got.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RootStatus {
    pub name: String,
    pub path: String,
    pub docs: usize,
    pub pages: usize,
    /// Pages read from their text layer, by a vision model, that wanted vision but had none,
    /// that failed, and still waiting.
    pub text: usize,
    pub vision: usize,
    pub wanted: usize,
    pub errors: usize,
    pub waiting: usize,
    /// New files wait until asked for.
    #[serde(default)]
    pub on_demand: bool,
    /// Documents queued for reading (all of them unless the root is on demand).
    #[serde(default)]
    pub queued: usize,
}

/// A document of a knowledge folder, for the file explorers.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DocFile {
    pub id: Uuid,
    /// Path inside the root, `/`-separated.
    pub rel: String,
    pub kind: String,
    pub size: u64,
    pub pages: usize,
    /// Its pages are (to be) read.
    pub queued: bool,
    /// Pages read, and pages that failed.
    pub read: usize,
    pub errors: usize,
}

/// A page to read.
#[derive(Clone, Debug)]
pub struct PageJob {
    pub doc: Uuid,
    pub page: usize,
    pub path: std::path::PathBuf,
    pub kind: String,
}

/// An item kept before.
#[derive(Clone, Debug)]
pub struct Kept {
    pub id: String,
    pub kind: String,
    pub memory: Option<String>,
    pub title: String,
    pub content: String,
}

/// One distilled item as stored.
pub struct Knowledge {
    pub chat: Uuid,
    pub kind: String,
    pub title: String,
    pub content: String,
    /// The Octobrain memory id, when it became one.
    pub memory: Option<String>,
    pub embedding: Vec<f32>,
}

/// Applies queued ops in order. Writes between reads are coalesced to the last one per chat
/// (each save carries the whole chat, and a delete makes earlier saves moot), then pushed once.
pub async fn writer(mut rx: UnboundedReceiver<Op>) {
    let (mut ops, mut writes) = (Vec::new(), Vec::new());
    while rx.recv_many(&mut ops, usize::MAX).await > 0 {
        for op in ops.drain(..) {
            if matches!(op, Op::Save(_) | Op::Delete(_) | Op::Embedded { .. } | Op::Distilled(..) | Op::Learned(_) | Op::Relearned { .. } | Op::Unlearned(_)
                | Op::Logged(_) | Op::AddRoot(..) | Op::RemoveRoot(_) | Op::Queue { .. } | Op::QueueDoc(_) | Op::RenameRoot(..) | Op::DocSet { .. } | Op::DocGone(_) | Op::PageDone { .. } | Op::Reread(_)) {
                writes.push(op);
                continue;
            }
            apply(&mut writes).await;
            match op {
                Op::Sync(reply) => drop(reply.send(sync().await)),
                Op::Get(chat, reply) => drop(reply.send(async { get(&*locked().await?, chat).await }.await)),
                Op::Index(reply) => drop(reply.send(async { index(&*locked().await?).await }.await)),
                Op::Search(q, limit, reply) => drop(reply.send(async { search(&*locked().await?, &q, limit).await }.await)),
                Op::Pending(n, reply) => drop(reply.send(async { pending(&*locked().await?, n).await }.await)),
                Op::Nearest(v, n, reply) => drop(reply.send(async { nearest(&*locked().await?, &v, n).await }.await)),
                Op::Progress(reply) => drop(reply.send(async { progress(&*locked().await?).await }.await)),
                Op::Due(before, n, auto, reply) => drop(reply.send(async { due(&*locked().await?, before, n, auto).await }.await)),
                Op::Upto(chat, reply) => drop(reply.send(async { upto(&*locked().await?, chat).await }.await)),
                Op::Orphans(chat, reply) => drop(reply.send(async { orphans(&*locked().await?, chat).await }.await)),
                Op::DistillStats(reply) => drop(reply.send(async { distill_stats(&*locked().await?).await }.await)),
                Op::FilePaths(reply) => drop(reply.send(async { file_paths(&*locked().await?).await }.await)),
                Op::Deleted(ids, reply) => drop(reply.send(async { deleted(&*locked().await?, ids).await }.await)),
                Op::Roots(reply) => drop(reply.send(async { roots(&*locked().await?).await }.await)),
                Op::Manifest(root, reply) => drop(reply.send(async { manifest(&*locked().await?, &root).await }.await)),
                Op::Files(root, reply) => drop(reply.send(async { files(&*locked().await?, &root).await }.await)),
                Op::NextPage(reply) => drop(reply.send(async { next_page(&*locked().await?).await }.await)),
                Op::Compact(reply) => drop(reply.send(compact().await)),
                Op::DocsRead(reply) => drop(reply.send(async { docs_read(&*locked().await?).await }.await)),
                Op::NearestDocs(v, n, reply) => drop(reply.send(async { nearest_docs(&*locked().await?, &v, n).await }.await)),
                Op::DocPaths(ids, reply) => drop(reply.send(async { doc_paths(&*locked().await?, &ids).await }.await)),
                Op::Nearby(v, n, reply) => drop(reply.send(async { nearby(&*locked().await?, &v, n).await }.await)),
                _ => unreachable!("writes are queued above"),
            }
        }
        if apply(&mut writes).await {
            push().await.inspect_err(|e| eprintln!("db push: {e:#}")).ok();
        }
    }
}

async fn pending(c: &Connection, n: usize) -> Result<Vec<(Uuid, Uuid, String)>> {
    let mut rows = c.query("SELECT p.chat, p.msg, m.text FROM pending p JOIN msgs m ON m.id = p.msg ORDER BY p.created DESC LIMIT ?1", [n as i64]).await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        out.push((r.get::<String>(0)?.parse()?, r.get::<String>(1)?.parse()?, r.get(2)?));
    }
    drop(rows);
    if out.len() < n {
        // Queued messages that were deleted since have no row to join.
        c.execute("DELETE FROM pending WHERE msg NOT IN (SELECT id FROM msgs)", ()).await?;
    }
    Ok(out)
}

async fn embedded(chat: Uuid, msg: Uuid, len: usize, chunks: Vec<(usize, Vec<f32>)>) -> Result<()> {
    let mut c = locked().await?;
    let tx = c.transaction().await?;
    let m = msg.to_string();
    tx.execute("DELETE FROM chunks WHERE msg = ?1", [m.clone()]).await?;
    if chunks.is_empty() {
        tx.execute("INSERT INTO chunks (id, chat, msg, len, start, embedding) VALUES (?1, ?2, ?1, ?3, 0, NULL)", (m.clone(), chat.to_string(), len as i64)).await?;
    }
    for (i, (start, v)) in chunks.iter().enumerate() {
        tx.execute(
            "INSERT INTO chunks (id, chat, msg, len, start, embedding) VALUES (?1, ?2, ?3, ?4, ?5, vector8(?6))",
            (format!("{m}:{i}"), chat.to_string(), m.clone(), len as i64, *start as i64, crate::embed::sql(v)),
        )
        .await?;
    }
    tx.execute("DELETE FROM pending WHERE msg = ?1", [m]).await?;
    Ok(tx.commit().await?)
}

async fn nearest(c: &Connection, v: &[f32], n: usize) -> Result<Vec<(Uuid, Uuid, f64, String)>> {
    // Rank on the vectors alone; read text only for the winners.
    let mut rows = c
        .query(
            "SELECT chat, msg, start, vector_distance_cos(embedding, vector8(?1)) AS d FROM chunks WHERE embedding IS NOT NULL ORDER BY d LIMIT ?2",
            (crate::embed::sql(v), n as i64),
        )
        .await?;
    let mut top = Vec::new();
    while let Some(r) = rows.next().await? {
        top.push((r.get::<String>(0)?, r.get::<String>(1)?, r.get::<i64>(2)?, r.get::<f64>(3)?));
    }
    drop(rows);
    let mut out = Vec::new();
    for (chat, msg, start, d) in top {
        let mut r = c.query("SELECT substr(text, ?2, 240) FROM msgs WHERE id = ?1", (msg.clone(), start + 1)).await?;
        let text: String = match r.next().await? {
            Some(row) => row.get(0)?,
            None => continue,
        };
        out.push((chat.parse()?, msg.parse()?, d, text.split_whitespace().collect::<Vec<_>>().join(" ")));
    }
    Ok(out)
}

async fn progress(c: &Connection) -> Result<(usize, usize)> {
    let mut r = c.query("SELECT (SELECT count(DISTINCT msg) FROM chunks), (SELECT count(*) FROM pending)", ()).await?;
    let row = r.next().await?.context("no row")?;
    Ok((row.get::<i64>(0)? as usize, row.get::<i64>(1)? as usize))
}

/// Chats quiet since `before` with something new: those set to always, and (`auto`: the
/// distiller's switch is on) those following it. Chats set to never are left out.
async fn due(c: &Connection, before: u64, n: usize, auto: bool) -> Result<Vec<Uuid>> {
    let mut rows = c
        .query(
            "SELECT c.id FROM chats c LEFT JOIN distilled d ON d.chat = c.id
             WHERE c.updated < ?1 AND coalesce(d.upto, 0) < c.updated AND (c.distill = 1 OR (?3 AND c.distill IS NULL))
             ORDER BY c.updated DESC LIMIT ?2",
            (before as i64, n as i64, auto as i64),
        )
        .await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        out.push(r.get::<String>(0)?.parse()?);
    }
    Ok(out)
}

async fn upto(c: &Connection, chat: Uuid) -> Result<u64> {
    let mut r = c.query("SELECT upto FROM distilled WHERE chat = ?1", [chat.to_string()]).await?;
    Ok(match r.next().await? {
        Some(row) => row.get::<i64>(0)? as u64,
        None => 0,
    })
}

async fn learned(k: Knowledge) -> Result<()> {
    let c = locked().await?;
    let id = Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO knowledge (id, chat, kind, title, content, memory, created, embedding) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, vector8(?8))",
        (id.clone(), k.chat.to_string(), k.kind, k.title, k.content, k.memory, crate::store::now() as i64, crate::embed::sql(&k.embedding)),
    )
    .await?;
    c.execute("INSERT OR IGNORE INTO memory_sources (knowledge, chat) VALUES (?1, ?2)", (id, k.chat.to_string())).await?;
    Ok(())
}

/// One line of the distiller's log.
#[derive(Clone, Debug)]
pub struct LogEntry {
    pub chat: Uuid,
    /// `add`, `update`, `forget`, `skip`, `error`.
    pub op: &'static str,
    pub memory: Option<String>,
    pub title: String,
    pub error: Option<String>,
}

/// What the distiller has done, for the settings and the Kernel view.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DistillStats {
    /// Chats distilled at least once.
    pub chats: usize,
    /// Knowledge kept: memories and notes.
    pub memories: usize,
    pub notes: usize,
    /// Log counts: (op, all time, last 7 days).
    pub ops: Vec<(String, usize, usize)>,
    /// Items added per day over the last 14 days, oldest first.
    pub daily: Vec<usize>,
    /// Unix seconds of the last log line, and the last error with its time.
    pub last: Option<u64>,
    pub last_error: Option<(u64, String)>,
    /// The latest lines: (at, op, title).
    pub recent: Vec<(u64, String, String)>,
}

async fn distill_stats(c: &Connection) -> Result<DistillStats> {
    let n = |sql: &'static str| async move {
        let mut r = c.query(sql, ()).await?;
        anyhow::Ok(r.next().await?.map_or(0, |row| row.get::<i64>(0).unwrap_or(0)) as usize)
    };
    let mut s = DistillStats {
        chats: n("SELECT count(*) FROM distilled").await?,
        memories: n("SELECT count(*) FROM knowledge WHERE kind <> 'note'").await?,
        notes: n("SELECT count(*) FROM knowledge WHERE kind = 'note'").await?,
        ..Default::default()
    };
    let week = crate::store::now() as i64 - 7 * 86_400;
    let mut r = c.query("SELECT op, count(*), sum(at >= ?1) FROM distill_log GROUP BY op ORDER BY op", [week]).await?;
    while let Some(row) = r.next().await? {
        s.ops.push((row.get(0)?, row.get::<i64>(1)? as usize, row.get::<Option<i64>>(2)?.unwrap_or(0) as usize));
    }
    drop(r);
    let today = crate::store::now() / 86_400;
    s.daily = vec![0; 14];
    let mut r = c.query("SELECT at / 86400, count(*) FROM distill_log WHERE op = 'add' AND at >= ?1 GROUP BY at / 86400", [((today - 13) * 86_400) as i64]).await?;
    while let Some(row) = r.next().await? {
        let day = row.get::<i64>(0)? as u64;
        if let Some(slot) = s.daily.get_mut((day + 13).saturating_sub(today) as usize) {
            *slot = row.get::<i64>(1)? as usize;
        }
    }
    drop(r);
    let mut r = c.query("SELECT max(at) FROM distill_log", ()).await?;
    s.last = r.next().await?.and_then(|row| row.get::<Option<i64>>(0).ok().flatten()).map(|v| v as u64);
    drop(r);
    let mut r = c.query("SELECT at, error FROM distill_log WHERE op = 'error' ORDER BY at DESC LIMIT 1", ()).await?;
    s.last_error = match r.next().await? {
        Some(row) => Some((row.get::<i64>(0)? as u64, row.get::<Option<String>>(1)?.unwrap_or_default())),
        None => None,
    };
    drop(r);
    let mut r = c.query("SELECT at, op, title FROM distill_log ORDER BY at DESC LIMIT 12", ()).await?;
    while let Some(row) = r.next().await? {
        s.recent.push((row.get::<i64>(0)? as u64, row.get(1)?, row.get(2)?));
    }
    Ok(s)
}

/// The Octobrain memories deleting `chat` would leave without any source.
async fn orphans(c: &Connection, chat: Uuid) -> Result<Vec<String>> {
    let mut r = c
        .query(
            "SELECT k.memory FROM knowledge k JOIN memory_sources s ON s.knowledge = k.id AND s.chat = ?1
             WHERE k.memory IS NOT NULL AND NOT EXISTS (SELECT 1 FROM memory_sources o WHERE o.knowledge = k.id AND o.chat <> ?1)",
            [chat.to_string()],
        )
        .await?;
    let mut out = vec![];
    while let Some(row) = r.next().await? {
        out.push(row.get(0)?);
    }
    Ok(out)
}

/// Every attachment path a message refers to (the files column is JSON).
async fn file_paths(c: &Connection) -> Result<HashSet<String>> {
    let mut r = c.query("SELECT files FROM msgs WHERE files <> '[]'", ()).await?;
    let mut out = HashSet::new();
    while let Some(row) = r.next().await? {
        let files: Vec<crate::store::Attachment> = serde_json::from_str(&row.get::<String>(0)?).unwrap_or_default();
        out.extend(files.into_iter().map(|f| f.path.to_string_lossy().into_owned()));
    }
    Ok(out)
}

async fn nearby(c: &Connection, v: &[f32], n: usize) -> Result<Vec<(f64, Kept)>> {
    let mut r = c
        .query(
            "SELECT vector_distance_cos(embedding, vector8(?1)) AS d, id, kind, memory, title, content FROM knowledge ORDER BY d LIMIT ?2",
            (crate::embed::sql(v), n as i64),
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = r.next().await? {
        out.push((row.get::<f64>(0)?, Kept { id: row.get(1)?, kind: row.get(2)?, memory: row.get(3)?, title: row.get(4)?, content: row.get(5)? }));
    }
    Ok(out)
}

async fn exec(sql: &str, params: impl turso::IntoParams) -> Result<()> {
    locked().await?.execute(sql, params).await?;
    Ok(())
}

async fn roots(c: &Connection) -> Result<Vec<RootStatus>> {
    let mut rows = c
        .query(
            "SELECT r.name, r.path,
               (SELECT count(*) FROM docs d WHERE d.root = r.name),
               (SELECT count(*) FROM doc_pages p JOIN docs d ON d.id = p.doc WHERE d.root = r.name),
               (SELECT count(*) FROM doc_pages p JOIN docs d ON d.id = p.doc WHERE d.root = r.name AND p.how = 'text'),
               (SELECT count(*) FROM doc_pages p JOIN docs d ON d.id = p.doc WHERE d.root = r.name AND p.how = 'vision'),
               (SELECT count(*) FROM doc_pages p JOIN docs d ON d.id = p.doc WHERE d.root = r.name AND p.how = 'text*'),
               (SELECT count(*) FROM doc_pages p JOIN docs d ON d.id = p.doc WHERE d.root = r.name AND p.how LIKE 'error%'),
               (SELECT count(*) FROM doc_pages p JOIN docs d ON d.id = p.doc WHERE d.root = r.name AND p.how IS NULL AND d.queued = 1),
               r.on_demand,
               (SELECT count(*) FROM docs d WHERE d.root = r.name AND d.queued = 1)
             FROM roots r ORDER BY r.name",
            (),
        )
        .await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        let n = |i| r.get::<i64>(i).map(|v| v as usize);
        out.push(RootStatus { name: r.get(0)?, path: r.get(1)?, docs: n(2)?, pages: n(3)?, text: n(4)?, vision: n(5)?, wanted: n(6)?, errors: n(7)?, waiting: n(8)?, on_demand: n(9)? != 0, queued: n(10)? });
    }
    Ok(out)
}

async fn files(c: &Connection, root: &str) -> Result<Vec<DocFile>> {
    let mut rows = c
        .query(
            "SELECT d.id, d.rel, d.kind, d.size, d.pages, d.queued,
               (SELECT count(*) FROM doc_pages p WHERE p.doc = d.id AND p.how IS NOT NULL AND p.how NOT LIKE 'error%'),
               (SELECT count(*) FROM doc_pages p WHERE p.doc = d.id AND p.how LIKE 'error%')
             FROM docs d WHERE d.root = ?1 ORDER BY d.rel",
            [root],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        let n = |i| r.get::<i64>(i).map(|v| v as usize);
        out.push(DocFile { id: r.get::<String>(0)?.parse()?, rel: r.get(1)?, kind: r.get(2)?, size: n(3)? as u64, pages: n(4)?, queued: n(5)? != 0, read: n(6)?, errors: n(7)? });
    }
    Ok(out)
}

async fn manifest(c: &Connection, root: &str) -> Result<Vec<(Uuid, String, u64, u64)>> {
    let mut rows = c.query("SELECT id, rel, size, mtime FROM docs WHERE root = ?1", [root]).await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        out.push((r.get::<String>(0)?.parse()?, r.get(1)?, r.get::<i64>(2)? as u64, r.get::<i64>(3)? as u64));
    }
    Ok(out)
}

async fn next_page(c: &Connection) -> Result<Option<PageJob>> {
    let mut rows = c
        .query(
            "SELECT p.doc, p.page, r.path, d.rel, d.kind FROM doc_pages p JOIN docs d ON d.id = p.doc JOIN roots r ON r.name = d.root
             WHERE p.how IS NULL AND d.queued = 1 ORDER BY p.doc, p.page LIMIT 1",
            (),
        )
        .await?;
    let Some(r) = rows.next().await? else { return Ok(None) };
    let path = std::path::Path::new(&r.get::<String>(2)?).join(r.get::<String>(3)?);
    Ok(Some(PageJob { doc: r.get::<String>(0)?.parse()?, page: r.get::<i64>(1)? as usize, path, kind: r.get(4)? }))
}

async fn doc_set(id: Uuid, root: String, rel: String, kind: String, size: u64, mtime: u64, pages: usize) -> Result<()> {
    let mut c = locked().await?;
    let tx = c.transaction().await?;
    let d = id.to_string();
    // A changed file keeps its choice; a new one is queued unless its folder is on demand.
    let mut r = tx.query("SELECT queued FROM docs WHERE id = ?1 UNION ALL SELECT 1 - on_demand FROM roots WHERE name = ?2", (d.clone(), root.clone())).await?;
    let queued = match r.next().await? {
        Some(row) => row.get::<i64>(0)?,
        None => 1,
    };
    drop(r);
    tx.execute("INSERT OR REPLACE INTO docs (id, root, rel, kind, size, mtime, pages, queued) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)", (d.clone(), root, rel, kind, size as i64, mtime as i64, pages as i64, queued)).await?;
    tx.execute("DELETE FROM doc_pages WHERE doc = ?1", [d.clone()]).await?;
    tx.execute("DELETE FROM doc_chunks WHERE doc = ?1", [d.clone()]).await?;
    for p in 1..=pages {
        tx.execute("INSERT INTO doc_pages (doc, page, how) VALUES (?1, ?2, NULL)", (d.clone(), p as i64)).await?;
    }
    Ok(tx.commit().await?)
}

/// A document whose pages have all been read.
#[derive(Clone, Debug)]
pub struct ReadDoc {
    pub id: Uuid,
    pub root: String,
    pub rel: String,
    pub path: String,
    pub pages: usize,
    pub mtime: u64,
}

async fn compact() -> Result<(usize, Vec<Uuid>)> {
    let mut c = locked().await?;
    let tx = c.transaction().await?;
    let mut removed = 0;
    for sql in [
        "DELETE FROM chunks WHERE msg NOT IN (SELECT id FROM msgs)",
        "DELETE FROM pending WHERE msg NOT IN (SELECT id FROM msgs)",
        "DELETE FROM docs WHERE root NOT IN (SELECT name FROM roots)",
        "DELETE FROM doc_pages WHERE doc NOT IN (SELECT id FROM docs)",
        "DELETE FROM doc_chunks WHERE doc NOT IN (SELECT id FROM docs)",
        // What the distiller kept from chats and documents that are gone.
        "DELETE FROM memory_sources WHERE chat NOT IN (SELECT id FROM chats) AND chat NOT IN (SELECT id FROM docs)",
        "DELETE FROM knowledge WHERE id NOT IN (SELECT knowledge FROM memory_sources)",
        "DELETE FROM distilled WHERE chat NOT IN (SELECT id FROM chats) AND chat NOT IN (SELECT id FROM docs)",
        // The log keeps three months.
        "DELETE FROM distill_log WHERE at < CAST(strftime('%s', 'now') AS INTEGER) - 7776000",
    ] {
        removed += tx.execute(sql, ()).await? as usize;
    }
    tx.commit().await?;
    let mut rows = c.query("SELECT id FROM docs", ()).await?;
    let mut docs = Vec::new();
    while let Some(r) = rows.next().await? {
        docs.push(r.get::<String>(0)?.parse()?);
    }
    drop(rows);
    // In-place VACUUM is experimental in Turso 0.8; a checkpoint at least folds the WAL back.
    let mut r = c.query("PRAGMA wal_checkpoint(TRUNCATE)", ()).await?;
    while r.next().await?.is_some() {}
    Ok((removed, docs))
}

async fn docs_read(c: &Connection) -> Result<Vec<ReadDoc>> {
    let mut rows = c
        .query(
            "SELECT d.id, d.root, r.path, d.rel, d.pages, d.mtime FROM docs d JOIN roots r ON r.name = d.root
             WHERE d.pages > 0 AND NOT EXISTS (SELECT 1 FROM doc_pages p WHERE p.doc = d.id AND p.how IS NULL)",
            (),
        )
        .await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        let rel: String = r.get(3)?;
        let path = std::path::Path::new(&r.get::<String>(2)?).join(&rel).to_string_lossy().into_owned();
        out.push(ReadDoc { id: r.get::<String>(0)?.parse()?, root: r.get(1)?, rel, path, pages: r.get::<i64>(4)? as usize, mtime: r.get::<i64>(5)? as u64 });
    }
    Ok(out)
}

async fn nearest_docs(c: &Connection, v: &[f32], n: usize) -> Result<Vec<(Uuid, usize, f64, usize)>> {
    let mut rows = c
        .query("SELECT doc, page, vector_distance_cos(embedding, vector8(?1)) AS d, start FROM doc_chunks ORDER BY d LIMIT ?2", (crate::embed::sql(v), n as i64))
        .await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        out.push((r.get::<String>(0)?.parse()?, r.get::<i64>(1)? as usize, r.get::<f64>(2)?, r.get::<i64>(3)? as usize));
    }
    Ok(out)
}

async fn doc_paths(c: &Connection, ids: &[Uuid]) -> Result<Vec<(Uuid, String)>> {
    let mut out = Vec::new();
    for id in ids {
        let mut r = c.query("SELECT r.path, d.rel FROM docs d JOIN roots r ON r.name = d.root WHERE d.id = ?1", [id.to_string()]).await?;
        if let Some(row) = r.next().await? {
            out.push((*id, std::path::Path::new(&row.get::<String>(0)?).join(row.get::<String>(1)?).to_string_lossy().into_owned()));
        }
    }
    Ok(out)
}

async fn doc_gone(id: Uuid) -> Result<()> {
    std::fs::remove_dir_all(dir().join("docs").join(id.to_string())).ok(); // its page text
    let mut c = locked().await?;
    let tx = c.transaction().await?;
    for (table, col) in [("doc_chunks", "doc"), ("doc_pages", "doc"), ("docs", "id")] {
        tx.execute(&format!("DELETE FROM {table} WHERE {col} = ?1"), [id.to_string()]).await?;
    }
    Ok(tx.commit().await?)
}

async fn remove_root(name: String) -> Result<()> {
    let mut c = locked().await?;
    let tx = c.transaction().await?;
    for sql in [
        "DELETE FROM doc_chunks WHERE doc IN (SELECT id FROM docs WHERE root = ?1)",
        "DELETE FROM doc_pages WHERE doc IN (SELECT id FROM docs WHERE root = ?1)",
        "DELETE FROM docs WHERE root = ?1",
        "DELETE FROM roots WHERE name = ?1",
    ] {
        tx.execute(sql, [name.clone()]).await?;
    }
    Ok(tx.commit().await?)
}

async fn page_done(doc: Uuid, page: usize, how: String, chunks: Vec<(usize, Vec<f32>)>) -> Result<()> {
    let mut c = locked().await?;
    let tx = c.transaction().await?;
    let d = doc.to_string();
    tx.execute("DELETE FROM doc_chunks WHERE doc = ?1 AND page = ?2", (d.clone(), page as i64)).await?;
    for (i, (start, v)) in chunks.iter().enumerate() {
        tx.execute(
            "INSERT INTO doc_chunks (id, doc, page, start, embedding) VALUES (?1, ?2, ?3, ?4, vector8(?5))",
            (format!("{d}:{page}:{i}"), d.clone(), page as i64, *start as i64, crate::embed::sql(v)),
        )
        .await?;
    }
    tx.execute("UPDATE doc_pages SET how = ?3 WHERE doc = ?1 AND page = ?2", (d, page as i64, how)).await?;
    Ok(tx.commit().await?)
}

pub(crate) async fn locked() -> Result<tokio::sync::MutexGuard<'static, Connection>> {
    Ok(conn().await?.lock().await)
}

/// Coalesces and applies queued writes; true if there were any.
async fn apply(writes: &mut Vec<Op>) -> bool {
    if writes.is_empty() {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    let mut batch: Vec<Op> = writes
        .drain(..)
        .rev()
        .filter(|op| match op {
            Op::Save(c) => seen.insert(c.id),
            Op::Delete(id) => seen.insert(*id),
            _ => true,
        })
        .collect();
    batch.reverse();
    for op in batch {
        let r = match op {
            Op::Save(c) => store(c).await,
            Op::Delete(id) => remove(id).await,
            Op::DeleteMsgs(ids) => async {
                let c = locked().await?;
                for id in ids {
                    let id = id.to_string();
                    c.execute("DELETE FROM msgs WHERE id = ?1", [id.clone()]).await?;
                    c.execute("DELETE FROM chunks WHERE msg = ?1", [id.clone()]).await?;
                    c.execute("DELETE FROM pending WHERE msg = ?1", [id]).await?;
                }
                Ok(())
            }
            .await,
            Op::Embedded { chat, msg, len, chunks } => embedded(chat, msg, len, chunks).await,
            Op::Distilled(chat, upto) => async {
                let c = locked().await?;
                c.execute("INSERT OR REPLACE INTO distilled (chat, upto) VALUES (?1, ?2)", (chat.to_string(), upto as i64)).await?;
                anyhow::Ok(())
            }
            .await,
            Op::Learned(k) => learned(k).await,
            Op::AddRoot(name, path, on_demand) => exec("INSERT OR REPLACE INTO roots (name, path, on_demand) VALUES (?1, ?2, ?3)", (name, path, on_demand as i64)).await,
            Op::RenameRoot(old, new) => async {
                let c = locked().await?;
                c.execute("UPDATE roots SET name = ?2 WHERE name = ?1", (old.clone(), new.clone())).await?;
                c.execute("UPDATE docs SET root = ?2 WHERE root = ?1", (old, new)).await?;
                Ok(())
            }
            .await,
            Op::QueueDoc(id) => exec("UPDATE docs SET queued = 1 WHERE id = ?1", [id.to_string()]).await,
            Op::Queue { root, path, on } => match path.filter(|p| !p.is_empty()) {
                // The file itself, or everything under the folder.
                Some(p) => exec("UPDATE docs SET queued = ?3 WHERE root = ?1 AND (rel = ?2 OR rel LIKE ?2 || '/%')", (root, p, on as i64)).await,
                None => exec("UPDATE docs SET queued = ?2 WHERE root = ?1", (root, on as i64)).await,
            },
            Op::RemoveRoot(name) => remove_root(name).await,
            Op::DocSet { id, root, rel, kind, size, mtime, pages } => doc_set(id, root, rel, kind, size, mtime, pages).await,
            Op::DocGone(id) => doc_gone(id).await,
            Op::PageDone { doc, page, how, chunks } => page_done(doc, page, how, chunks).await,
            Op::Reread(root) => match root {
                Some(r) => exec("UPDATE doc_pages SET how = NULL WHERE how = 'text*' AND doc IN (SELECT id FROM docs WHERE root = ?1)", [r]).await,
                None => exec("UPDATE doc_pages SET how = NULL WHERE how = 'text*'", ()).await,
            },
            Op::Relearned { id, chat, title, content, embedding } => async {
                let c = locked().await?;
                c.execute("UPDATE knowledge SET title = ?2, content = ?3, embedding = vector8(?4) WHERE id = ?1", (id.clone(), title, content, crate::embed::sql(&embedding))).await?;
                // The merging chat holds this memory too now.
                c.execute("INSERT OR IGNORE INTO memory_sources (knowledge, chat) VALUES (?1, ?2)", (id, chat.to_string())).await?;
                anyhow::Ok(())
            }
            .await,
            Op::Logged(e) => exec(
                "INSERT INTO distill_log (at, chat, op, memory, title, error) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                (crate::store::now() as i64, e.chat.to_string(), e.op, e.memory, e.title, e.error),
            )
            .await,
            Op::Unlearned(id) => async {
                locked().await?.execute("DELETE FROM knowledge WHERE id = ?1", [id]).await?;
                anyhow::Ok(())
            }
            .await,
            _ => Ok(()), // reads are never queued as writes
        };
        r.inspect_err(|e| eprintln!("db: {e:#}")).ok();
    }
    true
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn roundtrip() -> anyhow::Result<()> {
        // SAFETY: test-local; set before the DB is first opened in this process.
        unsafe { std::env::set_var("KOJIRO_DIR", std::env::temp_dir().join(format!("kojiro-test-{}", std::process::id()))) };
        let mut c = crate::store::Chat::new();
        let u = c.push(None, crate::store::Role::User, "hi $x^2$".into(), vec![], None);
        c.push(Some(u), crate::store::Role::Assistant, "hello".into(), vec![], Some(u));
        super::save(c.clone()).await?;
        let got = super::load().await?.into_iter().find(|x| x.id == c.id).unwrap();
        assert_eq!(got.thread().len(), 2);
        assert_eq!(got.head, c.head);
        super::delete(c.id).await?;
        assert!(super::load().await?.iter().all(|x| x.id != c.id));
        Ok(())
    }

    fn tmp() {
        // SAFETY: test-local; every test sets the same value before the DB is first opened.
        unsafe { std::env::set_var("KOJIRO_DIR", std::env::temp_dir().join(format!("kojiro-test-{}", std::process::id()))) };
    }

    async fn get(id: uuid::Uuid) -> anyhow::Result<Option<crate::store::Chat>> {
        Ok(super::load().await?.into_iter().find(|x| x.id == id))
    }

    /// Re-saving a chat whose message text changed updates the row (it used to be ignored).
    #[tokio::test]
    async fn resave_updates_text() -> anyhow::Result<()> {
        tmp();
        let mut c = crate::store::Chat::new();
        let a = c.push(None, crate::store::Role::Assistant, "partial".into(), vec![], None);
        super::save(c.clone()).await?;
        c.msgs[0].text = "partial and then the rest".into();
        super::save(c.clone()).await?;
        let got = get(c.id).await?.unwrap();
        assert_eq!(got.get(a).unwrap().text, "partial and then the rest");
        assert_eq!(got.msgs.len(), 1);
        super::delete(c.id).await
    }

    /// A deleted chat isn't imported again from its harness session, unless saved on purpose.
    #[tokio::test]
    async fn deleted_chats_stay_deleted_until_saved() -> anyhow::Result<()> {
        tmp();
        let c = crate::store::Chat::new();
        super::save(c.clone()).await?;
        super::delete(c.id).await?;
        let gone = |id| async move { super::deleted(&*super::locked().await?, vec![id]).await };
        assert!(gone(c.id).await?.contains(&c.id));
        super::save(c.clone()).await?; // imported again on purpose
        assert!(gone(c.id).await?.is_empty());
        Ok(())
    }

    /// An on-demand folder lists its files but reads none until asked; asking for a folder
    /// queues the files under it, and the reader then takes only those.
    #[tokio::test]
    async fn on_demand_roots_read_what_is_asked_for() -> anyhow::Result<()> {
        use super::Op;
        tmp();
        let root = format!("r{}", uuid::Uuid::new_v4().simple());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let w = tokio::spawn(super::writer(rx));
        // A real folder: a kernel test running alongside syncs roots and drops documents whose
        // files are gone.
        let folder = std::env::temp_dir().join(&root);
        for rel in ["T1/ej.pdf", "T2/ej.pdf"] {
            std::fs::create_dir_all(folder.join(rel).parent().unwrap())?;
            std::fs::write(folder.join(rel), "not a pdf")?;
        }
        tx.send(Op::AddRoot(root.clone(), folder.to_string_lossy().into_owned(), true))?;
        let (a, b) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        tx.send(Op::DocSet { id: a, root: root.clone(), rel: "T1/ej.pdf".into(), kind: "pdf".into(), size: 1, mtime: 1, pages: 2 })?;
        tx.send(Op::DocSet { id: b, root: root.clone(), rel: "T2/ej.pdf".into(), kind: "pdf".into(), size: 1, mtime: 1, pages: 3 })?;
        let files = |tx: &tokio::sync::mpsc::UnboundedSender<Op>| {
            let (r, rx) = tokio::sync::oneshot::channel();
            tx.send(Op::Files(root.clone(), r)).unwrap();
            rx
        };
        // Pages of ours the reader would take: its own filter (other tests share the database, so
        // its next page may be theirs).
        let waiting = |tx: &tokio::sync::mpsc::UnboundedSender<Op>| {
            let (r, rx) = tokio::sync::oneshot::channel();
            tx.send(Op::Files(root.clone(), r)).unwrap();
            async move {
                let f = rx.await.unwrap().unwrap();
                let c = super::locked().await.unwrap();
                let mut n = 0;
                for d in f {
                    let mut rows = c.query("SELECT count(*) FROM doc_pages p JOIN docs d ON d.id = p.doc WHERE p.how IS NULL AND d.queued = 1 AND d.id = ?1", [d.id.to_string()]).await.unwrap();
                    n += rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap();
                }
                n
            }
        };
        let f = files(&tx).await??;
        assert_eq!(f.len(), 2);
        assert!(f.iter().all(|f| !f.queued && f.read == 0));
        assert_eq!(waiting(&tx).await, 0, "nothing asked for, nothing read");
        tx.send(Op::Queue { root: root.clone(), path: Some("T2".into()), on: true })?;
        assert_eq!(waiting(&tx).await, 3, "T2's three pages are read, T1's aren't");
        // A changed file keeps its choice.
        tx.send(Op::DocSet { id: b, root: root.clone(), rel: "T2/ej.pdf".into(), kind: "pdf".into(), size: 2, mtime: 2, pages: 3 })?;
        assert!(files(&tx).await??.iter().find(|f| f.id == b).is_some_and(|f| f.queued));
        tx.send(Op::Queue { root: root.clone(), path: None, on: false })?;
        assert_eq!(waiting(&tx).await, 0);
        // One document opened before being read is queued alone.
        tx.send(Op::QueueDoc(a))?;
        assert_eq!(waiting(&tx).await, 2);
        // Renamed: the same documents, under the new name, with what was decided for them.
        let renamed = format!("{root}-renamed");
        tx.send(Op::RenameRoot(root.clone(), renamed.clone()))?;
        let (r, rx) = tokio::sync::oneshot::channel();
        tx.send(Op::Files(renamed.clone(), r))?;
        let f = rx.await??;
        assert_eq!(f.len(), 2);
        assert!(f.iter().find(|f| f.id == a).is_some_and(|f| f.queued));
        assert!(files(&tx).await??.is_empty(), "nothing left under the old name");
        std::fs::remove_dir_all(&folder).ok();
        drop(tx);
        w.await?;
        Ok(())
    }

    /// Per-chat distillation: with the switch on, chats set to always and those following it are
    /// due; with it off, only those set to always; those set to never, not at all.
    #[tokio::test]
    async fn distill_modes_pick_due_chats() -> anyhow::Result<()> {
        tmp();
        let mut ids = vec![];
        for mode in [None, Some(true), Some(false)] {
            let mut c = crate::store::Chat::new();
            c.push(None, crate::store::Role::User, "x".into(), vec![], None);
            c.updated = 1_000; // long quiet
            c.distill = mode;
            super::save(c.clone()).await?;
            ids.push(c.id);
        }
        let due = |auto| async move { super::due(&*super::locked().await?, 2_000, 10_000, auto).await };
        let on = due(true).await?;
        assert!(on.contains(&ids[0]) && on.contains(&ids[1]) && !on.contains(&ids[2]));
        let off = due(false).await?;
        assert!(!off.contains(&ids[0]) && off.contains(&ids[1]) && !off.contains(&ids[2]));
        Ok(())
    }

    /// Queued writes land in order: the last save wins, and a delete is not undone by an
    /// earlier save of the same chat.
    #[tokio::test]
    async fn writer_keeps_order() -> anyhow::Result<()> {
        use super::Op;
        tmp();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut kept = crate::store::Chat::new();
        let mut gone = crate::store::Chat::new();
        for n in 0..50 {
            kept.title = format!("v{n}");
            tx.send(Op::Save(kept.clone()))?;
            tx.send(Op::Save(gone.clone()))?;
        }
        gone.title = "after".into();
        tx.send(Op::Delete(gone.id))?;
        drop(tx);
        super::writer(rx).await;
        assert_eq!(get(kept.id).await?.unwrap().title, "v49");
        assert!(get(gone.id).await?.is_none());
        super::delete(kept.id).await
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "seeds a demo chat for screenshots"]
async fn seed_demo() -> anyhow::Result<()> {
    use crate::store::{Chat, Role};
    let mut c = Chat::new();
    c.title = "Galois groups of cyclotomic fields".into();
    let u = c.push(None, Role::User, "Why is $[\\mathbb{Q}(\\zeta_n):\\mathbb{Q}] = \\varphi(n)$?".into(), vec![], None);
    let a = c.push(Some(u), Role::Assistant, "Because the $n$-th cyclotomic polynomial $\\Phi_n$ is **irreducible** over $\\mathbb{Q}$, so it is the minimal polynomial of $\\zeta_n$:\n\n$$[\\mathbb{Q}(\\zeta_n):\\mathbb{Q}] = \\deg \\Phi_n = \\varphi(n)$$\n\n- Its roots are the primitive $n$-th roots of unity.\n- There are exactly $\\varphi(n)$ of them.\n\n```rust\nfn phi(n: u64) -> u64 { (1..=n).filter(|k| gcd(*k, n) == 1).count() as u64 }\n```".into(), vec![], None);
    c.push(Some(a), Role::User, "And the Galois group?".into(), vec![], Some(a));
    let b = c.head;
    c.push(b, Role::Assistant, "$\\mathrm{Gal}(\\mathbb{Q}(\\zeta_n)/\\mathbb{Q}) \\cong (\\mathbb{Z}/n\\mathbb{Z})^\\times$, via $\\sigma_k(\\zeta_n) = \\zeta_n^k$.".into(), vec![], None);
    save(c).await
}

#[cfg(test)]
#[tokio::test]
#[ignore = "adds a branch to the demo chat"]
async fn seed_branch() -> anyhow::Result<()> {
    use crate::store::Role;
    let mut c = load().await?.into_iter().find(|c| c.title == "Galois groups of cyclotomic fields").expect("demo");
    let first = c.thread()[0].id;
    let a = c.push(Some(first), Role::Assistant, "Short answer: $\\Phi_n$ is irreducible (Gauss for prime $n$, Dedekind in general).".into(), vec![], None);
    c.push(Some(a), Role::User, "Prove it for prime $p$.".into(), vec![], None);
    save(c).await
}

#[cfg(test)]
#[tokio::test]
#[ignore = "imports ~/ai/knowledge/chats into the current HOME's db"]
async fn seed_archive() -> anyhow::Result<()> {
    let src = std::path::PathBuf::from(std::env::var("KOJIRO_ARCHIVE")?);
    let t = std::time::Instant::now();
    let chats = crate::io::import(&[src])?;
    let n = chats.len();
    for c in chats {
        save(c).await?;
    }
    println!("saved {n} chats in {:?}; reload {} in {:?}", t.elapsed(), load().await?.len(), t.elapsed());
    Ok(())
}

#[cfg(test)]
#[tokio::test]
#[ignore = "seeds a preview demo chat"]
async fn seed_preview() -> anyhow::Result<()> {
    use crate::store::{Chat, Role};
    let mut c = Chat::new();
    c.title = "Preview demo".into();
    c.pinned = true;
    let u = c.push(None, Role::User, "Draw the kojiro architecture".into(), vec![], None);
    c.push(Some(u), Role::Assistant, "```mermaid\nflowchart LR\n  UI[gpui UI] --> ACP[ACP client]\n  UI --> OAI[OpenAI client]\n  ACP --> Agent((agent))\n  OAI --> MCP[MCP hub]\n  UI --> DB[(Turso)]\n```\n\nAnd a widget:\n\n```html\n<button onclick=\"this.textContent=++window.n||(window.n=1)\" style=\"font:20px -apple-system;padding:12px 20px;border-radius:12px\">Click me</button>\n```".into(), vec![], None);
    save(c).await
}

#[cfg(test)]
#[tokio::test]
#[ignore = "seeds an inline-artifact demo chat (SVG + Mermaid)"]
async fn seed_artifacts() -> anyhow::Result<()> {
    use crate::store::{Chat, Role};
    let mut c = Chat::new();
    c.title = "Artifact demo".into();
    let u = c.push(None, Role::User, "Draw a logo and a sequence diagram".into(), vec![], None);
    c.push(Some(u), Role::Assistant, "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"240\" height=\"120\" viewBox=\"0 0 240 120\"><rect width=\"240\" height=\"120\" rx=\"16\" fill=\"#1b1b24\"/><circle cx=\"60\" cy=\"60\" r=\"34\" fill=\"#8f8fff\"/><text x=\"110\" y=\"70\" font-size=\"30\" fill=\"#e1e4ec\" font-family=\"Helvetica\">kojiro</text></svg>\n```\n\n```mermaid\nsequenceDiagram\n  You->>kojiro: prompt\n  kojiro->>Agent: session/prompt\n  Agent-->>kojiro: usage_update\n  Agent-->>kojiro: reply\n```".into(), vec![], None);
    save(c).await
}

#[cfg(test)]
#[tokio::test]
#[ignore = "times load() against KOJIRO_DIR (point it at a copy of a real db)"]
async fn bench_load() -> anyhow::Result<()> {
    let t = std::time::Instant::now();
    let chats = load().await?;
    let msgs: usize = chats.iter().map(|c| c.msgs.len()).sum();
    println!("load: {} chats, {msgs} msgs in {:?}", chats.len(), t.elapsed());
    Ok(())
}


