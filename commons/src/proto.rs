//! What clients and the kernel say to each other. The same enums cross iceoryx2 (as serde_json
//! bytes) and the in-process link, so both transports behave identically.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{acp::AgentState, llm::Ev, store::Chat};

#[derive(Debug, Serialize, Deserialize)]
pub enum Req {
    /// Every chat without its messages ([`Meta`]), most recently updated first.
    List,
    /// One chat with all its messages.
    Get(Uuid),
    /// Chats whose title or messages contain `query` (case-insensitive).
    Search { query: String, limit: usize },
    /// Replaces the whole chat (messages are upserted, see [`crate::db`]).
    Save(Chat),
    Delete(Uuid),
    /// Remove a message and what follows it on its branches.
    Prune { chat: Uuid, msg: Uuid },
    /// Push + pull against Turso Cloud now; the outcome arrives as [`Event::Synced`].
    Sync,
    /// Generate the reply to the chat's current branch with the active provider (or `provider`,
    /// by name, for this turn only). Streams as [`Event::Live`]; when it ends, the kernel
    /// appends the reply and saves the chat.
    /// `cite`: give the model the most relevant passages from the knowledge folders; the reply's
    /// `[n]` citations become links in a Sources footer.
    Turn { chat: Uuid, image: bool, effort: Option<String>, provider: Option<String>, #[serde(default)] cite: bool },
    /// An agent slash command in the chat's session. Streams as [`Event::Output`]; never saved.
    Command { chat: Uuid, text: String },
    /// Stop the chat's turn, keeping what streamed so far.
    Cancel(Uuid),
    /// What a chat's running turn has produced so far (for a client that opens it mid-stream).
    Live(Uuid),
    /// The agent of the active provider (connecting to it if needed).
    Agent,
    SetMode(String),
    SetConfig(String, serde_json::Value),
    /// Claude Code / octomind conversations not imported yet (whole chats, for previews).
    Found,
    /// Import these found conversations. Imported ones then update by themselves on rescans.
    Import(Vec<Uuid>),
    /// Rescan the harness histories now (answers once the scan is done).
    Scan,
    /// Distill this chat now (whatever its age); the outcome arrives as [`Event::Distilled`].
    Distill(Uuid),
    /// Knowledge folders and how far their reading got.
    Roots,
    /// A document page's text, as read.
    Page { doc: Uuid, page: usize },
    /// A document's whole text from page `from` on, with page markers, up to a size; it says where
    /// it stopped.
    Document { doc: Uuid, from: usize },
    /// A document's file.
    DocPath(Uuid),
    /// Reclaim space: drop orphaned vectors, pages and page text, fold the WAL back.
    Compact,
    /// What the distiller has done ([`crate::db::DistillStats`]).
    DistillStats,
    /// A knowledge folder. `on_demand`: its files are listed but read only when asked for
    /// ([`Req::Queue`]); otherwise all of them are read in the background.
    AddRoot { name: String, path: String, #[serde(default)] on_demand: bool },
    /// A root's documents with how far each was read.
    Files(String),
    /// Read (`on`) or stop reading a root's documents: one file, a folder in it (`path`, as in
    /// [`crate::db::DocFile::rel`]), or all of it. Pages already read stay.
    Queue { root: String, path: Option<String>, on: bool },
    RemoveRoot(String),
    /// Rename a knowledge folder: (old, new).
    RenameRoot(String, String),
    /// Read again the pages that wanted a vision model and had none (all roots, or one).
    Reread(Option<String>),
    /// Sync with the configured peers now (or the one named), kernel to kernel
    /// ([`crate::peer`]); answers with a line per peer.
    PeerSync(Option<String>),
    /// (Re)start serving peers on `peers.listen` (stop when unset).
    PeerServe,
    /// Peer sync: serving, peers, and how the last exchanges went.
    PeerStatus,
    Status,
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Resp {
    Ok,
    Err(String),
    Index(Vec<Meta>),
    /// Whole chats (found harness conversations).
    Chats(Vec<Chat>),
    Chat(Option<Chat>),
    Hits(Vec<Hit>),
    Roots(Vec<crate::db::RootStatus>),
    Files(Vec<crate::db::DocFile>),
    DistillStats(crate::db::DistillStats),
    Text(String),
    Live(Option<Partial>),
    Agent(AgentState),
    Status(Status),
}

/// A turn in progress.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Partial {
    pub text: String,
    pub thought: String,
    /// What the agent has done so far, and its plan.
    #[serde(default)]
    pub steps: Vec<crate::store::Step>,
    #[serde(default)]
    pub plan: Vec<crate::store::PlanItem>,
    #[serde(default)]
    pub refs: Vec<crate::store::Ref>,
    /// Unix seconds.
    pub started: u64,
}

/// What a chat list shows: everything but the messages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub id: Uuid,
    pub title: String,
    pub folder: Option<String>,
    pub pinned: bool,
    /// Unix seconds.
    pub updated: u64,
    pub msgs: usize,
    /// The start of the head message.
    pub preview: String,
    /// The chat's working folder.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Imported from a harness (Claude Code, octomind).
    #[serde(default)]
    pub harness: bool,
    /// [`crate::store::Chat::distill`].
    #[serde(default)]
    pub distill: Option<bool>,
    /// The harness it came from (`Claude Code`, `octomind`): its own section in the lists.
    #[serde(default)]
    pub via: Option<String>,
}

impl Meta {
    pub const PREVIEW: usize = 300;

    /// A harness session written to in the last 90 seconds: still running, most likely.
    pub fn running(&self) -> bool {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.via.is_some() && now.saturating_sub(self.updated) < 90
    }

    pub fn of(c: &Chat) -> Self {
        let preview = c.head.and_then(|h| c.get(h)).map_or(String::new(), |m| m.text.chars().take(Self::PREVIEW).collect());
        let via = c.source.as_deref().and_then(crate::scan::harness_of).map(String::from);
        // Imports used to file themselves under their harness's name: that's not a folder.
        let folder = c.folder.clone().filter(|f| Some(f) != via.as_ref());
        Self { id: c.id, title: c.title.clone(), folder, pinned: c.pinned, updated: c.updated, msgs: c.msgs.len(), preview, cwd: c.cwd.clone(), harness: c.source.is_some(), distill: c.distill, via }
    }
}

/// A search match, with text around the match.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hit {
    pub source: Source,
    pub snippet: String,
    pub how: How,
    /// Fused rank score (higher is better).
    pub score: f32,
}

/// Where a match is: a chat (its title when `msg` is `None`) or a page of a document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Source {
    Chat { chat: Uuid, msg: Option<Uuid> },
    Doc { doc: Uuid, page: usize, path: String },
}

impl Hit {
    pub fn chat(&self) -> Option<Uuid> {
        match self.source {
            Source::Chat { chat, .. } => Some(chat),
            Source::Doc { .. } => None,
        }
    }

    pub fn msg(&self) -> Option<Uuid> {
        match self.source {
            Source::Chat { msg, .. } => msg,
            Source::Doc { .. } => None,
        }
    }
}

/// What matched: the words, the meaning (embeddings), or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum How {
    Text,
    Meaning,
    Both,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    /// Unix seconds.
    pub started: u64,
    pub chats: usize,
    /// `kojiro.db` plus its WAL.
    pub db_bytes: u64,
    /// Turso Cloud sync is configured.
    pub synced: bool,
    /// Chats with a turn running.
    pub live: Vec<Uuid>,
    /// Messages with vectors, and waiting for them.
    pub embedded: (usize, usize),
    /// The distiller: off, or its last result.
    pub distill: String,
    /// Attachments (`files/`) and read page text (`docs/`), in bytes.
    #[serde(default)]
    pub files_bytes: u64,
    #[serde(default)]
    pub docs_bytes: u64,
    /// Knowledge folders, and their pages (read, waiting to be read).
    #[serde(default)]
    pub roots: usize,
    #[serde(default)]
    pub reading: (usize, usize),
    /// Harness folders watched, and sessions found there not imported yet.
    #[serde(default)]
    pub watched: Vec<String>,
    #[serde(default)]
    pub found: usize,
    /// The last maintenance pass: when, and what it removed.
    #[serde(default)]
    pub maintained: Option<(u64, String)>,
    /// Semantic search's embedder is on.
    #[serde(default)]
    pub embed_on: bool,
}

/// Broadcast to every client. Payloads stay small: clients fetch chats with [`Req::Get`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    Changed(Uuid),
    Deleted(Uuid),
    /// A sync finished. `pulled`: remote changes arrived (then refetch the list).
    Synced { pulled: bool, error: Option<String> },
    /// One event of a chat's turn. After `Ev::Done` the chat is saved and `Changed` follows.
    Live { chat: Uuid, ev: Ev },
    /// One event of a slash command's output.
    Output { chat: Uuid, ev: Ev },
    Agent(AgentState),
    /// The number of found, not yet imported, conversations changed.
    Found(usize),
    /// The distiller went through a chat.
    Distilled { chat: Uuid, memories: usize, notes: usize, error: Option<String> },
}
