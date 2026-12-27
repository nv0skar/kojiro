//! The kernel: the one owner of the chat database. It keeps an index of the chats in memory (no
//! messages: those are read on demand), reads and writes through the ordered [`db::writer`]
//! queue, runs turns (so replies finish even when no UI is open), and
//! broadcasts what changed. Desktop clients reach it over iceoryx2 ([`crate::ipc`]); mobile runs
//! it in-process ([`crate::client::Link::Local`]).

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use tokio::sync::{broadcast, mpsc, oneshot};
use uuid::Uuid;

use crate::{
    acp::{Acp, Turn},
    db::{self, Op},
    io, llm, scan,
    llm::Ev,
    distill, docs,
    embed::{self, Embedder},
    engine::{self, Ask},
    proto::{Event, Hit, How, Meta, Partial, Req, Resp, Source, Status},
    store::{Attachment, Chat, Role, Settings, dir, now},
};

pub struct Kernel {
    /// Every chat without its messages.
    index: Mutex<HashMap<Uuid, Meta>>,
    ops: mpsc::UnboundedSender<Op>,
    events: broadcast::Sender<Event>,
    /// The connection to the active provider's agent, if it is one.
    agent: Mutex<Option<Acp>>,
    live: Mutex<HashMap<Uuid, Running>>,
    /// Harness conversations not imported yet.
    found: Mutex<Vec<Chat>>,
    /// Imported harness conversations that grew and aren't written yet: served from here, and
    /// written in chunks (see [`Kernel::flush`]) so an agent recording a reply doesn't turn
    /// into a write per record.
    hot: Mutex<HashMap<Uuid, Hot>>,
    /// Adds folders to the file watcher (knowledge roots added while it runs).
    watch: Mutex<Option<mpsc::UnboundedSender<std::path::PathBuf>>>,
    /// Agent connections for background engines, by configuration, with how many requests each
    /// has served (restarted every [`AGENT_REQUESTS`] so throwaway sessions don't pile up).
    engines: Mutex<HashMap<String, (Acp, usize)>>,
    /// The distiller's last result, and when it ran (for its hourly budget).
    distilled: Mutex<(String, Vec<Instant>)>,
    /// The last maintenance pass: when, and what it removed.
    maintained: Mutex<Option<(u64, String)>>,
    /// Peer-to-peer sync ([`crate::peer`]): the engine, the listener if serving (its address),
    /// and whether something changed since the last exchange.
    peers: Option<Arc<crate::peer::Engine>>,
    serving: Mutex<Option<(String, tokio::task::AbortHandle)>>,
    peer_dirty: AtomicBool,
    started: u64,
    stop: AtomicBool,
}

/// A turn in progress.
struct Running {
    partial: Partial,
    files: Vec<Attachment>,
    /// The message the reply answers (the head when the turn started).
    parent: Option<Uuid>,
    /// Document passages given to the model, numbered from 1: (doc, page, path).
    sources: Vec<(Uuid, usize, String)>,
    /// Ends the turn early (`Cancel`): the reply keeps what streamed so far.
    tx: mpsc::UnboundedSender<Ev>,
    /// The OpenAI-compatible request; agents are stopped with `session/cancel` instead.
    job: Option<tokio::task::AbortHandle>,
}

struct Hot {
    chat: Chat,
    /// First unwritten change, and the latest.
    first: Instant,
    last: Instant,
}

/// Passages further than this (cosine distance) from the question aren't offered as sources, nor
/// ones much further than the best. Measured with the Gemma embedder: related questions land at
/// 0.50–0.67, unrelated ones at 0.84 and beyond; a greeting lands near 0.78 from real text, so
/// the cut sits below that.
const CITE_DISTANCE: f64 = 0.70;
/// Chunks with fewer letters than this (a scanned page's number, a page's last words) are close
/// to every short message: never offered as sources.
const CITE_MIN_TEXT: usize = 80;
const CITE_MARGIN: f64 = 0.12;

/// Bytes under a folder (one level of subfolders: the page text folders).
fn dir_size(d: &std::path::Path) -> u64 {
    std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => std::fs::read_dir(e.path()).into_iter().flatten().flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum(),
        Ok(m) => m.len(),
        Err(_) => 0,
    }).sum()
}

/// The PDF the reader has open (its bytes and triage), kept across its pages.
type OpenPdf = Option<(Uuid, Arc<Vec<u8>>, Arc<docs::Triage>)>;

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or(path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Requests an agent serves for background engines before it is restarted.
const AGENT_REQUESTS: usize = 50;

/// A hot chat is written once it has been quiet this long, or has waited this long overall.
const QUIET: Duration = Duration::from_secs(10);
const AT_MOST: Duration = Duration::from_secs(30);

/// Locks, ignoring poisoning: every critical section leaves the maps consistent.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Kernel {
    /// Starts the writer and loads the index. Call inside a tokio runtime.
    pub async fn open() -> Result<Arc<Self>> {
        let (ops, rx) = mpsc::unbounded_channel();
        tokio::spawn(db::writer(rx));
        let k = Arc::new(Self {
            index: Mutex::new(HashMap::new()),
            ops,
            events: broadcast::channel(1024).0,
            agent: Mutex::new(None),
            live: Mutex::new(HashMap::new()),
            found: Mutex::new(Vec::new()),
            hot: Mutex::new(HashMap::new()),
            engines: Mutex::new(HashMap::new()),
            watch: Mutex::new(None),
            distilled: Mutex::new((String::new(), vec![])),
            maintained: Mutex::new(None),
            peers: crate::peer::Engine::open(dir().join("peers")).inspect_err(|e| eprintln!("peer sync: {e:#}")).ok().map(Arc::new),
            serving: Mutex::new(None),
            peer_dirty: AtomicBool::new(false),
            started: now(),
            stop: AtomicBool::new(false),
        });
        *lock(&k.index) = k.read(Op::Index).await?.into_iter().map(|m| (m.id, m)).collect();
        k.publish_live(); // nothing is being written yet (a crash may have left a stale list)
        if db::synced() {
            tokio::spawn(sync_every_minute(Arc::downgrade(&k)));
        }
        tokio::spawn(rescan_every(Arc::downgrade(&k), Duration::from_secs(if WATCH { 300 } else { 60 })));
        tokio::spawn(flush_every(Arc::downgrade(&k)));
        tokio::spawn(embed_every(Arc::downgrade(&k)));
        tokio::spawn(read_pages_every(Arc::downgrade(&k)));
        tokio::spawn(sync_roots_every(Arc::downgrade(&k)));
        tokio::spawn(maintain_every(Arc::downgrade(&k)));
        tokio::spawn(k.clone().backfill_cwd());
        tokio::spawn(distill_every(Arc::downgrade(&k)));
        tokio::spawn(peer_sync_every(Arc::downgrade(&k)));
        if Settings::load().peers.listen.is_some() {
            eprintln!("peer sync: {}", k.serve_peers());
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            let roots = k.read(Op::Roots).await.unwrap_or_default().into_iter().map(|r| std::path::PathBuf::from(r.path)).collect();
            *lock(&k.watch) = watch(Arc::downgrade(&k), roots);
        }
        Ok(k)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Set by [`Req::Shutdown`]; the IPC loop exits when it sees it.
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// A read through the writer queue: it sees every write queued before it.
    async fn read<T>(&self, op: impl FnOnce(db::Reply<T>) -> Op) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.ops.send(op(tx)).map_err(|_| anyhow::anyhow!("the writer stopped"))?;
        rx.await?
    }

    async fn chat(&self, id: Uuid) -> Result<Option<Chat>> {
        if let Some(h) = lock(&self.hot).get(&id) {
            return Ok(Some(h.chat.clone()));
        }
        self.read(|r| Op::Get(id, r)).await
    }

    /// A client's (or a turn's) save: written now. It supersedes a hot copy, which it was read from.
    fn save(&self, c: Chat) {
        let id = c.id;
        lock(&self.hot).remove(&id);
        lock(&self.index).insert(id, Meta::of(&c));
        self.ops.send(Op::Save(c)).ok();
        self.peer_dirty.store(true, Ordering::Relaxed);
        self.emit(Event::Changed(id));
    }

    /// The replies being written, in `live.json` of the data folder: `[{chat, title, since}]`.
    /// Terminals and status bars read the file (WezTerm's status line does), nothing polls kojiro.
    fn publish_live(&self) {
        let live: Vec<serde_json::Value> = {
            let index = lock(&self.index);
            lock(&self.live)
                .iter()
                .map(|(id, r)| serde_json::json!({"chat": id, "title": index.get(id).map_or("", |m| m.title.as_str()), "since": r.partial.started}))
                .collect()
        };
        let dir = crate::store::dir();
        let tmp = dir.join("live.json.tmp");
        if std::fs::write(&tmp, serde_json::Value::Array(live).to_string()).is_ok() {
            std::fs::rename(&tmp, dir.join("live.json")).ok();
        }
    }

    /// A harness update: visible at once (index, `Changed`, `Get`), written later by `flush`.
    fn stage(&self, c: Chat) {
        let (id, t) = (c.id, Instant::now());
        lock(&self.index).insert(id, Meta::of(&c));
        lock(&self.hot).entry(id).and_modify(|h| (h.chat, h.last) = (c.clone(), t)).or_insert(Hot { chat: c, first: t, last: t });
        self.emit(Event::Changed(id));
    }

    /// Writes the hot chats that are due (or all of them).
    fn flush(&self, all: bool) {
        let due: Vec<Chat> = {
            let mut hot = lock(&self.hot);
            let ids: Vec<Uuid> = hot.iter().filter(|(_, h)| all || h.last.elapsed() >= QUIET || h.first.elapsed() >= AT_MOST).map(|(id, _)| *id).collect();
            ids.into_iter().filter_map(|id| hot.remove(&id)).map(|h| h.chat).collect()
        };
        if !due.is_empty() {
            self.peer_dirty.store(true, Ordering::Relaxed);
        }
        for c in due {
            self.ops.send(Op::Save(c)).ok();
        }
    }

    fn known(&self, id: &Uuid) -> bool {
        lock(&self.index).contains_key(id)
    }

    fn emit(&self, ev: Event) {
        self.events.send(ev).ok(); // Err only means nobody is listening
    }

    pub async fn handle(self: &Arc<Self>, req: Req) -> Resp {
        match req {
            Req::List => {
                let mut all: Vec<Meta> = lock(&self.index).values().cloned().collect();
                all.sort_by_key(|m| std::cmp::Reverse(m.updated));
                Resp::Index(all)
            }
            Req::Get(id) => self.chat(id).await.map_or_else(|e| Resp::Err(format!("{e:#}")), Resp::Chat),
            Req::Search { query, limit } => match self.read(|r| Op::Search(query.clone(), limit, r)).await {
                Ok(mut text) => {
                    text.extend(self.doc_words(&query, limit).await);
                    Resp::Hits(fuse(text, self.meaning(&query, limit).await, limit))
                }
                Err(e) => Resp::Err(format!("{e:#}")),
            },
            Req::Compact => match self.compact().await {
                Ok(report) => Resp::Text(report),
                Err(e) => Resp::Err(format!("{e:#}")),
            },
            Req::DistillStats => self.read(Op::DistillStats).await.map_or_else(|e| Resp::Err(format!("{e:#}")), Resp::DistillStats),
            Req::DocPath(doc) => match self.read(|r| Op::DocPaths(vec![doc], r)).await {
                Ok(mut p) if !p.is_empty() => Resp::Text(p.remove(0).1),
                _ => Resp::Err(format!("no document {doc}")),
            },
            Req::Document { doc, from } => match self.document(doc, from.max(1)).await {
                Some(t) => Resp::Text(t),
                None => Resp::Err(format!("no document {doc}")),
            },
            Req::Page { doc, page } => match self.any_page(doc, page).await {
                Some(t) => Resp::Text(t),
                None => Resp::Err(format!("page {page} of {doc} has no text (an image or a scan kojiro hasn't read yet)")),
            },
            Req::Roots => self.read(Op::Roots).await.map_or_else(|e| Resp::Err(format!("{e:#}")), Resp::Roots),
            Req::AddRoot { name, path, on_demand } => {
                let Ok(path) = std::fs::canonicalize(&path) else { return Resp::Err(format!("no folder {path}")) };
                if !path.is_dir() {
                    return Resp::Err(format!("{} is not a folder", path.display()));
                }
                self.ops.send(Op::AddRoot(name, path.to_string_lossy().into_owned(), on_demand)).ok();
                if let Some(w) = lock(&self.watch).as_ref() {
                    w.send(path).ok();
                }
                tokio::spawn(self.clone().sync_roots());
                Resp::Ok
            }
            Req::Files(root) => self.read(|r| Op::Files(root, r)).await.map_or_else(|e| Resp::Err(format!("{e:#}")), Resp::Files),
            Req::Queue { root, path, on } => {
                self.ops.send(Op::Queue { root, path, on }).ok();
                Resp::Ok
            }
            Req::RenameRoot(old, new) => {
                let new = new.trim().to_string();
                let roots = self.read(Op::Roots).await.unwrap_or_default();
                if new.is_empty() || roots.iter().any(|r| r.name == new) {
                    return Resp::Err(format!("a folder is already called {new:?}"));
                }
                if !roots.iter().any(|r| r.name == old) {
                    return Resp::Err(format!("no knowledge folder {old:?}"));
                }
                self.ops.send(Op::RenameRoot(old, new)).ok();
                Resp::Ok
            }
            Req::RemoveRoot(name) => {
                self.ops.send(Op::RemoveRoot(name)).ok();
                Resp::Ok
            }
            Req::Reread(root) => {
                self.ops.send(Op::Reread(root)).ok();
                Resp::Ok
            }
            Req::Distill(chat) => {
                let k = self.clone();
                tokio::spawn(async move { k.distill(chat, &Settings::load()).await });
                Resp::Ok
            }
            Req::Save(c) => {
                self.save(c);
                Resp::Ok
            }
            Req::Prune { chat, msg } => {
                let Some(mut c) = self.current(chat).await else { return Resp::Err(format!("no chat {chat}")) };
                if lock(&self.live).contains_key(&chat) {
                    return Resp::Err("a reply is being written in that chat".into());
                }
                let gone = c.prune(msg);
                if gone.is_empty() {
                    return Resp::Err(format!("no message {msg} in that chat"));
                }
                self.save(c);
                self.ops.send(Op::DeleteMsgs(gone)).ok();
                Resp::Ok
            }
            Req::Delete(id) => {
                self.delete_chat(id).await;
                Resp::Ok
            }
            Req::PeerSync(only) => Resp::Text(self.peer_sync(only.as_deref()).await),
            Req::PeerServe => Resp::Text(self.serve_peers()),
            Req::PeerStatus => {
                let set = Settings::load().peers;
                let serving = lock(&self.serving).as_ref().map_or("not serving (kojiro sync serve)".into(), |(a, _)| format!("serving on {a}"));
                let peers = if set.list.is_empty() { "no peers (kojiro sync add)".into() } else { set.list.iter().map(|p| format!("{} {}", p.name, p.url)).collect::<Vec<_>>().join(", ") };
                let mirror = self.peers.as_ref().map_or("unavailable".into(), |e| e.report());
                Resp::Text(format!("{serving}\npeers: {peers}\n{mirror}"))
            }
            Req::Sync => {
                tokio::spawn(self.clone().sync());
                Resp::Ok
            }
            Req::Turn { chat, image, effort, provider, cite } => {
                let c = match self.chat(chat).await {
                    Ok(Some(c)) => c,
                    Ok(None) => return Resp::Err(format!("no chat {chat}")),
                    Err(e) => return Resp::Err(format!("{e:#}")),
                };
                if lock(&self.live).contains_key(&chat) {
                    return Resp::Err("a reply is already being generated".into());
                }
                let mut set = Settings::load(); // clients and `kojiro mcp` edit it
                if let Some(name) = provider {
                    let Some(i) = set.providers.iter().position(|p| p.name.eq_ignore_ascii_case(&name)) else { return Resp::Err(format!("no provider {name:?}")) };
                    set.active = i;
                }
                let effort = effort.and_then(|e| ["low", "medium", "high"].into_iter().find(|x| *x == e));
                let mut c = c;
                let question = c.thread().iter().rev().find(|m| m.role == Role::User).map(|m| (m.id, m.text.clone()));
                let sources = match (&question, cite) {
                    (Some((_, q)), true) => self.sources(q).await,
                    _ => vec![],
                };
                // `/compact` with a model kojiro drives: this turn asks for the summary the next
                // turns start from (agents run their own /compact).
                let agentic = set.provider().is_some_and(|p| p.backend.is_acp());
                if let Some((id, q)) = question.as_ref().filter(|(_, q)| !agentic && llm::is_compact(q))
                    && let Some(m) = c.msgs.iter_mut().find(|m| m.id == *id)
                {
                    let focus = q.trim_start().trim_start_matches("/compact").trim();
                    m.text = crate::prompts::COMPACT.replace("{focus}", &if focus.is_empty() { String::new() } else { format!(" Focus on: {focus}.") });
                    self.turn(c, set, image, effort, vec![]);
                    return Resp::Ok;
                }
                // `@` references (chats and documents) and the passages go into this turn's prompt
                // only; the saved message stays as written. The reply records them all.
                let mut refs = vec![];
                if let Some((id, q)) = question {
                    let mut extra = vec![];
                    for (kind, rid, page) in crate::store::Ref::links(&q) {
                        if let Some((label, text)) = self.referenced(&kind, rid, page).await {
                            let what = if kind == "chat" { format!("chat “{label}” (chat {rid})") } else { format!("document “{label}” (doc {rid}{})", if page > 0 { format!(", page {page}") } else { String::new() }) };
                            extra.push(format!("The user referenced the {what}; its text is attached here, already in your context:\n{text}"));
                            refs.push(crate::store::Ref { kind, id: rid, label, page });
                        }
                    }
                    if !sources.is_empty() {
                        let block: Vec<String> = sources.iter().enumerate().map(|(i, s)| format!("[{}] {}, page {} (doc {}):\n{}", i + 1, file_name(&s.2), s.1, s.0, s.3)).collect();
                        extra.push(crate::prompts::SOURCES.replace("{sources}", &block.join("\n\n")));
                        refs.extend(sources.iter().map(|s| crate::store::Ref { kind: "passage".into(), id: s.0, label: file_name(&s.2), page: s.1 }));
                    }
                    if let (false, Some(m)) = (extra.is_empty(), c.msgs.iter_mut().find(|m| m.id == id)) {
                        m.text = format!("{}\n\n{}", m.text, extra.join("\n\n"));
                    }
                }
                let tx_refs = refs.clone();
                self.turn(c, set, image, effort, sources.into_iter().map(|(doc, page, path, _)| (doc, page, path)).collect());
                if !tx_refs.is_empty()
                    && let Some(r) = lock(&self.live).get(&chat)
                {
                    r.tx.send(Ev::Refs(tx_refs)).ok();
                }
                Resp::Ok
            }
            Req::Command { chat, text } => {
                let Some(agent) = self.agent(&Settings::load()) else { return Resp::Err("the active provider is not an agent".into()) };
                let c = self.chat(chat).await.ok().flatten().unwrap_or_else(|| Chat { id: chat, ..Chat::new() });
                let (tx, mut rx) = mpsc::unbounded_channel();
                let turn = Turn::command(&c, text.clone(), tx);
                let head = turn.head;
                agent.prompt(turn);
                // ACP doesn't say whether a command is the harness's (`/context`, `/cost`: text
                // for the side pane) or the model's (a skill, a custom command, an MCP prompt: a
                // message). The turn does: once the model reasons, calls a tool, plans or reports
                // usage (harness commands report none), the command becomes a message of the chat
                // and the rest streams as its reply.
                let (k, set) = (self.clone(), Settings::load());
                tokio::spawn(async move {
                    let mut seen: Vec<Ev> = vec![];
                    let mut live: Option<mpsc::UnboundedSender<Ev>> = None;
                    while let Some(ev) = rx.recv().await {
                        if let Some(ltx) = &live {
                            ltx.send(ev).ok(); // the pump finishes the reply on Done
                            continue;
                        }
                        if matches!(ev, Ev::Thought(_) | Ev::Step(_) | Ev::Plan(_) | Ev::Usage { .. } | Ev::Tokens(_)) && lock(&k.live).get(&chat).is_none() {
                            let mut c = k.current(chat).await.unwrap_or_else(|| Chat { id: chat, ..Chat::new() });
                            if c.msgs.is_empty() {
                                c.title = text.chars().take(60).collect();
                            }
                            c.push_with_id(head, c.head, Role::User, text.clone(), vec![], None);
                            k.save(c);
                            agent.adopt(head);
                            let (ltx, lrx) = mpsc::unbounded_channel();
                            let partial = Partial { started: now(), ..Default::default() };
                            lock(&k.live).insert(chat, Running { partial, files: vec![], parent: Some(head), sources: vec![], tx: ltx.clone(), job: None });
                            k.publish_live();
                            tokio::spawn(k.clone().pump(chat, lrx, set.clone()));
                            for e in seen.drain(..).chain([ev]) {
                                ltx.send(e).ok();
                            }
                            k.emit(Event::Output { chat, ev: Ev::Delta("\n\n*Answered in the chat.*".into()) });
                            k.emit(Event::Output { chat, ev: Ev::Done(Ok(())) });
                            live = Some(ltx);
                            continue;
                        }
                        let done = matches!(ev, Ev::Done(_));
                        seen.push(ev.clone());
                        k.emit(Event::Output { chat, ev });
                        if done {
                            break;
                        }
                    }
                });
                Resp::Ok
            }
            Req::Cancel(chat) => {
                if let Some(r) = lock(&self.live).get(&chat) {
                    if let Some(j) = &r.job {
                        j.abort();
                    }
                    if let Some(a) = lock(&self.agent).as_ref() {
                        a.cancel(chat);
                    }
                    r.tx.send(Ev::Done(Ok(()))).ok();
                }
                Resp::Ok
            }
            Req::Live(chat) => Resp::Live(lock(&self.live).get(&chat).map(|r| r.partial.clone())),
            Req::Agent => Resp::Agent(self.agent(&Settings::load()).map(|a| a.state.borrow().clone()).unwrap_or_default()),
            Req::SetMode(id) => self.with_agent(|a| a.set_mode(id)),
            Req::SetConfig(id, v) => self.with_agent(|a| a.set_config(id, v)),
            Req::Found => Resp::Chats(lock(&self.found).clone()),
            Req::Import(ids) => {
                let picked: Vec<Chat> = {
                    let mut found = lock(&self.found);
                    let (picked, rest) = std::mem::take(&mut *found).into_iter().partition(|c| ids.contains(&c.id));
                    *found = rest;
                    picked
                };
                for c in picked {
                    self.save(c);
                }
                self.emit(Event::Found(lock(&self.found).len()));
                Resp::Ok
            }
            Req::Scan => {
                self.clone().rescan().await;
                Resp::Ok
            }
            Req::Status => {
                let db_bytes = ["kojiro.db", "kojiro.db-wal"].iter().filter_map(|f| dir().join(f).metadata().ok()).map(|m| m.len()).sum();
                let live = lock(&self.live).keys().copied().collect();
                let embedded = self.read(Op::Progress).await.unwrap_or_default();
                let set = Settings::load().distill;
                let last = lock(&self.distilled).0.clone();
                let distill = match (set.enabled, &set.engine) {
                    (false, _) => "off (settings.json › distill)".into(),
                    (true, None) => "on, but no engine (settings.json › distill.engine)".into(),
                    (true, Some(e)) => format!("{} · quiet {} min · ≤{}/h{}", e.name(), set.quiet_minutes, set.per_hour, if last.is_empty() { String::new() } else { format!(" · last: {last}") }),
                };
                let roots = self.read(Op::Roots).await.unwrap_or_default();
                let reading = (roots.iter().map(|r| r.text + r.vision + r.wanted).sum(), roots.iter().map(|r| r.waiting).sum());
                let files_bytes = std::fs::read_dir(dir().join("files")).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum();
                let docs_bytes = dir_size(&dir().join("docs"));
                let watched = crate::scan::roots().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
                Resp::Status(Status {
                    pid: std::process::id(),
                    started: self.started,
                    chats: lock(&self.index).len(),
                    db_bytes,
                    synced: db::synced(),
                    live,
                    embedded,
                    distill,
                    files_bytes,
                    docs_bytes,
                    roots: roots.len(),
                    reading,
                    watched,
                    found: lock(&self.found).len(),
                    maintained: lock(&self.maintained).clone(),
                    embed_on: Settings::load().embed.enabled,
                })
            }
            Req::Shutdown => {
                // Write what is staged, and wait until the writer got through it.
                self.flush(true);
                self.read(|r| Op::Get(Uuid::nil(), r)).await.ok();
                self.stop.store(true, Ordering::Relaxed);
                Resp::Ok
            }
        }
    }

    /// Deletes a chat (a client's, or a peer's tombstone): its rows, and the memories only it held
    /// when the distiller is set to forget them.
    async fn delete_chat(&self, id: Uuid) {
        // The memories only this chat held, asked before the delete takes their sources.
        let orphans = self.read(|r| Op::Orphans(id, r)).await.unwrap_or_default();
        lock(&self.index).remove(&id);
        lock(&self.hot).remove(&id);
        self.ops.send(Op::Delete(id)).ok();
        self.peer_dirty.store(true, Ordering::Relaxed);
        self.emit(Event::Deleted(id));
        let set = Settings::load().distill;
        if set.forget_on_delete && !orphans.is_empty() {
            let ops = self.ops.clone();
            tokio::spawn(async move {
                for memory in orphans {
                    let r = distill::forget(&set, &memory).await;
                    let error = r.err().map(|e| format!("{e:#}"));
                    ops.send(Op::Logged(db::LogEntry { chat: id, op: if error.is_some() { "error" } else { "forget" }, memory: Some(memory), title: "deleted with its chat".into(), error })).ok();
                }
            });
        }
    }

    /// Syncs with every configured peer (or the one named): a line per peer.
    async fn peer_sync(&self, only: Option<&str>) -> String {
        let Some(engine) = self.peers.clone() else { return "peer sync is unavailable (see the kernel log)".into() };
        let set = Settings::load().peers;
        let list: Vec<_> = set.list.iter().filter(|p| only.is_none_or(|n| p.name.eq_ignore_ascii_case(n))).collect();
        if list.is_empty() {
            return match only {
                Some(n) => format!("no peer named {n:?} (kojiro sync add)"),
                None => "no peers configured (kojiro sync add <name> <ws://host:port>)".into(),
            };
        }
        self.peer_dirty.store(false, Ordering::Relaxed);
        let (mut lines, mut pulled, mut error) = (vec![], false, None);
        for p in list {
            match engine.sync_with(self, p).await {
                Ok(r) => {
                    pulled |= r.applied > 0;
                    lines.push(format!("{}: {r}", p.name));
                }
                Err(e) => {
                    error = Some(format!("{}: {e:#}", p.name));
                    lines.push(format!("{}: {e:#}", p.name));
                }
            }
        }
        self.emit(Event::Synced { pulled, error });
        lines.join("\n")
    }

    /// (Re)starts serving peers on `peers.listen`; stops when it's unset.
    fn serve_peers(self: &Arc<Self>) -> String {
        if let Some((_, h)) = lock(&self.serving).take() {
            h.abort();
        }
        let set = Settings::load().peers;
        let (Some(listen), Some(engine)) = (set.listen.clone(), self.peers.clone()) else { return "not serving".into() };
        let k = self.clone();
        let addr = listen.clone();
        let task = tokio::spawn(async move {
            if let Err(e) = crate::peer::serve(engine, k, addr.clone(), set.secret()).await {
                eprintln!("peer sync: serving on {addr}: {e:#}");
            }
        });
        *lock(&self.serving) = Some((listen.clone(), task.abort_handle()));
        format!("serving on {listen}")
    }

    /// One background question to an engine: an OpenAI-compatible endpoint, or an ACP agent in a
    /// throwaway session whose streamed reply is collected.
    pub async fn ask(&self, engine: &crate::store::Engine, q: &Ask<'_>) -> Result<String> {
        use crate::store::Engine;
        match engine {
            Engine::Openai { base, key, model } => engine::openai(base, key, model, q).await,
            Engine::Acp { provider } => {
                let set = Settings::load();
                let p = set.providers.iter().find(|p| &p.name == provider).ok_or_else(|| anyhow::anyhow!("no provider {provider:?}"))?;
                let key = Acp::key_for(p).ok_or_else(|| anyhow::anyhow!("{provider} is not an ACP agent"))?;
                let agent = {
                    let mut engines = lock(&self.engines);
                    let stale = engines.get(&key).is_none_or(|(a, used)| !a.alive() || *used >= AGENT_REQUESTS);
                    if stale {
                        let a = Acp::for_provider(&tokio::runtime::Handle::current(), p, &Default::default()).ok_or_else(|| anyhow::anyhow!("{provider} is not an ACP agent"))?;
                        engines.insert(key.clone(), (a, 0));
                    }
                    let (a, used) = engines.get_mut(&key).expect("inserted above");
                    *used += 1;
                    a.clone()
                };
                let (tx, mut rx) = mpsc::unbounded_channel();
                let id = Uuid::new_v4();
                // A tip no session has seen: always a fresh session, never reused by the next
                // request (an ephemeral turn with no tip would leave its session to the next one).
                agent.prompt(Turn { chat: id, prev_user: Some(Uuid::new_v4()), head: id, transcript: String::new(), latest: engine::for_agent(q), media: q.images.clone(), tx, ephemeral: true, cwd: None });
                let mut text = String::new();
                let collect = async {
                    while let Some(ev) = rx.recv().await {
                        match ev {
                            Ev::Delta(t) => text.push_str(&t),
                            Ev::Done(r) => return r.map_err(anyhow::Error::msg),
                            _ => {}
                        }
                    }
                    // The connection records why it ended just after it drops the turn.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let why = agent.state.borrow().error.clone().unwrap_or_else(|| "no reason given".into());
                    anyhow::bail!("{provider} went away: {why}")
                };
                tokio::time::timeout(Duration::from_secs(600), collect).await.map_err(|_| anyhow::anyhow!("{provider} took over 10 minutes"))??;
                Ok(text)
            }
        }
    }

    /// The connection for the active provider when it is an agent. One at a time, replaced when
    /// the provider changes or the agent died; its state changes are broadcast.
    fn agent(&self, set: &Settings) -> Option<Acp> {
        let key = set.provider().and_then(Acp::key_for);
        let mut agent = lock(&self.agent);
        if agent.as_ref().map(|a| (&a.command, a.alive())) != key.as_ref().map(|k| (k, true)) {
            *agent = set.provider().and_then(|p| Acp::for_provider(&tokio::runtime::Handle::current(), p, &set.mcp_servers));
            let (mut state, events) = (agent.as_ref().map(|a| a.state.clone()), self.events.clone());
            events.send(Event::Agent(Default::default())).ok();
            tokio::spawn(async move {
                while let Some(rx) = state.as_mut()
                    && rx.changed().await.is_ok()
                {
                    events.send(Event::Agent(rx.borrow().clone())).ok();
                }
            });
        }
        agent.clone()
    }

    fn with_agent(&self, f: impl FnOnce(&Acp)) -> Resp {
        match lock(&self.agent).as_ref() {
            Some(a) => {
                f(a);
                Resp::Ok
            }
            None => Resp::Err("no agent connected".into()),
        }
    }

    /// Starts the reply to `c`'s current branch; events stream until `finish` saves it.
    fn turn(self: &Arc<Self>, c: Chat, set: Settings, image: bool, effort: Option<&'static str>, sources: Vec<(Uuid, usize, String)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let job = match self.agent(&set) {
            Some(a) => {
                match Turn::for_chat(&c, tx.clone()) {
                    Some(t) => a.prompt(t),
                    None => drop(tx.send(Ev::Done(Err("nothing to send".into())))),
                }
                None
            }
            None => Some(tokio::spawn(llm::run(set.clone(), c.clone(), image, effort, tx.clone())).abort_handle()),
        };
        let partial = Partial { started: now(), ..Default::default() };
        lock(&self.live).insert(c.id, Running { partial, files: vec![], parent: c.head, sources, tx, job });
        self.publish_live();
        tokio::spawn(self.clone().pump(c.id, rx, set));
    }

    async fn pump(self: Arc<Self>, chat: Uuid, mut rx: mpsc::UnboundedReceiver<Ev>, set: Settings) {
        while let Some(ev) = rx.recv().await {
            if let Some(r) = lock(&self.live).get_mut(&chat) {
                match &ev {
                    Ev::Delta(t) => r.partial.text.push_str(t),
                    Ev::Thought(t) => r.partial.thought.push_str(t),
                    Ev::Step(s) => crate::store::Step::upsert_at(&mut r.partial.steps, s.clone(), r.partial.text.len()),
                    Ev::Plan(p) => r.partial.plan = p.clone(),
                    Ev::Refs(x) => r.partial.refs = x.clone(),
                    Ev::File(f) => r.files.push(f.clone()),
                    Ev::Usage { .. } | Ev::Tokens(_) | Ev::Done(_) => {}
                }
            }
            let done = match &ev {
                Ev::Done(r) => Some(r.clone()),
                _ => None,
            };
            self.emit(Event::Live { chat, ev });
            if let Some(r) = done {
                return self.finish(chat, r, &set).await;
            }
        }
    }

    /// Appends the reply (with the error, if the turn failed) and saves the chat; a chat's first
    /// reply also gets a title and folder when `auto_sort` is on.
    async fn finish(self: &Arc<Self>, chat: Uuid, r: Result<(), String>, set: &Settings) {
        let Some(run) = lock(&self.live).remove(&chat) else { return };
        self.publish_live();
        let mut text = run.partial.text;
        if let Err(e) = r {
            text += &format!("\n\n> **Error:** {e}");
        }
        // The sources the reply cites, as links the apps open at the page.
        let cited: Vec<String> = run
            .sources
            .iter()
            .enumerate()
            .filter(|(i, _)| text.contains(&format!("[{}]", i + 1)))
            .map(|(i, (doc, page, path))| format!("[{}] [{} · p.{page}](kojiro://doc/{doc}/{page})", i + 1, file_name(path)))
            .collect();
        if !cited.is_empty() {
            text += &format!("\n\n---\n**Sources**\n\n{}", cited.join("  \n"));
        }
        let Some(mut c) = self.current(chat).await else { return }; // deleted while generating
        let id = c.push(run.parent, Role::Assistant, text, run.files, None);
        if let Some(m) = c.msgs.iter_mut().find(|m| m.id == id) {
            m.thought = run.partial.thought;
            (m.steps, m.plan, m.refs) = (run.partial.steps, run.partial.plan, run.partial.refs);
        }
        let first = c.msgs.len() == 2;
        self.save(c.clone());
        if first && set.auto_sort {
            let (k, set) = (self.clone(), set.clone());
            tokio::spawn(async move {
                let Some((title, folder)) = llm::classify(&set, &c).await else { return };
                if let Some(mut c) = k.current(chat).await {
                    (c.title, c.folder) = (title, folder);
                    k.save(c);
                }
            });
        }
    }

    /// The stored chat with the index's title, folder and pin, which a client may have changed
    /// while a turn was running (their saves are queued, the index is already current).
    async fn current(&self, chat: Uuid) -> Option<Chat> {
        let mut c = self.chat(chat).await.ok().flatten()?;
        let m = lock(&self.index).get(&chat).cloned()?;
        (c.title, c.folder, c.pinned) = (m.title, m.folder, m.pinned);
        Some(c)
    }

    /// Reads the harness histories that changed since the last scan. Sessions folded into a fork
    /// tree replace their old copies; imported conversations take their new messages; the rest
    /// are offered as found.
    async fn rescan(self: Arc<Self>) {
        let Ok(Some((found, absorbed))) = tokio::task::spawn_blocking(scan::scan_changes).await else { return };
        for id in absorbed {
            lock(&self.hot).remove(&id);
            if lock(&self.index).remove(&id).is_some() {
                self.ops.send(Op::Delete(id)).ok();
                self.emit(Event::Deleted(id));
            }
        }
        let (known, new): (Vec<Chat>, Vec<Chat>) = found.into_iter().flat_map(|(_, c)| c).partition(|c| self.known(&c.id));
        // Sessions of chats deleted in kojiro stay deleted.
        let gone = if new.is_empty() { HashSet::new() } else { self.read(|r| Op::Deleted(new.iter().map(|c| c.id).collect(), r)).await.unwrap_or_default() };
        let new: Vec<Chat> = new.into_iter().filter(|c| !gone.contains(&c.id)).collect();
        let mut local = Vec::new();
        for c in &known {
            local.extend(self.current(c.id).await);
        }
        let (changed, _) = io::merge(&local, known);
        for c in changed {
            self.stage(c);
        }
        // New sessions come in by default (their ids make later scans merge, not duplicate);
        // with `review_found` they wait in the found list for a yes.
        let new = if Settings::load().review_found {
            new
        } else {
            for c in new {
                self.save(c);
            }
            vec![]
        };
        // Clients refetch the found list on `Found`: only say so when its members changed.
        let ids: HashSet<Uuid> = new.iter().map(|c| c.id).collect();
        let same = lock(&self.found).iter().map(|c| c.id).collect::<HashSet<_>>() == ids;
        let n = new.len();
        *lock(&self.found) = new;
        if !same {
            self.emit(Event::Found(n));
        }
    }

    /// The chunks closest in meaning to `query`, or none when embeddings are off or the embedder
    /// doesn't answer in time (text matches still work).
    async fn meaning(&self, query: &str, limit: usize) -> Vec<Hit> {
        let cfg = Settings::load().embed;
        if !cfg.enabled {
            return vec![];
        }
        let embedded = tokio::time::timeout(Duration::from_secs(8), Embedder::new(&cfg).embed(&[query.to_string()])).await;
        let Ok(Ok(mut v)) = embedded else { return vec![] };
        let v = v.remove(0);
        let near = self.read(|r| Op::Nearest(v.clone(), limit, r)).await.unwrap_or_default();
        // A message of a word or two ("hi") sits close to every query: leave those to the words.
        let mut hits: Vec<(f64, Hit)> = near
            .into_iter()
            .filter(|(.., snippet)| snippet.chars().count() >= 16)
            .map(|(chat, msg, d, snippet)| (d, Hit { source: Source::Chat { chat, msg: Some(msg) }, snippet, how: How::Meaning, score: 0. }))
            .collect();
        let pages = self.read(|r| Op::NearestDocs(v, limit, r)).await.unwrap_or_default();
        let paths: HashMap<Uuid, String> = self.read(|r| Op::DocPaths(pages.iter().map(|p| p.0).collect(), r)).await.unwrap_or_default().into_iter().collect();
        for (doc, page, d, start) in pages {
            let (Some(path), Some(text)) = (paths.get(&doc), docs::read_page(doc, page)) else { continue };
            let snippet = text.chars().skip(start).take(240).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
            hits.push((d, Hit { source: Source::Doc { doc, page, path: path.clone() }, snippet, how: How::Meaning, score: 0. }));
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0)); // chats and pages, by distance
        hits.into_iter().take(limit).map(|(_, h)| h).collect()
    }

    /// A page's text: as kojiro read it (vision for scans and formulas), else straight from the
    /// file (`docs::quick_page`), so any document can be opened without reading it first.
    async fn any_page(&self, doc: Uuid, page: usize) -> Option<String> {
        if let Some(t) = docs::read_page(doc, page) {
            return Some(t);
        }
        let path = self.read(|r| Op::DocPaths(vec![doc], r)).await.ok()?.pop()?.1;
        // Opened before being read: read it properly now (vision for formulas and scans), so the
        // next access is exact; meanwhile the text layer.
        self.ops.send(Op::QueueDoc(doc)).ok();
        tokio::task::spawn_blocking(move || docs::quick_page(doc, std::path::Path::new(&path), page)).await.ok().flatten()
    }

    /// A whole document from page `from`, every page marked, up to 80,000 characters (about 20k
    /// tokens); past that it says which page to continue from.
    async fn document(&self, doc: Uuid, from: usize) -> Option<String> {
        const MAX: usize = 80_000;
        let path = self.read(|r| Op::DocPaths(vec![doc], r)).await.ok()?.pop()?.1;
        let total = docs::Kind::of(&path).and_then(|k| docs::pages(std::path::Path::new(&path), k).ok()).unwrap_or(1);
        let mut out = format!("{} (doc {doc}), {total} page{}\n\n", file_name(&path), if total == 1 { "" } else { "s" });
        for p in from..=total {
            let text = self.any_page(doc, p).await.unwrap_or_else(|| "(no text: an image or a scan not read yet)".into());
            if out.len() + text.len() > MAX && p > from {
                out += &format!("\n[stopped before page {p} of {total}: read_document with from = {p} continues]");
                return Some(out);
            }
            out += &format!("[page {p}]\n{}\n\n", text.trim());
        }
        out += "[end of the document]";
        Some(out)
    }

    /// A referenced chat (its transcript) or document (a page, or its first pages), cut to 12,000
    /// characters (a chat keeps its end): (label, text).
    async fn referenced(&self, kind: &str, id: Uuid, page: usize) -> Option<(String, String)> {
        const MAX: usize = 12_000;
        match kind {
            "chat" => {
                let c = self.chat(id).await.ok().flatten()?;
                let md = crate::io::to_markdown(&c);
                let n = md.chars().count();
                Some((c.title.clone(), md.chars().skip(n.saturating_sub(MAX)).collect()))
            }
            _ => {
                let path = self.read(|r| Op::DocPaths(vec![id], r)).await.ok()?.pop()?.1;
                let total = docs::Kind::of(&path).and_then(|k| docs::pages(std::path::Path::new(&path), k).ok()).unwrap_or(1);
                let pages: Vec<usize> = if page > 0 { vec![page] } else { (1..=total.min(200)).collect() };
                let mut text = String::new();
                let mut last = 0;
                for p in pages {
                    if let Some(t) = self.any_page(id, p).await {
                        text += &format!("[page {p}]\n{t}\n\n");
                        last = p;
                    }
                    if text.chars().count() > MAX {
                        break;
                    }
                }
                if text.is_empty() {
                    text = "(no text: scanned or image pages kojiro hasn't read yet)".into();
                }
                let mut text: String = text.chars().take(MAX).collect();
                if page == 0 && last < total {
                    text += &format!("\n\n(doc {id}: {total} pages, the text above stops at page {last}; the kojiro tool read_document reads the whole document, from any page)");
                }
                Some((file_name(&path), text))
            }
        }
    }

    /// Passages from the knowledge folders close in meaning to `query`, best first, at most 5,
    /// one per page: (doc, page, path, ~900 characters around the matching chunk).
    async fn sources(&self, query: &str) -> Vec<(Uuid, usize, String, String)> {
        let cfg = Settings::load().embed;
        let Ok(Ok(mut v)) = tokio::time::timeout(Duration::from_secs(8), Embedder::new(&cfg).embed(&[query.to_string()])).await else { return vec![] };
        let near = self.read(|r| Op::NearestDocs(v.remove(0), 12, r)).await.unwrap_or_default();
        let mut seen = HashSet::new();
        let near: Vec<(Uuid, usize, f64, String)> = near
            .into_iter()
            .filter(|(_, _, d, _)| *d < CITE_DISTANCE)
            .filter_map(|(doc, page, d, start)| {
                let text = docs::read_page(doc, page)?;
                let chunk = text.chars().skip(start).take(embed::CHUNK).filter(|c| !c.is_whitespace()).count();
                (chunk >= CITE_MIN_TEXT).then(|| (doc, page, d, text.chars().skip(start.saturating_sub(200)).take(900).collect()))
            })
            .collect();
        let best = near.first().map_or(f64::MAX, |n| n.2);
        let picked: Vec<_> = near.into_iter().filter(|(_, _, d, _)| *d < best + CITE_MARGIN).filter(|(doc, page, ..)| seen.insert((*doc, *page))).take(5).collect();
        let paths: HashMap<Uuid, String> = self.read(|r| Op::DocPaths(picked.iter().map(|p| p.0).collect(), r)).await.unwrap_or_default().into_iter().collect();
        picked.into_iter().filter_map(|(doc, page, _, passage)| Some((doc, page, paths.get(&doc)?.clone(), passage))).collect()
    }

    /// Document pages that contain the query's words.
    async fn doc_words(&self, query: &str, limit: usize) -> Vec<Hit> {
        let q = query.to_string();
        let found = tokio::task::spawn_blocking(move || docs::grep(&q, limit)).await.unwrap_or_default();
        let paths: HashMap<Uuid, String> = self.read(|r| Op::DocPaths(found.iter().map(|f| f.0).collect(), r)).await.unwrap_or_default().into_iter().collect();
        found
            .into_iter()
            .filter_map(|(doc, page, line)| Some(Hit { source: Source::Doc { doc, page, path: paths.get(&doc)?.clone() }, snippet: line, how: How::Text, score: 0. }))
            .collect()
    }

    /// Embeds a batch of waiting messages. Returns how many messages it took.
    async fn embed_batch(&self, cfg: &crate::store::Embed) -> Result<usize> {
        let todo = self.read(|r| Op::Pending(16, r)).await?;
        if todo.is_empty() {
            return Ok(0);
        }
        let pieces: Vec<Vec<(usize, String)>> = todo.iter().map(|(_, _, text)| embed::chunks(text)).collect();
        let texts: Vec<String> = pieces.iter().flatten().map(|(_, t)| t.clone()).collect();
        let embedder = Embedder::new(cfg);
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(32) {
            vectors.extend(embedder.embed(batch).await?);
        }
        let mut vectors = vectors.into_iter();
        for ((chat, msg, text), parts) in todo.iter().zip(pieces) {
            let chunks = parts.into_iter().map(|(start, _)| (start, vectors.next().expect("one vector per chunk"))).collect();
            self.ops.send(Op::Embedded { chat: *chat, msg: *msg, len: text.len(), chunks }).ok();
        }
        Ok(todo.len())
    }

    /// Distills one chat: what is new since its last pass becomes memories and notes, minus
    /// what repeats earlier knowledge. The outcome is broadcast and kept for `Status`.
    async fn distill(&self, chat: Uuid, set: &Settings) {
        let r = self.distill_chat(chat, set).await;
        let title = lock(&self.index).get(&chat).map(|m| m.title.clone()).unwrap_or_default();
        let (memories, notes, error) = match r {
            Ok((m, n)) => (m, n, None),
            Err(e) => (0, 0, Some(format!("{e:#}"))),
        };
        if let Some(e) = &error {
            self.log(chat, "error", None, &title, Some(e.clone()));
        }
        let summary = match &error {
            Some(e) => format!("“{title}” failed: {e}"),
            None => format!("“{title}”: {memories} memories, {notes} notes"),
        };
        eprintln!("kernel: distilled {summary}");
        let mut d = lock(&self.distilled);
        d.0 = summary;
        d.1.push(Instant::now());
        drop(d);
        self.emit(Event::Distilled { chat, memories, notes, error });
    }

    async fn distill_chat(&self, chat: Uuid, set: &Settings) -> Result<(usize, usize)> {
        let c = self.chat(chat).await?.ok_or_else(|| anyhow::anyhow!("no chat {chat}"))?;
        let since = self.read(|r| Op::Upto(chat, r)).await?;
        if c.thread().iter().all(|m| m.created <= since) {
            self.ops.send(Op::Distilled(chat, c.updated)).ok();
            return Ok((0, 0)); // nothing new on the branch: no model call
        }
        let engine = set.distill.engine.as_ref().ok_or_else(|| anyhow::anyhow!("no distiller engine (settings.json › distill.engine)"))?;
        let (system, text) = distill::extraction(&c, since);
        let items = distill::parse(&self.ask(engine, &Ask { system, text, images: vec![], json: true }).await?)?;
        let embedder = Embedder::new(&set.embed);
        let (mut memories, mut notes) = (0, 0);
        for item in items {
            let v = embedder.embed(&[format!("{}\n{}", item.title, item.content)]).await?.remove(0);
            let near = self.read(|r| Op::Nearby(v.clone(), 5, r)).await?;
            // Close to something already kept (distance < 0.12, similarity > 0.88): a repeat.
            if let Some((_, earlier)) = near.first().filter(|(d, _)| *d < 0.12) {
                eprintln!("kernel: distiller skipped “{}” (repeats “{}”)", item.title, earlier.title);
                self.log(chat, "skip", None, &item.title, None);
                continue;
            }
            if item.kind == "note" {
                notes += 1;
            } else {
                memories += 1;
            }
            // Update phase (Mem0): related memories (distance < 0.35) go back to the model, which
            // adds, merges into one, retires a contradicted one, or skips.
            let related: Vec<db::Kept> = near.into_iter().filter(|(d, k)| *d < 0.35 && k.kind != "note" && k.memory.is_some()).map(|(_, k)| k).collect();
            let decision = if related.is_empty() {
                distill::Decision::Add
            } else {
                let existing: Vec<(String, String)> = related.iter().map(|k| (k.title.clone(), k.content.clone())).collect();
                let (system, text) = distill::update_request(&item, &existing);
                distill::decision(&self.ask(engine, &Ask { system, text, images: vec![], json: true }).await?, related.len())?
            };
            let add = match decision {
                distill::Decision::Skip => {
                    self.log(chat, "skip", None, &item.title, None);
                    false
                }
                distill::Decision::Update(i, title, content) => {
                    let k = &related[i];
                    distill::update(&set.distill, k.memory.as_deref().expect("related memories have ids"), &title, &content, &distill::from_chat(&c)).await?;
                    let embedding = embedder.embed(&[format!("{title}\n{content}")]).await?.remove(0);
                    self.log(chat, "update", k.memory.clone(), &title, None);
                    self.ops.send(Op::Relearned { id: k.id.clone(), chat, title, content, embedding }).ok();
                    false
                }
                distill::Decision::Forget(i) => {
                    let k = &related[i];
                    distill::forget(&set.distill, k.memory.as_deref().expect("related memories have ids")).await?;
                    self.log(chat, "forget", k.memory.clone(), &k.title, None);
                    self.ops.send(Op::Unlearned(k.id.clone())).ok();
                    true
                }
                distill::Decision::Add => true,
            };
            if add {
                let memory = distill::memorize(&set.distill, &item, &distill::from_chat(&c)).await?;
                self.log(chat, "add", memory.clone(), &item.title, None);
                self.ops.send(Op::Learned(db::Knowledge { chat, kind: item.kind, title: item.title, content: item.content, memory, embedding: v })).ok();
            }
        }
        self.ops.send(Op::Distilled(chat, c.updated)).ok();
        Ok((memories, notes))
    }

    /// Harness chats imported before chats had folders: their folder from the session file's
    /// first records (`cwd`). Runs once per start; a chat that has one is skipped.
    async fn backfill_cwd(self: Arc<Self>) {
        let todo: Vec<Uuid> = lock(&self.index).values().filter(|m| m.harness && m.cwd.is_none()).map(|m| m.id).collect();
        let mut done = 0;
        for id in todo {
            let Ok(Some(mut c)) = self.chat(id).await else { continue };
            let Some(src) = c.source.clone() else { continue };
            let cwd = tokio::task::spawn_blocking(move || {
                use std::io::BufRead;
                let f = std::fs::File::open(&src).ok()?;
                std::io::BufReader::new(f).lines().take(200).map_while(Result::ok).find_map(|l| serde_json::from_str::<serde_json::Value>(&l).ok()?["cwd"].as_str().map(String::from))
            })
            .await
            .ok()
            .flatten();
            if let Some(cwd) = cwd {
                c.cwd = Some(cwd);
                self.save(c);
                done += 1;
            }
        }
        if done > 0 {
            eprintln!("kernel: {done} imported chats got their working folder");
        }
    }

    fn log(&self, chat: Uuid, op: &'static str, memory: Option<String>, title: &str, error: Option<String>) {
        self.ops.send(Op::Logged(db::LogEntry { chat, op, memory, title: title.to_string(), error })).ok();
    }

    /// Reclaims space: orphaned rows (vectors, pages, what the distiller kept from deleted chats),
    /// page text of documents that are gone, attachments no message refers to; then the WAL folds
    /// back. A summary of what went.
    async fn compact(&self) -> Result<String> {
        let size = || ["kojiro.db", "kojiro.db-wal"].iter().filter_map(|f| dir().join(f).metadata().ok()).map(|m| m.len()).sum::<u64>();
        let before = size();
        self.flush(true);
        let (rows, docs) = self.read(Op::Compact).await?;
        let keep: HashSet<String> = docs.iter().map(Uuid::to_string).collect();
        let mut dirs = 0;
        for e in std::fs::read_dir(dir().join("docs")).into_iter().flatten().flatten() {
            if !keep.contains(&*e.file_name().to_string_lossy()) && std::fs::remove_dir_all(e.path()).is_ok() {
                dirs += 1;
            }
        }
        // Attachments: an hour's grace, for a message being written.
        let used = self.read(Op::FilePaths).await?;
        let (mut files, mut freed) = (0, 0u64);
        for e in std::fs::read_dir(dir().join("files")).into_iter().flatten().flatten() {
            let path = e.path().to_string_lossy().into_owned();
            let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(3600));
            if old && !used.contains(&path) {
                let len = e.metadata().map_or(0, |m| m.len());
                if std::fs::remove_file(e.path()).is_ok() {
                    (files, freed) = (files + 1, freed + len);
                }
            }
        }
        let mb = |b: u64| b as f64 / 1e6;
        let report = format!("{rows} orphaned rows, {dirs} page folders and {files} attachments ({:.1} MB) removed · database {:.1} MB → {:.1} MB", mb(freed), mb(before), mb(size()));
        *lock(&self.maintained) = Some((now(), report.clone()));
        Ok(report)
    }

    /// Brings every root's documents up to date with its folder: new and changed files are
    /// (re)queued page by page, deleted ones dropped. Unchanged files cost a stat.
    async fn sync_roots(self: Arc<Self>) {
        let max = Settings::load().vision.max_mb * 1024 * 1024;
        for root in self.read(Op::Roots).await.unwrap_or_default() {
            let path = std::path::PathBuf::from(&root.path);
            let p = path.clone();
            let files = tokio::task::spawn_blocking(move || docs::scan(&p, max)).await.unwrap_or_default();
            let known: HashMap<String, (Uuid, u64, u64)> = self.read(|r| Op::Manifest(root.name.clone(), r)).await.unwrap_or_default().into_iter().map(|(id, rel, size, mtime)| (rel, (id, size, mtime))).collect();
            let present: HashSet<&String> = files.iter().map(|(rel, ..)| rel).collect();
            for (rel, (id, ..)) in &known {
                if !present.contains(rel) {
                    self.ops.send(Op::DocGone(*id)).ok();
                }
            }
            for (rel, size, mtime) in files {
                if known.get(&rel).is_some_and(|(_, s, m)| *s == size && *m == mtime) {
                    continue;
                }
                let Some(kind) = docs::Kind::of(&rel) else { continue };
                let file = path.join(&rel);
                let id = docs::id(&file);
                let pages = match tokio::task::spawn_blocking(move || docs::pages(&file, kind)).await {
                    Ok(Ok(n)) => n,
                    _ => continue, // unreadable: tried again when it changes
                };
                self.ops.send(Op::DocSet { id, root: root.name.clone(), rel, kind: kind.name().into(), size, mtime, pages }).ok();
            }
        }
    }

    /// Reads one page: its text (text layer, or a vision model when the page needs one), kept as
    /// Markdown beside the database, then chunked and embedded. A page that can't be read is
    /// marked with the error and skipped; an embedder that is down pauses the reader instead.
    async fn read_page(&self, job: &db::PageJob, set: &Settings, pdf: &mut OpenPdf) -> Result<()> {
        let (text, how) = match self.page_text(job, set, pdf).await {
            Ok(t) => t,
            Err(e) => {
                self.ops.send(Op::PageDone { doc: job.doc, page: job.page, how: format!("error: {e:#}"), chunks: vec![] }).ok();
                return Ok(());
            }
        };
        docs::store_page(job.doc, job.page, &text)?;
        let pieces = embed::chunks(&text);
        let texts: Vec<String> = pieces.iter().map(|(_, t)| t.clone()).collect();
        let embedder = Embedder::new(&set.embed);
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(32) {
            vectors.extend(embedder.embed(batch).await?);
        }
        let chunks = pieces.into_iter().map(|(start, _)| start).zip(vectors).collect();
        self.ops.send(Op::PageDone { doc: job.doc, page: job.page, how: how.into(), chunks }).ok();
        Ok(())
    }

    async fn page_text(&self, job: &db::PageJob, set: &Settings, pdf: &mut OpenPdf) -> Result<(String, &'static str)> {
        let kind = docs::Kind::parse(&job.kind).ok_or_else(|| anyhow::anyhow!("unknown kind {}", job.kind))?;
        let look = |png: Vec<u8>, mime: &str| (mime.to_string(), base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png));
        let ask = |image: (String, String)| async {
            let engine = set.vision.engine.as_ref().expect("checked by the caller");
            let text = format!("Page {} of {}", job.page, job.path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned()));
            self.ask(engine, &Ask { system: crate::prompts::TRANSCRIBE, text, images: vec![image], json: false }).await
        };
        match kind {
            docs::Kind::Pdf => {
                // One document at a time: its bytes and triage are kept until the next one.
                if pdf.as_ref().is_none_or(|(d, ..)| *d != job.doc) {
                    let bytes = Arc::new(tokio::fs::read(&job.path).await?);
                    let b = bytes.clone();
                    let triage = Arc::new(tokio::task::spawn_blocking(move || docs::triage(&b)).await?);
                    *pdf = Some((job.doc, bytes, triage));
                }
                let (_, bytes, triage) = pdf.as_ref().expect("set above");
                let layer = triage.text.get(job.page - 1).cloned().unwrap_or_default();
                if !triage.vision.get(job.page - 1).copied().unwrap_or(true) {
                    return Ok((layer, "text"));
                }
                if set.vision.engine.is_none() {
                    return Ok((layer, "text*"));
                }
                let (b, page, scale) = (bytes.clone(), job.page, set.vision.scale);
                let png = tokio::task::spawn_blocking(move || docs::render(b, page, scale)).await??;
                Ok((ask(look(png, "image/png")).await?, "vision"))
            }
            docs::Kind::Image => {
                if set.vision.engine.is_none() {
                    return Ok((String::new(), "text*"));
                }
                let mime = mime_guess::from_path(&job.path).first_or_octet_stream().to_string();
                Ok((ask(look(tokio::fs::read(&job.path).await?, &mime)).await?, "vision"))
            }
            _ => {
                let path = job.path.clone();
                Ok((tokio::task::spawn_blocking(move || docs::plain(&path, kind)).await??, "text"))
            }
        }
    }

    /// Notes from a fully read document, a few pages per call; like chats, only once per
    /// version of the file, and without repeating earlier notes.
    async fn distill_doc(&self, d: &db::ReadDoc, set: &Settings) -> Result<usize> {
        let engine = set.distill.engine.as_ref().ok_or_else(|| anyhow::anyhow!("no distiller engine"))?;
        let embedder = Embedder::new(&set.embed);
        let pages: Vec<(usize, String)> = (1..=d.pages).filter_map(|n| Some((n, docs::read_page(d.id, n)?))).filter(|(_, t)| !t.trim().is_empty()).collect();
        let mut notes = 0;
        for batch in pages.chunks(6) {
            let (system, text) = distill::doc_extraction(&d.path, batch);
            let items = distill::parse(&self.ask(engine, &Ask { system, text, images: vec![], json: true }).await?)?;
            let from = distill::from_doc(&d.path, batch[0].0, batch[batch.len() - 1].0);
            for item in items {
                let v = embedder.embed(&[format!("{}\n{}", item.title, item.content)]).await?.remove(0);
                if self.read(|r| Op::Nearby(v.clone(), 1, r)).await?.first().is_some_and(|(dist, _)| *dist < 0.12) {
                    continue;
                }
                let memory = distill::memorize(&set.distill, &item, &from).await?;
                self.log(d.id, "add", memory.clone(), &item.title, None);
                notes += 1;
                self.ops.send(Op::Learned(db::Knowledge { chat: d.id, kind: "note".into(), title: item.title, content: item.content, memory, embedding: v })).ok();
            }
        }
        self.ops.send(Op::Distilled(d.id, d.mtime)).ok();
        Ok(notes)
    }

    /// Push + pull behind every pending write. When the remote had changes, the index is
    /// reloaded, keeping entries for chats saved while the sync ran (their writes are queued
    /// behind it; the stored messages already merged by id).
    async fn sync(self: Arc<Self>) {
        let since = now();
        let r = async {
            if !self.read(Op::Sync).await? {
                return Ok(false);
            }
            let fresh = self.read(Op::Index).await?;
            let mut index = lock(&self.index);
            let kept: Vec<Meta> = index.values().filter(|m| m.updated >= since).cloned().collect();
            *index = fresh.into_iter().chain(kept).map(|m| (m.id, m)).collect();
            anyhow::Ok(true)
        };
        let ev = match r.await {
            Ok(pulled) => Event::Synced { pulled, error: None },
            Err(e) => Event::Synced { pulled: false, error: Some(format!("{e:#}")) },
        };
        self.emit(ev);
    }
}

/// Harness folders are watched where the OS allows it; the periodic rescan is then only a
/// fallback for events the OS dropped.
const WATCH: bool = cfg!(not(any(target_os = "ios", target_os = "android")));

async fn rescan_every(k: std::sync::Weak<Kernel>, every: Duration) {
    loop {
        let Some(k) = k.upgrade() else { return };
        k.rescan().await; // consumes the strong handle: the kernel can drop while this sleeps
        tokio::time::sleep(every).await;
    }
}

/// Text and meaning matches in one list: reciprocal rank fusion (k = 60) over (chat, message).
fn fuse(text: Vec<Hit>, meaning: Vec<Hit>, limit: usize) -> Vec<Hit> {
    let mut out: Vec<Hit> = Vec::new();
    for list in [text, meaning] {
        for (rank, h) in list.into_iter().enumerate() {
            let score = 1. / (60. + rank as f32);
            match out.iter_mut().find(|o| o.source == h.source) {
                Some(o) => {
                    o.score += score;
                    if o.how != h.how {
                        o.how = How::Both;
                    }
                }
                None => out.push(Hit { score, ..h }),
            }
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(limit);
    out
}

/// Embeds waiting messages in small batches with pauses, so a backfill of the whole archive
/// neither hogs the embedder nor the disk; idles while nothing waits.
async fn embed_every(k: std::sync::Weak<Kernel>) {
    let mut pause = Duration::from_secs(5);
    let mut failing = false;
    loop {
        tokio::time::sleep(pause).await;
        let Some(k) = k.upgrade() else { return };
        let cfg = Settings::load().embed;
        if !cfg.enabled {
            pause = Duration::from_secs(60);
            continue;
        }
        pause = match k.embed_batch(&cfg).await {
            Ok(0) => Duration::from_secs(30),
            Ok(_) => {
                failing = false;
                Duration::from_millis(500)
            }
            Err(e) => {
                if !failing {
                    eprintln!("kernel: embeddings paused: {e:#}");
                }
                failing = true;
                Duration::from_secs(120)
            }
        };
    }
}

/// Distills chats that have been quiet for `quiet_minutes`, newest first, within `per_hour`.
async fn distill_every(k: std::sync::Weak<Kernel>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let Some(k) = k.upgrade() else { return };
        let set = Settings::load();
        let d = &set.distill;
        // Without an engine nothing runs; with the switch off, only chats set to always.
        if d.engine.is_none() {
            continue;
        }
        let used = {
            let mut runs = lock(&k.distilled);
            runs.1.retain(|t| t.elapsed() < Duration::from_secs(3600));
            runs.1.len()
        };
        if used >= d.per_hour as usize {
            continue;
        }
        let before = now().saturating_sub(d.quiet_minutes * 60);
        if let Ok(due) = k.read(|r| Op::Due(before, 1, d.enabled, r)).await
            && let Some(chat) = due.first()
        {
            k.distill(*chat, &set).await;
            continue;
        }
        // No chat waiting: a document, when that is on.
        if d.enabled && d.documents {
            let mut next = None;
            for doc in k.read(Op::DocsRead).await.unwrap_or_default() {
                if k.read(|r| Op::Upto(doc.id, r)).await.unwrap_or(0) < doc.mtime {
                    next = Some(doc);
                    break;
                }
            }
            if let Some(doc) = next {
                let r = k.distill_doc(&doc, &set).await;
                let summary = match &r {
                    Ok(n) => format!("{}: {n} notes", file_name(&doc.path)),
                    Err(e) => format!("{} failed: {e:#}", file_name(&doc.path)),
                };
                eprintln!("kernel: distilled document {summary}");
                let mut runs = lock(&k.distilled);
                runs.0 = summary;
                runs.1.push(Instant::now());
            }
        }
    }
}

async fn flush_every(k: std::sync::Weak<Kernel>) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let Some(k) = k.upgrade() else { return };
        k.flush(false);
    }
}

/// Reads waiting document pages one at a time, with a pause between them, so a large folder is
/// worked through in the background without hogging the disk, the embedder or a vision model.
async fn read_pages_every(k: std::sync::Weak<Kernel>) {
    let mut pdf = None;
    loop {
        let Some(k) = k.upgrade() else { return };
        let job = match k.read(Op::NextPage).await {
            Ok(Some(job)) => job,
            _ => {
                pdf = None;
                drop(k);
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
        };
        let pause = match k.read_page(&job, &Settings::load(), &mut pdf).await {
            Ok(()) => Duration::from_millis(100),
            Err(e) => {
                eprintln!("kernel: reading pages paused: {e:#}");
                Duration::from_secs(120)
            }
        };
        drop(k);
        tokio::time::sleep(pause).await;
    }
}

/// Daily upkeep, so the database doesn't only grow: an hour after start, then once a day.
async fn maintain_every(k: std::sync::Weak<Kernel>) {
    tokio::time::sleep(Duration::from_secs(3600)).await;
    loop {
        let Some(k) = k.upgrade() else { return };
        match k.compact().await {
            Ok(report) => eprintln!("kernel: maintenance: {report}"),
            Err(e) => eprintln!("kernel: maintenance failed: {e:#}"),
        }
        drop(k);
        tokio::time::sleep(Duration::from_secs(86_400)).await;
    }
}

/// A fallback for file events the OS dropped.
async fn sync_roots_every(k: std::sync::Weak<Kernel>) {
    loop {
        let Some(k) = k.upgrade() else { return };
        k.sync_roots().await;
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

/// Watches the harness folders and the knowledge roots (FSEvents / inotify). A burst of writes
/// settles into one rescan a second later: harness sessions, or the roots' manifests. Returns
/// the channel that adds roots while it runs.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn watch(k: std::sync::Weak<Kernel>, roots: Vec<std::path::PathBuf>) -> Option<mpsc::UnboundedSender<std::path::PathBuf>> {
    use notify::Watcher;
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<std::path::PathBuf>>();
    let w = notify::recommended_watcher(move |r: notify::Result<notify::Event>| {
        if let Ok(e) = r
            && !e.kind.is_access()
        {
            tx.send(e.paths).ok();
        }
    });
    let mut w = match w {
        Ok(w) => w,
        Err(e) => {
            eprintln!("kernel: not watching folders: {e}");
            return None;
        }
    };
    // Events carry resolved paths (FSEvents reports /private/tmp for /tmp): compare those.
    let harness = scan::roots().map(|r| r.canonicalize().unwrap_or(r));
    for d in harness.iter().chain(&roots).filter(|d| d.exists()) {
        if let Err(e) = w.watch(d, notify::RecursiveMode::Recursive) {
            eprintln!("kernel: not watching {}: {e}", d.display());
        }
    }
    let (add, mut added) = mpsc::unbounded_channel::<std::path::PathBuf>();
    tokio::spawn(async move {
        loop {
            let first = tokio::select! {
                Some(paths) = rx.recv() => paths,
                Some(root) = added.recv() => {
                    if let Err(e) = w.watch(&root, notify::RecursiveMode::Recursive) {
                        eprintln!("kernel: not watching {}: {e}", root.display());
                    }
                    continue;
                }
                else => return,
            };
            // Let a burst of writes settle (an agent appends a record at a time).
            tokio::time::sleep(Duration::from_millis(300)).await;
            let mut paths = first;
            while let Ok(more) = rx.try_recv() {
                paths.extend(more);
            }
            let Some(k) = k.upgrade() else { return };
            let (h, docs): (Vec<_>, Vec<_>) = paths.iter().partition(|p| harness.iter().any(|r| p.starts_with(r)));
            if !h.is_empty() {
                k.clone().rescan().await;
            }
            if !docs.is_empty() {
                k.sync_roots().await;
            }
        }
    });
    Some(add)
}

/// Peer sync: soon after starting, a few seconds after a change, and every `peers.every_minutes`.
async fn peer_sync_every(k: std::sync::Weak<Kernel>) {
    let mut last: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let Some(k) = k.upgrade() else { return };
        let set = Settings::load().peers;
        if set.list.is_empty() {
            continue;
        }
        let every = Duration::from_secs(set.every_minutes.max(1) * 60);
        let due = last.is_none_or(|t| t.elapsed() >= every || (k.peer_dirty.load(Ordering::Relaxed) && t.elapsed() >= Duration::from_secs(10)));
        if due {
            last = Some(Instant::now());
            let report = k.peer_sync(None).await;
            if report.contains("error") || report.contains("refused") || report.contains("connecting") {
                eprintln!("peer sync: {report}");
            }
        }
    }
}

impl crate::peer::Host for Kernel {
    fn chats(&self) -> Vec<Meta> {
        lock(&self.index).values().cloned().collect()
    }
    async fn chat(&self, id: Uuid) -> Option<Chat> {
        self.current(id).await
    }
    async fn deleted(&self, id: Uuid) -> bool {
        self.read(|r| Op::Deleted(vec![id], r)).await.is_ok_and(|d| d.contains(&id))
    }
    fn busy(&self, id: Uuid) -> bool {
        lock(&self.live).contains_key(&id)
    }
    fn save(&self, chat: Chat) {
        Kernel::save(self, chat)
    }
    async fn delete(&self, id: Uuid) {
        self.delete_chat(id).await
    }
    fn drop_msgs(&self, ids: Vec<Uuid>) {
        self.ops.send(Op::DeleteMsgs(ids)).ok();
    }
    fn files(&self) -> std::path::PathBuf {
        dir().join("files")
    }
}

async fn sync_every_minute(k: std::sync::Weak<Kernel>) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let Some(k) = k.upgrade() else { return };
        k.sync().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Role;

    /// A kernel on a scratch folder whose settings keep it off the network (no embedder calls).
    async fn test_kernel() -> Result<Arc<Kernel>> {
        let d = std::env::temp_dir().join(format!("kojiro-test-{}", std::process::id()));
        std::fs::create_dir_all(&d)?;
        // Octobrain is a stub that logs its arguments: no test reaches the real one.
        let stub = d.join("octobrain-stub");
        if !stub.exists() {
            std::fs::write(&stub, format!("#!/bin/sh\necho \"$@\" >> {}\n", d.join("octobrain.log").display()))?;
            let mut perm = std::fs::metadata(&stub)?.permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
            std::fs::set_permissions(&stub, perm)?;
        }
        std::fs::write(d.join("settings.json"), serde_json::json!({"embed": {"enabled": false}, "distill": {"octobrain": stub}}).to_string())?;
        // SAFETY: test-local; every test sets the same value before the DB is first opened.
        unsafe { std::env::set_var("KOJIRO_DIR", &d) };
        Kernel::open().await
    }

    /// The kernel as a sync peer: an in-memory kernel dials it, and each ends up with the
    /// other's chat; a deletion on the other side reaches the kernel's database.
    #[tokio::test]
    async fn the_kernel_syncs_with_a_peer() -> Result<()> {
        use crate::peer::{Engine, Host as _, mem::Mem};
        let k = test_kernel().await?;
        let mut mine = Chat::new();
        mine.title = format!("kernel chat {}", Uuid::new_v4().simple());
        mine.push(None, Role::User, "from the kernel".into(), vec![], None);
        k.handle(Req::Save(mine.clone())).await;
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let listen = format!("127.0.0.1:{port}");
        tokio::spawn(crate::peer::serve(k.peers.clone().expect("engine"), k.clone(), listen.clone(), "t".into()));
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(&listen).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let other = std::env::temp_dir().join(format!("kojiro-peer-k-{}", Uuid::new_v4().simple()));
        let (engine, host) = (Engine::open(other.join("peers"))?, Mem::new(&other));
        let mut theirs = Chat::new();
        theirs.title = "from the phone".into();
        theirs.push(None, Role::User, "hello mac".into(), vec![], None);
        host.put(theirs.clone());
        let peer = crate::store::Peer { name: "kernel".into(), url: format!("ws://{listen}"), token: "t".into(), token_env: None };
        engine.sync_with(&*host, &peer).await?;
        assert_eq!(host.get(mine.id).map(|c| c.msgs[0].text.clone()).as_deref(), Some("from the kernel"));
        let Resp::Chat(Some(got)) = k.handle(Req::Get(theirs.id)).await else { panic!("the phone's chat didn't arrive") };
        assert_eq!(got.msgs[0].text, "hello mac");
        // The phone deletes the kernel's chat.
        host.remove(mine.id);
        engine.sync_with(&*host, &peer).await?;
        assert!(!k.chats().iter().any(|m| m.id == mine.id), "the deletion reached the kernel");
        assert!(k.deleted(mine.id).await);
        std::fs::remove_dir_all(&other).ok();
        Ok(())
    }

    /// A document no one asked to read still opens whole, from its own text, page-marked.
    #[tokio::test]
    async fn whole_documents_open_unread() -> Result<()> {
        let k = test_kernel().await?;
        let root = format!("doc{}", Uuid::new_v4().simple());
        let folder = std::env::temp_dir().join(&root);
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("notes.md"), "# Rings\n\nAn ideal is closed under multiplication by the ring.")?;
        let id = Uuid::new_v4();
        k.ops.send(Op::AddRoot(root.clone(), folder.to_string_lossy().into_owned(), true))?;
        k.ops.send(Op::DocSet { id, root: root.clone(), rel: "notes.md".into(), kind: "md".into(), size: 1, mtime: 1, pages: 1 })?;
        let Resp::Text(t) = k.handle(Req::Document { doc: id, from: 1 }).await else { panic!("no text") };
        assert!(t.starts_with("notes.md (doc ") && t.contains("[page 1]\n# Rings") && t.contains("closed under multiplication") && t.ends_with("[end of the document]"), "{t}");
        std::fs::remove_dir_all(&folder).ok();
        Ok(())
    }

    /// Imported sessions belong to their harness, not to a folder: old imports filed under the
    /// harness's name read as unfiled, and the index says where they came from.
    #[tokio::test]
    async fn imports_belong_to_their_harness() -> Result<()> {
        let k = test_kernel().await?;
        let mut c = Chat::new();
        c.push(None, Role::User, "hi".into(), vec![], None);
        c.source = Some("/home/x/.claude/projects/-home-x/abc.jsonl".into());
        c.folder = Some("Claude Code".into());
        k.handle(Req::Save(c.clone())).await;
        let Resp::Index(i) = k.handle(Req::List).await else { panic!() };
        let m = i.iter().find(|m| m.id == c.id).expect("indexed");
        assert_eq!((m.via.as_deref(), m.folder.as_deref()), (Some("Claude Code"), None));
        // A folder the user picked stays.
        c.folder = Some("Work".into());
        k.handle(Req::Save(c.clone())).await;
        let Resp::Index(i) = k.handle(Req::List).await else { panic!() };
        assert_eq!(i.iter().find(|m| m.id == c.id).and_then(|m| m.folder.as_deref()), Some("Work"));
        k.handle(Req::Delete(c.id)).await;
        Ok(())
    }

    /// Saves and deletes go to memory, the database and the event stream.
    #[tokio::test]
    async fn save_get_delete() -> Result<()> {
        let k = test_kernel().await?;
        let mut ev = k.subscribe();
        let mut c = Chat::new();
        c.push(None, Role::User, "hi".into(), vec![], None);
        assert!(matches!(k.handle(Req::Save(c.clone())).await, Resp::Ok));
        assert!(matches!(ev.recv().await?, Event::Changed(id) if id == c.id));
        assert!(matches!(k.handle(Req::Get(c.id)).await, Resp::Chat(Some(got)) if got == c));
        assert!(matches!(k.handle(Req::List).await, Resp::Index(i) if i.iter().any(|m| m.id == c.id && m.preview == "hi")));
        assert!(matches!(k.handle(Req::Search { query: "HI".into(), limit: 5 }).await, Resp::Hits(h) if h.iter().any(|h| h.chat() == Some(c.id))));
        k.handle(Req::Delete(c.id)).await;
        assert!(matches!(ev.recv().await?, Event::Deleted(id) if id == c.id));
        assert!(matches!(k.handle(Req::Get(c.id)).await, Resp::Chat(None)));
        Ok(())
    }

    /// Deleting a chat takes what the distiller kept from it, and forgets the memories only it
    /// held; one another chat merged into stays.
    #[tokio::test]
    async fn delete_forgets_unshared_memories() -> Result<()> {
        let k = test_kernel().await?;
        let (mut a, mut b) = (Chat::new(), Chat::new());
        a.push(None, Role::User, "a".into(), vec![], None);
        b.push(None, Role::User, "b".into(), vec![], None);
        k.handle(Req::Save(a.clone())).await;
        k.handle(Req::Save(b.clone())).await;
        let tag = Uuid::new_v4().simple().to_string();
        let (own, shared) = (format!("own-{tag}"), format!("shared-{tag}"));
        for m in [&own, &shared] {
            k.ops.send(Op::Learned(db::Knowledge { chat: a.id, kind: "memory".into(), title: m.clone(), content: "c".into(), memory: Some(m.clone()), embedding: vec![0.1; 4] }))?;
        }
        k.flush(true);
        k.read(Op::Progress).await?; // behind the writes
        let id: String = {
            let c = db::locked().await?;
            let mut r = c.query("SELECT id FROM knowledge WHERE memory = ?1", [shared.clone()]).await?;
            r.next().await?.unwrap().get(0)?
        };
        k.ops.send(Op::Relearned { id, chat: b.id, title: shared.clone(), content: "merged".into(), embedding: vec![0.1; 4] })?;
        k.handle(Req::Delete(a.id)).await;
        // The forget runs in the background: wait for the stub's log.
        let log = dir().join("octobrain.log");
        for _ in 0..50 {
            if std::fs::read_to_string(&log).unwrap_or_default().contains(&own) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(calls.contains(&format!("memory forget --memory-id {own}")), "{calls}");
        assert!(!calls.contains(&shared), "a memory another chat holds is kept: {calls}");
        k.read(Op::Progress).await?;
        let c = db::locked().await?;
        let mut r = c.query("SELECT memory FROM knowledge WHERE memory IN (?1, ?2)", (own.clone(), shared.clone())).await?;
        let mut left = vec![];
        while let Some(row) = r.next().await? {
            left.push(row.get::<String>(0)?);
        }
        assert_eq!(left, vec![shared.clone()]);
        Ok(())
    }

    /// Compact removes attachments no message refers to (an hour old), and keeps used ones.
    #[tokio::test]
    async fn compact_sweeps_orphaned_attachments() -> Result<()> {
        let k = test_kernel().await?;
        let files = dir().join("files");
        std::fs::create_dir_all(&files)?;
        let tag = Uuid::new_v4().simple().to_string();
        let (orphan, used) = (files.join(format!("{tag}-orphan.txt")), files.join(format!("{tag}-used.txt")));
        for p in [&orphan, &used] {
            std::fs::write(p, "x")?;
            std::fs::File::options().write(true).open(p)?.set_modified(std::time::SystemTime::now() - Duration::from_secs(7200))?;
        }
        let mut c = Chat::new();
        let att = crate::store::Attachment { name: "used.txt".into(), mime: "text/plain".into(), path: used.clone() };
        c.push(None, Role::User, "see file".into(), vec![att], None);
        k.handle(Req::Save(c)).await;
        k.compact().await?;
        assert!(!orphan.exists(), "the orphan is swept");
        assert!(used.exists(), "a referenced attachment stays");
        Ok(())
    }

    /// A hit found by words and by meaning outranks hits found one way.
    #[test]
    fn fuse_ranks_agreement_first() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let hit = |chat, how| Hit { source: Source::Chat { chat, msg: Some(chat) }, snippet: String::new(), how, score: 0. };
        let out = fuse(vec![hit(a, How::Text), hit(b, How::Text)], vec![hit(c, How::Meaning), hit(b, How::Meaning)], 10);
        assert_eq!((out[0].chat(), out[0].how), (Some(b), How::Both));
        assert_eq!(out.len(), 3);
    }

    /// A harness update is served at once and written only on flush.
    #[tokio::test]
    async fn staged_until_flushed() -> Result<()> {
        let k = test_kernel().await?;
        let mut c = Chat::new();
        c.push(None, Role::User, "from another harness".into(), vec![], None);
        k.stage(c.clone());
        assert!(matches!(k.handle(Req::Get(c.id)).await, Resp::Chat(Some(got)) if got == c));
        assert!(k.read(|r| Op::Get(c.id, r)).await?.is_none(), "not written yet");
        k.flush(true);
        assert!(k.read(|r| Op::Get(c.id, r)).await?.is_some(), "written by flush");
        k.handle(Req::Delete(c.id)).await;
        Ok(())
    }

    /// A turn streams `Live` events, then the reply is appended under the turn's parent and saved.
    /// No provider is configured in the test folder, so the turn fails at once: its error becomes
    /// the reply, which is what the UI shows too.
    #[tokio::test]
    async fn turn_streams_and_saves() -> Result<()> {
        let k = test_kernel().await?;
        let mut c = Chat::new();
        let q = c.push(None, Role::User, "question".into(), vec![], None);
        k.handle(Req::Save(c.clone())).await;
        let mut ev = k.subscribe();
        assert!(matches!(k.handle(Req::Turn { chat: c.id, image: false, effort: None, provider: None, cite: false }).await, Resp::Ok));
        loop {
            match ev.recv().await? {
                Event::Live { chat, ev: Ev::Done(r) } if chat == c.id => {
                    assert!(r.unwrap_err().contains("no provider"));
                    break;
                }
                _ => {}
            }
        }
        while !matches!(ev.recv().await?, Event::Changed(id) if id == c.id) {}
        let Resp::Chat(Some(got)) = k.handle(Req::Get(c.id)).await else { panic!("chat gone") };
        let reply = got.thread().pop().unwrap();
        assert_eq!((reply.role, reply.parent), (Role::Assistant, Some(q)));
        assert!(reply.text.contains("**Error:** no provider"));
        assert!(matches!(k.handle(Req::Live(c.id)).await, Resp::Live(None)));
        k.handle(Req::Delete(c.id)).await;
        Ok(())
    }
}
