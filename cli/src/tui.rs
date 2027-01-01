//! `kojiro tui`: the kernel's terminal client. Three tabs:
//!
//! - **Chats**: browse and filter, read a thread, chat with live streaming (the kernel finishes a
//!   reply even if you quit), rename / move / pin / delete, `/command` for the agent;
//! - **Search**: words and meaning across every chat, as `~/ai/tools/query` does for the knowledge
//!   base: hits on the left, the chat at the hit on the right, the query at the bottom;
//! - **Harnesses**: Claude Code / octomind sessions not imported yet: preview, import one or all
//!   (imported ones update by themselves);
//! - **Kernel**: status, agent, sync, stop.
//!
//! Same shape as siyuan-sync's TUI: a plain `App` with key handlers and a `view`, rendered by a
//! small root component that re-renders on kernel events and once a second.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use iocraft::prelude::*;
use kojiro_commons::{
    acp::AgentState,
    client::Link,
    llm::Ev,
    proto::{Event, Hit, How, Meta, Partial, Req, Resp, Source, Status},
    store::{Chat, Role, Settings, now},
};
use tokio::{runtime::Handle, sync::broadcast};

use crate::{
    markdown::{self, Row},
    theme::{self, Theme, t},
};

mod palette;
mod thread;
mod files;
use palette::{Action, Palette, Region};
use uuid::Uuid;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Chats,
    Search,
    Harnesses,
    Kernel,
    Files,
}
const TABS: [(Tab, &str); 5] = [(Tab::Chats, "Chats"), (Tab::Search, "Search"), (Tab::Harnesses, "Harnesses"), (Tab::Kernel, "Kernel"), (Tab::Files, "Files")];

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    List,
    Thread,
    Compose,
}

/// What the footer editor is editing.
#[derive(Clone, Copy, PartialEq)]
enum Edit {
    Filter,
    Rename,
    Move,
    /// A knowledge folder to index (a path).
    Root,
    /// The active agent's working folder.
    AgentDir,
    /// Paths: Markdown / JSON / folders to import, and where exports go.
    Import,
    ExportChat,
    ExportMarkdown,
    ExportJson,
    NewFolder,
    /// A folder's new name (index into the settings' folders).
    RenameFolder(usize),
}

/// Work the TUI steps aside for (the terminal goes back to the shell meanwhile).
#[derive(Clone, PartialEq)]
pub(crate) enum Suspend {
    EditSettings,
    /// `claude --resume <transcript>` in a folder, in this terminal.
    Claude { folder: std::path::PathBuf, transcript: std::path::PathBuf },
}

/// One line of text in one colour.
#[derive(Clone)]
pub(crate) struct Styled {
    pub text: String,
    pub color: Color,
    pub bold: bool,
    pub italic: bool,
    pub bg: Option<Color>,
    /// A link target (OSC 8): the terminal makes the text clickable.
    pub link: Option<String>,
}

impl Styled {
    pub fn new(text: impl Into<String>, color: Color) -> Self {
        Self { text: text.into(), color, bold: false, italic: false, bg: None, link: None }
    }
    /// Clickable in the terminal (OSC 8): a URL, or a file as `file://`.
    pub fn link(mut self, to: impl Into<String>) -> Self {
        let to: String = to.into();
        self.link = Some(if to.starts_with('/') { format!("file://{to}") } else { to });
        self
    }
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
    fn on(mut self, bg: Color) -> Self {
        self.bg = Some(bg);
        self
    }
}

struct App {
    rt: Handle,
    link: Option<Link>,
    events: Option<broadcast::Receiver<Event>>,
    /// Pinned first, then most recently updated. Messages are fetched for the open chat only.
    chats: Vec<Meta>,
    thread: Option<Chat>,
    found: Vec<Chat>,
    live: HashMap<Uuid, Partial>,
    /// Output of the last slash command, and whether it is still running.
    output: Option<(String, bool)>,
    status: Option<(Instant, Status)>,
    agent: AgentState,
    tab: Tab,
    focus: Focus,
    /// Cursor in the (filtered) chat list and in the found list.
    sel: usize,
    fsel: usize,
    filter: String,
    /// The chat in the thread pane; None with the composer focused starts a new chat.
    open: Option<Uuid>,
    /// Thread lines hidden below the pane (0 follows the end).
    scroll: usize,
    /// The thread's length at the last frame, and whose it was (keeps `scroll` on what's read
    /// while a reply grows).
    grown_len: usize,
    grown_in: Option<Uuid>,
    input: String,
    edit: Option<(Edit, String)>,
    /// Passages from the knowledge folders go with the question (Ctrl-D in the composer).
    cite: bool,
    /// Chats marked for a batch action (space); `p`, `m` and `d` then act on all of them.
    marked: Vec<Uuid>,
    /// Search tab: the query, its hits (filtered by `scope`, a folder), the picked hit, whether
    /// scores show (F2), and the chat of the picked hit.
    query: String,
    hits: Vec<Hit>,
    hsel: usize,
    scope: Option<String>,
    details: bool,
    preview: Option<Chat>,
    /// The picked hit's page, when it is a document: (doc, page, text).
    page: Option<(Uuid, usize, String)>,
    /// Chats tab: scroll to this message once the thread is laid out.
    jump: Option<Uuid>,
    /// A destructive action waiting for a yes in the dialog: what it does, and the action.
    asking: Option<(String, Action)>,
    /// The dialog said yes: the next destructive action runs instead of asking.
    sure: bool,
    notice: Option<(Instant, String, Color)>,
    /// The command palette, when open.
    palette: Option<Palette>,
    /// Click targets of the last frame.
    regions: Vec<Region>,
    /// Full-screen chat: no tab bar, no list.
    full: bool,
    /// Saved replies show their reasoning in full, not as one line.
    thoughts: bool,
    /// The message under the thread cursor (`[` / `]`): R, e, g, <, >, F, y and o act on it.
    msel: Option<Uuid>,
    /// What goes with the next message: the message it answers, files, image generation, effort.
    reply: Option<Uuid>,
    files: Vec<kojiro_commons::store::Attachment>,
    image: bool,
    effort: Option<&'static str>,
    /// Context use reported by the provider for each chat's last turn: (used, window) tokens.
    usage: HashMap<Uuid, (u64, u64)>,
    /// The last turn's tokens per chat (cache hits, …).
    tokens: HashMap<Uuid, kojiro_commons::llm::Tokens>,
    /// The highlighted recent chat on the new-chat screen (↑↓ with nothing typed).
    rsel: Option<usize>,
    /// Folded sections of the chat list, shared with the app (`Settings::collapsed`: folder names,
    /// sections as `§Today`, `§Claude Code`…).
    folded: std::collections::HashSet<String>,
    /// The chat list's width at the last render: the wheel scrolls the pane under the pointer.
    list_w: u16,
    /// The terminal's title as last set (OSC 2).
    term_title: String,
    /// Leave the TUI for this, then come back.
    suspend: Option<Suspend>,
    /// The highlighted slash command under the composer.
    ssel: usize,
    /// The Files view (knowledge folders as a tree).
    explorer: files::Files,
    /// What the distiller has done (the Kernel view).
    distill_stats: Option<kojiro_commons::db::DistillStats>,
    quit: bool,
}

impl App {
    fn new(rt: Handle, link: Option<Link>) -> Self {
        let events = link.as_ref().and_then(|l| l.events().ok());
        let mut a = Self {
            rt,
            link,
            events,
            chats: vec![],
            thread: None,
            found: vec![],
            live: HashMap::new(),
            output: None,
            status: None,
            agent: AgentState::default(),
            tab: Tab::Chats,
            focus: Focus::Compose,
            sel: 0,
            fsel: 0,
            filter: String::new(),
            open: None,
            scroll: 0,
            grown_len: 0,
            grown_in: None,
            input: String::new(),
            edit: None,
            marked: vec![],
            cite: true,
            query: String::new(),
            hits: vec![],
            hsel: 0,
            scope: None,
            details: false,
            preview: None,
            page: None,
            jump: None,
            asking: None,
            sure: false,
            notice: None,
            palette: None,
            regions: vec![],
            full: true,
            thoughts: false,
            msel: None,
            reply: None,
            files: vec![],
            image: false,
            effort: None,
            usage: HashMap::new(),
            tokens: HashMap::new(),
            rsel: None,
            folded: Settings::load().collapsed.into_iter().collect(),
            list_w: 0,
            term_title: String::new(),
            suspend: None,
            ssel: 0,
            explorer: Default::default(),
            distill_stats: None,
            quit: false,
        };
        a.reload();
        a
    }

    fn note(&mut self, text: impl Into<String>, color: Color) {
        self.notice = Some((Instant::now(), text.into(), color));
    }

    /// One request. A kernel that went away is started again, once.
    fn ask(&mut self, req: Req) -> Option<Resp> {
        let link = self.link.clone()?;
        let r = self.rt.block_on(async {
            match link.ask(clone_req(&req)).await {
                Err(e) if e.to_string().contains("kernel") => {
                    let link = Link::connect().await?;
                    let r = link.ask(req).await;
                    Ok((Some(link), r?))
                }
                r => Ok::<_, anyhow::Error>((None, r?)),
            }
        });
        match r {
            Ok((relinked, resp)) => {
                if relinked.is_some() {
                    self.link = relinked;
                }
                Some(resp)
            }
            Err(e) => {
                self.note(format!("✗ {e:#}"), t().err);
                None
            }
        }
    }

    fn reload(&mut self) {
        if let Some(Resp::Index(c)) = self.ask(Req::List) {
            self.chats = c;
            self.sort();
        }
        self.load_thread();
        if let Some(Resp::Chats(f)) = self.ask(Req::Found) {
            self.found = f;
        }
        if let Some(Resp::Agent(a)) = self.ask(Req::Agent) {
            self.agent = a;
        }
        if let Some(Resp::Status(s)) = self.ask(Req::Status) {
            for id in &s.live {
                if let Some(Resp::Live(Some(p))) = self.ask(Req::Live(*id)) {
                    self.live.insert(*id, p);
                }
            }
            self.status = Some((Instant::now(), s));
        }
    }

    fn sort(&mut self) {
        self.chats.sort_by_key(|c| (!c.pinned, std::cmp::Reverse(c.updated)));
    }

    /// Records a chat's new state: its index row, and the thread if it is the open one.
    fn upsert(&mut self, c: Chat) {
        self.chats.retain(|x| x.id != c.id);
        self.chats.push(Meta::of(&c));
        self.sort();
        if self.open == Some(c.id) {
            self.thread = Some(c);
        }
    }

    fn load_thread(&mut self) {
        self.thread = match self.open {
            Some(id) => match self.ask(Req::Get(id)) {
                Some(Resp::Chat(c)) => c,
                _ => None,
            },
            None => None,
        };
    }

    /// Applies kernel events; re-reads everything if some were missed.
    fn refresh(&mut self) {
        while let Some(rx) = self.events.as_mut() {
            let ev = match rx.try_recv() {
                Ok(ev) => ev,
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    self.reload();
                    continue;
                }
                Err(_) => break,
            };
            self.apply(ev);
        }
        if self.tab == Tab::Kernel
            && self.status.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(2))
            && let Some(Resp::Status(s)) = self.ask(Req::Status)
        {
            self.status = Some((Instant::now(), s));
            if let Some(Resp::DistillStats(st)) = self.ask(Req::DistillStats) {
                self.distill_stats = Some(st);
            }
        }
    }

    fn apply(&mut self, ev: Event) {
        match ev {
            Event::Changed(id) => {
                if let Some(Resp::Chat(Some(c))) = self.ask(Req::Get(id)) {
                    self.upsert(c);
                }
            }
            Event::Deleted(id) => {
                self.chats.retain(|c| c.id != id);
                if self.open == Some(id) {
                    (self.open, self.thread) = (None, None);
                }
            }
            Event::Synced { pulled, error } => match error {
                Some(e) => self.note(format!("sync failed: {e}"), t().err),
                None if pulled => {
                    self.note("synced: pulled changes", t().ok);
                    self.reload();
                }
                None => self.note("synced: up to date", t().ok),
            },
            Event::Live { chat, ev } => {
                let p = self.live.entry(chat).or_insert_with(|| Partial { started: now(), ..Default::default() });
                match ev {
                    Ev::Delta(t) => p.text.push_str(&t),
                    Ev::Thought(t) => p.thought.push_str(&t),
                    Ev::Step(s) => kojiro_commons::store::Step::upsert_at(&mut p.steps, s, p.text.len()),
                    Ev::Plan(pl) => p.plan = pl,
                    Ev::Refs(r) => p.refs = r,
                    Ev::Done(r) => {
                        let took = self.live.remove(&chat).map_or(0, |p| now().saturating_sub(p.started));
                        // A reply that took a while: the terminal tells the desktop (OSC 9), so it
                        // reaches you in another window or tab.
                        if took >= 15 {
                            let title = self.chats.iter().find(|c| c.id == chat).map_or("kojiro".to_string(), |c| c.title.clone());
                            notify(&format!("{} · {title}", if r.is_ok() { "Reply ready" } else { "Reply failed" }));
                        }
                        if let Err(e) = r {
                            self.note(format!("reply failed: {e}"), t().err);
                        }
                    }
                    Ev::Usage { used, size, .. } => drop(self.usage.insert(chat, (used, size))),
                    Ev::Tokens(k) => drop(self.tokens.insert(chat, k)),
                    Ev::File(_) => {}
                }
            }
            Event::Output { ev, .. } => {
                let Some((out, running)) = self.output.as_mut() else { return };
                match ev {
                    Ev::Delta(t) => out.push_str(&t),
                    Ev::Step(s) if matches!(s.status.as_str(), "completed" | "failed") => out.push_str(&format!("\n{} {}\n", if s.status == "failed" { "✗" } else { "✓" }, s.title)),
                    Ev::Done(r) => {
                        *running = false;
                        if let Err(e) = r {
                            out.push_str(&format!("\n\nError: {e}"));
                        }
                    }
                    _ => {}
                }
            }
            Event::Agent(a) => self.agent = a,
            Event::Distilled { chat, memories, notes, error } => {
                let title = self.chats.iter().find(|c| c.id == chat).map_or(String::new(), |c| c.title.clone());
                match error {
                    Some(e) => self.note(format!("distiller: “{title}”: {e}"), t().err),
                    None => self.note(format!("distilled “{title}”: {memories} memories, {notes} notes"), t().ok),
                }
            }
            Event::Found(_) => {
                if let Some(Resp::Chats(f)) = self.ask(Req::Found) {
                    self.found = f;
                    self.fsel = self.fsel.min(self.found.len().saturating_sub(1));
                }
            }
        }
    }

    /// Indices of the chats the filter keeps (title or folder).
    /// The chats matching the filter, in the list's order (by section, newest first in each).
    fn matching(&self) -> Vec<usize> {
        let q = self.filter.to_lowercase();
        let mut v: Vec<usize> = (0..self.chats.len())
            .filter(|&i| {
                let c = &self.chats[i];
                q.is_empty() || c.title.to_lowercase().contains(&q) || c.folder.as_deref().or(c.via.as_deref()).is_some_and(|f| f.to_lowercase().contains(&q))
            })
            .collect();
        v.sort_by_key(|&i| self.section(i).0);
        v
    }

    /// The chats the list shows, in its order: those of open sections (all while filtering).
    fn visible(&self) -> Vec<usize> {
        let filtering = !self.filter.is_empty();
        self.matching().into_iter().filter(|&i| filtering || !self.folded.contains(&self.section(i).2)).collect()
    }

    /// The section a chat sits in, as the app's sidebar has them: (order, label, fold key).
    /// Pinned, folders, Today … Older, then each harness's sessions.
    fn section(&self, i: usize) -> ((u8, u8, String), String, String) {
        let c = &self.chats[i];
        if c.pinned {
            return ((0, 0, String::new()), "Pinned".into(), "§Pinned".into());
        }
        if let Some(f) = &c.folder {
            return ((1, 0, f.to_lowercase()), f.clone(), f.clone());
        }
        if let Some(h) = HARNESSES.iter().position(|h| c.via.as_deref() == Some(*h)) {
            return ((3, h as u8, String::new()), HARNESSES[h].into(), format!("§{}", HARNESSES[h]));
        }
        let (n, label) = match now().saturating_sub(c.updated) / 86_400 {
            0 => (0, "Today"),
            1 => (1, "Yesterday"),
            2..7 => (2, "Previous 7 days"),
            7..30 => (3, "Previous 30 days"),
            _ => (4, "Older"),
        };
        ((2, n, String::new()), label.into(), format!("§{label}"))
    }

    /// Folds or unfolds a section (remembered, and shared with the app's sidebar).
    fn fold(&mut self, key: String) {
        if !self.folded.remove(&key) {
            self.folded.insert(key);
        }
        // Tests fold too: they must not touch the settings of whoever runs them.
        if cfg!(test) {
            return;
        }
        let mut s = Settings::load();
        s.collapsed = self.folded.iter().cloned().collect();
        s.collapsed.sort();
        s.save().ok();
    }

    fn selected(&self) -> Option<&Meta> {
        self.visible().get(self.sel).map(|&i| &self.chats[i])
    }

    fn opened(&self) -> Option<&Chat> {
        self.thread.as_ref().filter(|c| Some(c.id) == self.open)
    }

    /// Sends the composer: a slash command to the agent, or the next user message.
    /// Whether ↑↓ walk the recent chats: a new chat, nothing typed, no popup.
    fn recents_nav(&self) -> bool {
        self.open.is_none() && self.input.is_empty() && !self.chats.is_empty()
    }

    fn send(&mut self) {
        let text = std::mem::take(&mut self.input).trim().to_string();
        if text.is_empty() {
            return;
        }
        // kojiro's own commands: `/name rest`.
        if let Some(cmd) = text.strip_prefix('/')
            && self.files.is_empty()
        {
            let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
            if self.slash(name, arg.trim()) {
                return;
            }
        }
        // Agent commands go to the agent; `/compact` with a model kojiro drives is a turn.
        let agentic = Settings::load().provider().is_some_and(|p| p.backend.is_acp());
        if text.starts_with('/') && (agentic || !kojiro_commons::llm::is_compact(&text)) {
            let chat = self.open.unwrap_or_else(Uuid::new_v4);
            self.output = Some((format!("{text}\n\n"), true));
            self.ask(Req::Command { chat, text });
            return;
        }
        let mut c = self.opened().cloned().unwrap_or_else(|| {
            let mut c = Chat::new();
            c.title = text.lines().next().unwrap_or_default().chars().take(60).collect();
            c.cwd = here();
            c
        });
        if self.live.contains_key(&c.id) {
            self.input = text;
            return self.note("still generating; x stops it", t().warn);
        }
        let (files, reply) = (std::mem::take(&mut self.files), self.reply.take());
        c.push(c.head, Role::User, text, files, reply);
        self.msel = None;
        self.start_turn(c);
    }

    /// What `p`, `m` and `d` act on: the marked chats, else the one under the cursor.
    fn targets(&self) -> Vec<Uuid> {
        if self.marked.is_empty() { self.selected().map(|m| m.id).into_iter().collect() } else { self.marked.clone() }
    }

    /// Saves a changed copy of each target chat.
    fn change(&mut self, f: impl Fn(&mut Chat)) {
        for id in self.targets() {
            let Some(Resp::Chat(Some(mut c))) = self.ask(Req::Get(id)) else { continue };
            f(&mut c);
            self.upsert(c.clone());
            self.ask(Req::Save(c));
        }
        self.marked.clear();
    }

    /// True once the dialog for `what` was answered yes; otherwise opens it, to run `again`.
    fn confirmed(&mut self, what: String, again: Action) -> bool {
        if std::mem::take(&mut self.sure) {
            return true;
        }
        self.asking = Some((what, again));
        false
    }

    fn on_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if code == KeyCode::Char('c') && mods.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        if self.asking.is_some() {
            return match code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => self.run(Action::Answer(true)),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => self.run(Action::Answer(false)),
                _ => {}
            };
        }
        if self.palette.is_some() {
            return self.on_palette_key(code, mods);
        }
        // ⇧⌘L (with the kitty keyboard protocol, which reports ⌘), or Ctrl-P anywhere.
        // ⌘O (or ⌃O, Claude Code's key): reasoning and tool calls in full, or compact. Anywhere,
        // typing included.
        if matches!(code, KeyCode::Char('o' | 'O')) && (mods.contains(KeyModifiers::SUPER) || mods.contains(KeyModifiers::CONTROL)) {
            self.thoughts = !self.thoughts;
            self.note(if self.thoughts { "showing reasoning and tool calls in full (⌘O)" } else { "reasoning and tool calls compact (⌘O)" }, t().dim);
            return;
        }
        let palette_key = matches!(code, KeyCode::Char('l' | 'L')) && mods.contains(KeyModifiers::SUPER | KeyModifiers::SHIFT);
        if palette_key || code == KeyCode::Char('p') && mods.contains(KeyModifiers::CONTROL) {
            return self.open_palette();
        }
        if let Some((kind, mut text)) = self.edit.take() {
            match code {
                KeyCode::Esc if kind == Edit::Filter => self.filter.clear(),
                KeyCode::Esc => {}
                KeyCode::Enter => match kind {
                    Edit::Filter => {}
                    Edit::Rename => {
                        let title = text.trim().to_string();
                        self.marked.clear(); // a rename is for one chat
                        self.change(|c| c.title = title.clone());
                    }
                    Edit::Move => {
                        let folder = Some(text.trim().to_string()).filter(|f| !f.is_empty());
                        self.change(|c| c.folder = folder.clone());
                    }
                    Edit::Root => {
                        let raw = text.trim();
                        let path = match raw.strip_prefix("~/") {
                            Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
                            None => std::path::PathBuf::from(raw),
                        };
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        if !path.is_dir() || name.is_empty() {
                            self.note(format!("✗ not a folder: {raw}"), t().err);
                        } else if self.ask(Req::AddRoot { name: name.clone(), path: path.to_string_lossy().into_owned(), on_demand: true }).is_some() {
                            self.note(format!("added {name}: /files picks what to read"), t().ok);
                        }
                    }
                    other => self.apply_edit(other, text.trim()),
                },
                KeyCode::Backspace => {
                    text.pop();
                    self.edit = Some((kind, text));
                }
                KeyCode::Char(ch) => {
                    text.push(ch);
                    self.edit = Some((kind, text));
                }
                _ => self.edit = Some((kind, text)),
            }
            if let Some((Edit::Filter, t)) = &self.edit {
                self.filter = t.clone();
                self.sel = 0;
            }
            return;
        }
        if self.tab == Tab::Search && self.on_key_search(code, mods) {
            return;
        }
        if self.focus == Focus::Compose && self.tab == Tab::Chats {
            match code {
                // Esc interrupts a reply being written (with nothing typed), else leaves the prompt.
                KeyCode::Esc if self.output.is_some() => self.output = None,
                KeyCode::Esc if self.input.is_empty() && self.open.is_some_and(|id| self.live.contains_key(&id)) => self.run(Action::Stop),
                KeyCode::Esc => self.focus = Focus::Thread,
                KeyCode::Enter if mods.contains(KeyModifiers::ALT) => self.input.push('\n'),
                KeyCode::Char('d') if mods.contains(KeyModifiers::CONTROL) => self.run(Action::Docs),
                KeyCode::Char('g') if mods.contains(KeyModifiers::CONTROL) => self.toggle_image(),
                KeyCode::Char('e') if mods.contains(KeyModifiers::CONTROL) => self.cycle_effort(),
                KeyCode::Char('u') if mods.contains(KeyModifiers::CONTROL) => (self.input, self.reply, self.files) = (String::new(), None, vec![]),
                KeyCode::Tab if !self.mention_matches().is_empty() => self.complete_mention(),
                KeyCode::Tab => self.complete(),
                // The slash list: arrows pick, ⏎ runs the picked command (or completes it when it
                // wants more).
                // The `@` list: a chat or an indexed document to reference.
                KeyCode::Up if !self.mention_matches().is_empty() => self.ssel = self.ssel.saturating_sub(1),
                KeyCode::Down if !self.mention_matches().is_empty() => self.ssel += 1,
                KeyCode::Enter if !self.mention_matches().is_empty() => self.complete_mention(),
                KeyCode::Up if !self.slash_matches().is_empty() => self.ssel = self.ssel.saturating_sub(1),
                KeyCode::Down if !self.slash_matches().is_empty() => self.ssel += 1,
                KeyCode::Enter if !self.slash_matches().is_empty() => {
                    let picked = self.slash_matches().get(self.ssel).map(|m| m.0.clone()).unwrap_or_default();
                    self.ssel = 0;
                    self.input = format!("/{picked}");
                    self.send();
                }
                // A new chat with nothing typed: ↑↓ walk the recent chats, ⏎ opens one.
                KeyCode::Up if self.recents_nav() => self.rsel = Some(self.rsel.map_or(0, |r| r.saturating_sub(1))),
                KeyCode::Down if self.recents_nav() => self.rsel = Some(self.rsel.map_or(0, |r| (r + 1).min(7))),
                KeyCode::Enter if self.recents_nav() && self.rsel.is_some() => {
                    let mut recent: Vec<&Meta> = self.chats.iter().collect();
                    recent.sort_by_key(|c| std::cmp::Reverse(c.updated));
                    if let Some(id) = recent.get(self.rsel.unwrap_or(0)).map(|c| c.id) {
                        self.rsel = None;
                        self.run(Action::Open(id));
                    }
                }
                KeyCode::Enter => self.send(),
                KeyCode::Backspace => self.backspace(),
                KeyCode::Char(ch) => {
                    self.input.push(ch);
                    self.ssel = 0;
                    if ch == '@' {
                        self.refresh_files();
                    }
                }
                KeyCode::Up | KeyCode::PageUp => self.scroll += 10,
                KeyCode::Down | KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
                _ => {}
            }
            return;
        }
        match code {
            KeyCode::Char(':') => self.open_palette(),
            KeyCode::Char('f') if self.tab == Tab::Chats => self.run(Action::Full),
            KeyCode::Char('t') if self.tab == Tab::Chats => self.run(Action::Thoughts),
            KeyCode::Esc if self.tab != Tab::Chats => self.tab = Tab::Chats,
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char(n @ '1'..='5') => self.tab = TABS[n as usize - '1' as usize].0,
            KeyCode::Tab => self.tab = TABS[(TABS.iter().position(|(t, _)| *t == self.tab).unwrap_or(0) + 1) % TABS.len()].0,
            KeyCode::BackTab => self.tab = TABS[(TABS.iter().position(|(t, _)| *t == self.tab).unwrap_or(0) + TABS.len() - 1) % TABS.len()].0,
            _ => match self.tab {
                Tab::Chats => self.on_key_chats(code),
                Tab::Search => {}
                Tab::Harnesses => self.on_key_harnesses(code),
                Tab::Kernel => self.on_key_kernel(code),
                Tab::Files => self.on_key_files(code),
            },
        }
    }

    fn on_key_chats(&mut self, code: KeyCode) {
        let n = self.visible().len();
        match (code, self.focus) {
            (KeyCode::Char('j') | KeyCode::Down, Focus::List) => self.sel = (self.sel + 1).min(n.saturating_sub(1)),
            (KeyCode::Char('k') | KeyCode::Up, Focus::List) => self.sel = self.sel.saturating_sub(1),
            (KeyCode::Char('j') | KeyCode::Down, _) => self.scroll = self.scroll.saturating_sub(1),
            (KeyCode::Char('k') | KeyCode::Up, _) => self.scroll += 1,
            (KeyCode::PageDown, _) => self.scroll = self.scroll.saturating_sub(15),
            (KeyCode::PageUp, _) => self.scroll += 15,
            (KeyCode::Char('G'), _) => self.scroll = 0,
            (KeyCode::Enter | KeyCode::Char('o') | KeyCode::Right | KeyCode::Char('l'), Focus::List) => self.open_selected(),
            (KeyCode::Esc, _) if self.output.is_some() => self.output = None,
            (KeyCode::Esc, _) if !self.marked.is_empty() => self.marked.clear(),
            (KeyCode::Esc, Focus::Thread) if self.msel.is_some() => self.msel = None,
            (KeyCode::Left | KeyCode::Char('h') | KeyCode::Esc, _) => self.focus = Focus::List,
            (KeyCode::Char(' '), Focus::List) => {
                if let Some(id) = self.selected().map(|c| c.id) {
                    match self.marked.iter().position(|x| *x == id) {
                        Some(i) => drop(self.marked.remove(i)),
                        None => self.marked.push(id),
                    }
                    self.sel = (self.sel + 1).min(n.saturating_sub(1));
                }
            }
            // `z`: fold the selected chat's section (shared with the app's sidebar).
            (KeyCode::Char('z'), Focus::List) => {
                if let Some(&ci) = self.visible().get(self.sel) {
                    let key = self.section(ci).2;
                    self.fold(key);
                }
            }
            (KeyCode::Char('*'), _) => {
                let all: Vec<Uuid> = self.visible().into_iter().map(|i| self.chats[i].id).collect();
                self.marked = if self.marked.len() == all.len() { vec![] } else { all };
            }
            (KeyCode::Char('['), _) => self.move_msg(-1),
            (KeyCode::Char(']'), _) => self.move_msg(1),
            (KeyCode::Char('R'), Focus::Thread) => self.reply_to_msg(),
            (KeyCode::Char('e'), Focus::Thread) => self.edit_msg(),
            (KeyCode::Char('g'), Focus::Thread) => self.retry_msg(),
            (KeyCode::Char('<'), Focus::Thread) => self.sibling(-1),
            (KeyCode::Char('>'), Focus::Thread) => self.sibling(1),
            (KeyCode::Char('F'), Focus::Thread) => self.fork_msg(),
            (KeyCode::Char('y'), Focus::Thread) => self.copy_msg(),
            (KeyCode::Char('o'), Focus::Thread) => self.open_citations(false),
            (KeyCode::Char('O'), Focus::Thread) => self.open_citations(true),
            (KeyCode::Char('i') | KeyCode::Enter, _) => self.focus = Focus::Compose,
            (KeyCode::Char('n'), _) => self.run(Action::New),
            // `/` starts a command in the prompt (filtering the list is `/filter <words>`).
            (KeyCode::Char('/'), _) => {
                self.focus = Focus::Compose;
                if self.input.is_empty() {
                    self.input.push('/');
                }
            }
            (KeyCode::Char('r'), _) => self.run(Action::Rename),
            (KeyCode::Char('m'), _) => self.run(Action::Move),
            (KeyCode::Char('p'), _) => self.run(Action::Pin),
            (KeyCode::Char('K'), _) => self.run(Action::Distill),
            (KeyCode::Char('x'), _) => self.run(Action::Stop),
            (KeyCode::Char('d'), _) => self.run(Action::Delete),
            _ => {}
        }
    }

    /// The Search tab takes the keyboard (the query line is always live). Returns false for the
    /// keys it leaves to the tab bar (Tab, Shift-Tab).
    fn on_key_search(&mut self, code: KeyCode, mods: KeyModifiers) -> bool {
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        match code {
            KeyCode::Tab | KeyCode::BackTab => return false,
            KeyCode::Esc => self.tab = Tab::Chats,
            KeyCode::Enter => self.search(),
            KeyCode::Up => self.pick(self.hsel.saturating_sub(1)),
            KeyCode::Down => self.pick(self.hsel + 1),
            KeyCode::F(2) => self.details = !self.details,
            KeyCode::Char('f') if ctrl => {
                // Cycle the scope: every chat, then each folder that has hits.
                let mut folders: Vec<String> = self.hits.iter().filter_map(|h| self.chats.iter().find(|c| Some(c.id) == h.chat())?.folder.clone()).collect();
                folders.sort();
                folders.dedup();
                let i = self.scope.as_ref().and_then(|s| folders.iter().position(|f| f == s)).map_or(0, |i| i + 1);
                self.scope = folders.get(i).cloned();
                self.pick(0);
            }
            KeyCode::Char('u') if ctrl => self.query.clear(),
            KeyCode::Right | KeyCode::Char('o') if code == KeyCode::Right || ctrl => self.open_hit(),
            KeyCode::Backspace => drop(self.query.pop()),
            KeyCode::Char(c) if !ctrl => self.query.push(c),
            _ => {}
        }
        true
    }

    /// Hits within the scope.
    fn scoped(&self) -> Vec<&Hit> {
        self.hits.iter().filter(|h| self.scope.is_none() || self.chats.iter().any(|c| Some(c.id) == h.chat() && c.folder == self.scope)).collect()
    }

    fn search(&mut self) {
        let query = self.query.trim().to_string();
        if query.is_empty() {
            return;
        }
        if let Some(Resp::Hits(h)) = self.ask(Req::Search { query, limit: 60 }) {
            let meaning = h.iter().filter(|h| h.how != How::Text).count();
            self.note(format!("{} hits · {meaning} by meaning", h.len()), t().dim);
            self.hits = h;
            self.scope = None;
            self.pick(0);
        }
    }

    /// Picks hit `i` (clamped) and loads its chat for the preview.
    fn pick(&mut self, i: usize) {
        let n = self.scoped().len();
        self.hsel = i.min(n.saturating_sub(1));
        let Some(source) = self.scoped().get(self.hsel).map(|h| h.source.clone()) else { return self.preview = None };
        let chat = match source {
            Source::Chat { chat, .. } => chat,
            Source::Doc { doc, page, .. } => {
                if self.page.as_ref().is_none_or(|p| (p.0, p.1) != (doc, page)) {
                    self.page = match self.ask(Req::Page { doc, page }) {
                        Some(Resp::Text(t)) => Some((doc, page, t)),
                        _ => None,
                    };
                }
                return;
            }
        };
        if self.preview.as_ref().is_none_or(|c| c.id != chat) {
            self.preview = match self.ask(Req::Get(chat)) {
                Some(Resp::Chat(c)) => c,
                _ => None,
            };
        }
    }

    /// Opens the picked hit in Chats, on the branch that holds the message, scrolled to it.
    fn open_hit(&mut self) {
        let Some(h) = self.scoped().get(self.hsel).map(|h| (*h).clone()) else { return };
        if let Source::Doc { path, page, .. } = &h.source {
            // Documents open in the system's viewer.
            let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
            match std::process::Command::new(opener).arg(path).spawn() {
                Ok(_) => self.note(format!("opened {} (page {page})", file_name(path)), t().ok),
                Err(e) => self.note(format!("can't open {path}: {e}"), t().err),
            }
            return;
        }
        let Some(mut c) = self.preview.clone().filter(|c| Some(c.id) == h.chat()) else { return };
        if let Some(m) = h.msg().filter(|m| !c.thread().iter().any(|x| x.id == *m)) {
            c.head = Some(c.leaf(m)); // shown only, not saved
        }
        (self.open, self.thread, self.jump) = (Some(c.id), Some(c), h.msg());
        (self.tab, self.focus, self.output) = (Tab::Chats, Focus::Thread, None);
    }

    fn on_key_harnesses(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.fsel = (self.fsel + 1).min(self.found.len().saturating_sub(1)),
            KeyCode::Char('k') | KeyCode::Up => self.fsel = self.fsel.saturating_sub(1),
            KeyCode::Enter | KeyCode::Char('i') => {
                if let Some(id) = self.found.get(self.fsel).map(|c| c.id) {
                    self.ask(Req::Import(vec![id]));
                    self.note("imported", t().ok);
                }
            }
            KeyCode::Char('a') => self.run(Action::ImportAll),
            KeyCode::Char('s') => self.run(Action::Rescan),
            _ => {}
        }
    }

    fn on_key_kernel(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('y') => self.run(Action::Sync),
            // Also starts the kernel again after `S`.
            KeyCode::Char('r') => self.run(Action::Reconnect),
            KeyCode::Char('S') => self.run(Action::Shutdown),
            _ => {}
        }
    }

    /// The wheel scrolls the pane under the pointer (`col`), whichever has the focus.
    fn on_wheel(&mut self, up: bool, col: u16) {
        if self.palette.is_some() {
            return self.palette_wheel(up);
        }
        let over_list = !self.full && col < self.list_w;
        match self.tab {
            Tab::Chats if over_list && up => self.sel = self.sel.saturating_sub(3),
            Tab::Chats if over_list => self.sel = (self.sel + 3).min(self.visible().len().saturating_sub(1)),
            Tab::Chats if up => self.scroll += 3,
            Tab::Chats => self.scroll = self.scroll.saturating_sub(3),
            _ => {}
        }
        if self.tab == Tab::Chats {
            return;
        }
        match (self.tab, self.focus) {
            (Tab::Harnesses, _) if up => self.fsel = self.fsel.saturating_sub(1),
            (Tab::Harnesses, _) => self.fsel = (self.fsel + 1).min(self.found.len().saturating_sub(1)),
            _ => {}
        }
    }

    // ---------- view ----------

    fn view(&mut self, w: u16, h: u16) -> AnyElement<'static> {
        if w < 60 || h < 10 {
            return element! {
                View(width: w, height: h, background_color: t().bg, justify_content: JustifyContent::Center, align_items: AlignItems::Center) {
                    Text(content: format!("terminal too small ({w}×{h}) · need 60×10"), color: t().warn)
                }
            }
            .into_any();
        }
        self.regions.clear();
        let body_h = h - 1;
        let content = match self.tab {
            Tab::Chats => self.view_chats(w, body_h),
            Tab::Harnesses => self.view_harnesses(w, body_h),
            Tab::Search => self.view_search(w, body_h),
            Tab::Kernel => self.view_kernel(w, body_h),
            Tab::Files => self.view_files(w, body_h),
        };
        let footer = self.view_footer();
        let overlay = self.view_palette(w, h).or_else(|| self.view_asking(w, h));
        element! {
            View(width: w, height: h, flex_direction: FlexDirection::Column, background_color: t().bg) {
                View(height: body_h, flex_direction: FlexDirection::Row, column_gap: 1) { #(content) }
                #(footer)
                #(overlay)
            }
        }
        .into_any()
    }

    /// The terminal's window/tab title (OSC 2), written to the tty only when it changes.
    fn set_term_title(&mut self, title: &str) {
        let t = format!("{title} · kojiro");
        if t == self.term_title {
            return;
        }
        let clean: String = t.chars().filter(|c| !c.is_control()).collect();
        if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
            use std::io::Write as _;
            write!(tty, "\x1b]2;{clean}\x07").ok();
        }
        self.term_title = t;
    }

    fn view_footer(&self) -> AnyElement<'static> {
        if let Some((kind, text)) = &self.edit {
            let label = match kind {
                Edit::Filter => "filter",
                Edit::Rename => "rename",
                Edit::Move => "folder",
                Edit::Root => "index folder",
                Edit::AgentDir => "agent folder",
                Edit::Import => "import from",
                Edit::ExportChat => "export chat to",
                Edit::ExportMarkdown => "export all (Markdown) to",
                Edit::ExportJson => "export all (JSON) to",
                Edit::NewFolder => "new folder",
                Edit::RenameFolder(_) => "rename folder",
            };
            return spans(vec![Styled::new(format!("  › {label} "), t().accent).bold(), Styled::new(format!("{text}▏"), t().fg), Styled::new("   ⏎ apply · esc cancel", t().dim)], None);
        }
        // One quiet line: what the keys do here (or the latest notice), and the state of things.
        let hint = match (self.tab, self.focus) {
            (Tab::Chats, Focus::Compose) => "⏎ send · ⌥⏎ newline · / commands · ⇥ complete · esc leave",
            (Tab::Chats, Focus::Thread) if self.msel.is_some() => "R reply · e edit · g retry · < > branches · F fork · y copy · o sources · esc done",
            (Tab::Chats, _) if !self.marked.is_empty() => "␣ mark · * all · p pin · m folder · d delete · esc unmark",
            (Tab::Chats, _) => "/ commands · ^P command palette · ⌘O reasoning · i write · [ ] messages · q quit",
            (Tab::Search, _) => "⏎ search · ↑↓ pick · → open · ^F scope · esc back",
            _ => "^P command palette · esc back · q quit",
        };
        let left = match self.notice.as_ref().filter(|(t, _, _)| t.elapsed() < Duration::from_secs(6)) {
            Some((_, text, color)) => Styled::new(format!("  {text}"), *color),
            None => Styled::new(format!("  {hint}"), t().dim),
        };
        let mut right: Vec<Styled> = vec![];
        let dot = || Styled::new(" · ", t().border);
        if self.link.is_none() {
            right.extend([Styled::new("kernel offline", t().err), dot()]);
        }
        let elsewhere = self.live.keys().filter(|id| Some(**id) != self.open).count();
        if elsewhere > 0 {
            right.extend([Styled::new(format!("{} {elsewhere} generating", spinner()), t().warn), dot()]);
        }
        if self.tab != Tab::Chats {
            right.extend([Styled::new(TABS.iter().find(|(t, _)| *t == self.tab).map_or("", |(_, n)| n), t().accent), dot()]);
        }
        match Settings::load().provider() {
            Some(p) => right.push(Styled::new(p.name.clone(), t().muted)),
            None => right.push(Styled::new("no provider", t().warn)),
        }
        if let Some(m) = self.agent.mode.as_ref().and_then(|id| self.agent.modes.iter().find(|m| m.id == *id)) {
            right.extend([dot(), Styled::new(m.name.clone(), t().muted)]);
        }
        if self.cite {
            right.extend([dot(), Styled::new("docs", t().muted)]);
        }
        if self.image {
            right.extend([dot(), Styled::new("image", t().accent)]);
        }
        if let Some(e) = self.effort {
            right.extend([dot(), Styled::new(format!("effort {e}"), t().muted)]);
        }
        if let Some(c) = self.opened() {
            let ctx = match self.usage.get(&c.id) {
                Some((used, size)) if *size > 0 => format!("{}k/{}k", used / 1000, size / 1000),
                _ => match c.thread().iter().map(|m| m.text.len()).sum::<usize>() / 4 {
                    n if n < 1000 => format!("~{n} tokens"),
                    n => format!("~{:.1}k tokens", n as f64 / 1000.),
                },
            };
            right.extend([dot(), Styled::new(ctx, t().dim)]);
            if let Some(k) = self.tokens.get(&c.id) {
                right.extend([dot(), Styled::new(format!("cache {:.0}%", k.hit_rate() * 100.), t().dim)]);
            }
        }
        right.push(Styled::new(" ", t().fg));
        element! {
            View(height: 1, justify_content: JustifyContent::SpaceBetween) {
                #(spans(vec![left], None))
                #(spans(right, None))
            }
        }
        .into_any()
    }

    fn view_chats(&mut self, w: u16, h: u16) -> Vec<AnyElement<'static>> {
        let y0 = 0;
        let list_w = if self.full { 0 } else { (w / 3).clamp(28, 48) };
        let rows = h.saturating_sub(2) as usize;
        self.list_w = list_w;
        let visible = self.visible();
        self.sel = self.sel.min(visible.len().saturating_sub(1));
        // The list's lines: every section opens with its header (a folded one shows only that).
        enum Line {
            Head(String, String, usize, bool),
            Chat(usize, usize),
        }
        let filtering = !self.filter.is_empty();
        let mut lines_: Vec<Line> = vec![];
        let mut vi = 0;
        let matching = self.matching();
        let mut k = 0;
        while k < matching.len() {
            let (order, label, key) = self.section(matching[k]);
            let members: Vec<usize> = matching[k..].iter().copied().take_while(|&i| self.section(i).0 == order).collect();
            k += members.len();
            let folded = !filtering && self.folded.contains(&key);
            lines_.push(Line::Head(label, key, members.len(), folded));
            if !folded {
                for ci in members {
                    lines_.push(Line::Chat(vi, ci));
                    vi += 1;
                }
            }
        }
        let at = lines_.iter().position(|l| matches!(l, Line::Chat(i, _) if *i == self.sel)).unwrap_or(0);
        let start = at.saturating_sub(rows.saturating_sub(1)).min(at.saturating_sub(rows / 2));
        let inner = list_w.saturating_sub(5) as usize;
        let mut clicks = vec![];
        let list: Vec<AnyElement<'static>> = if lines_.is_empty() {
            vec![empty_state(if self.filter.is_empty() { "No chats" } else { "No match" }, if self.filter.is_empty() { "n starts one" } else { "/filter with nothing clears it" })]
        } else {
            lines_
                .iter()
                .enumerate()
                .skip(start)
                .take(rows)
                .map(|(row, line)| {
                    let y = y0 + 1 + (row - start) as u16;
                    let (i, ci) = match *line {
                        Line::Head(ref label, ref key, n, folded) => {
                            clicks.push((0, y, list_w, y + 1, Action::Section(key.clone())));
                            return spans(vec![Styled::new(format!(" {} {label}", if folded { "▸" } else { "▾" }), t().muted).bold(), Styled::new(format!("  {n}"), t().dim)], None);
                        }
                        Line::Chat(i, ci) => (i, ci),
                    };
                    let c = &self.chats[ci];
                    let on = i == self.sel;
                    clicks.push((0, y, list_w, y + 1, Action::Row(i)));
                    let mark = if self.marked.contains(&c.id) {
                        Styled::new("✓ ", t().accent)
                    } else if self.live.contains_key(&c.id) || c.running() {
                        Styled::new(format!("{} ", spinner()), t().code)
                    } else if c.pinned {
                        Styled::new("• ", t().warn)
                    } else {
                        Styled::new("  ", t().fg)
                    };
                    let age = ago(c.updated);
                    let title = fit(&c.title, inner.saturating_sub(age.len() + 3));
                    let pad = inner.saturating_sub(title.chars().count() + age.len() + 2);
                    let color = if Some(c.id) == self.open { t().accent } else { t().fg };
                    spans(
                        vec![select_bar(on), mark, Styled::new(title, color).bold(), Styled::new(" ".repeat(pad), t().fg), Styled::new(age, t().dim)],
                        on.then_some(t().selected),
                    )
                })
                .collect()
        };
        let mut meta = if self.filter.is_empty() { format!("{}", self.chats.len()) } else { format!("{}/{} · “{}”", visible.len(), self.chats.len(), self.filter) };
        if !self.marked.is_empty() {
            meta = format!("{} marked · {meta}", self.marked.len());
        }
        self.regions.extend(clicks);
        let meta = Some(meta);
        let left = panel("Chats", meta, self.focus == Focus::List, list_w, h, list);

        let right_w = if self.full { w } else { w.saturating_sub(list_w + 1) };
        let width = right_w as usize;
        // The composer: a rounded box with the `>` prompt; above it what goes with the message,
        // under it the slash commands matching what is typed.
        let caret = if self.focus == Focus::Compose { "▏" } else { "" };
        let mut boxed: Vec<Row> = vec![];
        if let Some(q) = self.reply.and_then(|r| self.opened()?.get(r)) {
            let first: String = q.text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_string();
            boxed.push(vec![Styled::new("↩ ", t().accent), Styled::new(fit(&first, width.saturating_sub(4)), t().dim).italic()]);
        }
        for f in &self.files {
            boxed.push(vec![Styled::new("📎 ", t().dim), Styled::new(f.name.clone(), t().dim)]);
        }
        if self.input.is_empty() && self.focus != Focus::Compose {
            boxed.push(vec![Styled::new("> ", t().dim), Styled::new("Ask anything · / for commands · ^P command palette", t().dim)]);
        } else {
            let wrapped = self.prompt_rows(caret, width.saturating_sub(2));
            let keep = wrapped.len().min(6);
            let skip = wrapped.len() - keep;
            for (i, l) in wrapped.into_iter().skip(skip).enumerate() {
                let mark = if i == 0 && skip == 0 { "> " } else { "  " };
                let mut row = vec![Styled::new(mark, t().accent).bold()];
                row.extend(l);
                boxed.push(row);
            }
        }
        // Under the box: the `@` matches, else the slash commands.
        let mentions = if self.focus == Focus::Compose { self.mention_matches() } else { vec![] };
        let slash: Vec<(String, String)> = if !mentions.is_empty() {
            mentions.iter().map(|(k, _, label, detail)| (format!("{}{label}", if *k == "chat" { "💬 " } else { "📄 " }), detail.clone())).collect()
        } else if self.focus == Focus::Compose {
            self.slash_matches()
        } else {
            vec![]
        };
        let at_list = !mentions.is_empty();
        let pop_n = slash.len().min(8);
        // Every match is reachable: the 8 rows shown follow the selection.
        self.ssel = self.ssel.min(slash.len().saturating_sub(1));
        let pop_start = self.ssel.saturating_sub(pop_n.saturating_sub(1));
        let compose_h = boxed.len() as u16 + 2;
        // A command's output: a panel above the prompt (at most 40% of the pane, its tail), the
        // conversation still above it; Esc closes it.
        let out_rows: Vec<Row> = self.output.as_ref().map(|(o, _)| md_lines(o.trim_end(), width.saturating_sub(2))).unwrap_or_default();
        let out_h = if self.output.is_some() { (out_rows.len() as u16 + 2).min(h * 2 / 5).max(3) } else { 0 };
        let thread_h = h.saturating_sub(compose_h + pop_n as u16 + out_h);
        let jump = self.jump.take();
        let mut scroll_to = None;
        let mut picked: Option<(usize, usize)> = None;
        let (title, lines) = match self.opened() {
            Some(c) => {
                let (lines, at) = thread_lines_at(c, self.live.get(&c.id), width, self.thoughts);
                // A search hit or the message cursor: bring its message into view.
                if let Some(m) = jump
                    && let Some((_, i)) = at.iter().find(|(id, _)| *id == m)
                {
                    scroll_to = Some(lines.len().saturating_sub(i + thread_h.saturating_sub(1) as usize));
                }
                if let Some(k) = self.msel.and_then(|m| at.iter().position(|(id, _)| *id == m)) {
                    picked = Some((at[k].1, at.get(k + 1).map_or(lines.len(), |n| n.1.saturating_sub(1))));
                }
                (c.title.clone(), lines)
            }
            None => ("New chat".into(), vec![]),
        };
        if let Some(v) = scroll_to {
            self.scroll = v;
        } else if self.scroll > 0 && self.grown_in == self.open {
            // Scrolled up while a reply grows below: the offset is from the bottom, so it grows
            // with it and the lines being read stay put.
            self.scroll += lines.len().saturating_sub(self.grown_len);
        }
        (self.grown_len, self.grown_in) = (lines.len(), self.open);
        let meta = self.opened().map(|c| {
            let folder = match (&c.folder, &c.source) {
                (Some(f), Some(s)) => format!("{f} {} · ", file_name(s)),
                (Some(f), None) => format!("{f} · "),
                (None, _) => String::new(),
            };
            let branches = c.msgs.iter().filter(|m| c.siblings(m).len() > 1).count();
            format!("{folder}{} msgs{}", c.thread().len(), if branches > 0 { format!(" · {branches} branches") } else { String::new() })
        });
        // No title row: the chat's title (and where it's from) goes to the terminal's title bar.
        self.set_term_title(&match &meta {
            Some(m) => format!("{title} — {m}"),
            None => title.clone(),
        });
        let body_rows = thread_h as usize;
        self.scroll = self.scroll.min(lines.len().saturating_sub(body_rows));
        let end = lines.len() - self.scroll;
        let start = end.saturating_sub(body_rows);
        let mut shown: Vec<AnyElement<'static>> = vec![];
        if lines.is_empty() && self.open.is_none() {
            // A new chat: the recent ones under it, a click away (the list itself is /chats).
            let mut recent: Vec<&Meta> = self.chats.iter().collect();
            recent.sort_by_key(|c| std::cmp::Reverse(c.updated));
            shown.push(spans(vec![], None));
            shown.push(spans(vec![Styled::new("What are we working on?", t().fg).bold()], None));
            shown.push(spans(vec![Styled::new("type below · / for commands · ↑↓ ⏎ open a recent chat · ^P command palette", t().dim)], None));
            shown.push(spans(vec![], None));
            if !recent.is_empty() {
                shown.push(spans(vec![Styled::new("Recent", t().muted).bold()], None));
            }
            let first = shown.len() as u16;
            let x0 = w - right_w;
            for (i, c) in recent.into_iter().take((thread_h as usize).saturating_sub(7).min(8)).enumerate() {
                let when = ago(c.updated);
                let title = fit(&c.title, width.saturating_sub(when.chars().count() + 6));
                let gap = width.saturating_sub(title.chars().count() + when.chars().count() + 4);
                let on = self.rsel == Some(i);
                shown.push(spans(vec![Styled::new(if on { "  ❯ " } else { "  ⏺ " }, if on { t().accent } else { t().dim }), Styled::new(title, t().fg), Styled::new(" ".repeat(gap), t().fg), Styled::new(when, t().dim)], on.then_some(t().selected)));
                let y = y0 + first + i as u16;
                self.regions.push((x0, y, w, y + 1, Action::Open(c.id)));
            }
        } else if lines.is_empty() {
            shown.push(empty_state("Empty chat", "type below · / for commands · ^P command palette"));
        } else {
            shown.extend(lines[start..end].iter().enumerate().map(|(i, r)| {
                // The cursor's message: its gutter turns into an accent bar.
                let mut r = r.clone();
                if picked.is_some_and(|(a, b)| (a..b).contains(&(start + i)))
                    && let Some(g) = r.first_mut()
                {
                    g.color = t().accent;
                    if g.text.trim().is_empty() {
                        g.text = "▎ ".into();
                    }
                }
                spans(r, None)
            }));
        }
        let thread = element! { View(width: right_w, height: thread_h, flex_direction: FlexDirection::Column, overflow: Overflow::Hidden) { #(shown) } }.into_any();
        let border = if self.focus == Focus::Compose { t().accent } else { t().border };
        let compose = element! {
            View(width: right_w, height: compose_h, border_style: BorderStyle::Single, border_edges: Edges::Top | Edges::Bottom, border_color: border, flex_direction: FlexDirection::Column, overflow: Overflow::Hidden) {
                #(boxed.into_iter().map(|r| spans(r, None)))
            }
        }
        .into_any();
        let pop: Vec<AnyElement<'static>> = slash
            .iter()
            .enumerate()
            .skip(pop_start)
            .take(pop_n)
            .map(|(i, (name, desc))| {
                let on = i == self.ssel;
                let cmd = if at_list { format!("  {:<28}", fit(name, 28)) } else { format!("  /{name:<16}") };
                spans(vec![Styled::new(cmd, if on { t().accent } else { t().fg }).bold(), Styled::new(fit(desc, width.saturating_sub(20)), t().dim)], on.then_some(t().selected))
            })
            .collect();
        let x0 = w - right_w;
        // Underneath everything else in the pane (clicks look at the newest regions first).
        self.regions.insert(0, (x0, y0, w, y0 + thread_h, Action::Focus(Focus::Thread)));
        self.regions.insert(0, (x0, y0 + thread_h + out_h, w, y0 + thread_h + out_h + compose_h, Action::Focus(Focus::Compose)));
        let output: Vec<AnyElement<'static>> = self.output.as_ref().map(|(_, running)| {
            let title = format!(" output{} ", if *running { format!(" {}", spinner()) } else { " · esc closes".into() });
            let body = out_h.saturating_sub(2) as usize;
            let rows: Vec<AnyElement<'static>> = out_rows[out_rows.len().saturating_sub(body)..].iter().map(|r| spans(r.clone(), None)).collect();
            element! {
                View(width: right_w, height: out_h, border_style: BorderStyle::Round, border_color: t().border, flex_direction: FlexDirection::Column, padding_left: 1, overflow: Overflow::Hidden) {
                    #(spans(vec![Styled::new(title, t().dim)], None))
                    #(rows)
                }
            }
            .into_any()
        }).into_iter().collect();
        let right = element! { View(width: right_w, height: h, flex_direction: FlexDirection::Column) { #(thread) #(output) #(compose) #(pop) } }.into_any();
        if self.full { vec![right] } else { vec![left, right] }
    }

    fn view_harnesses(&mut self, w: u16, h: u16) -> Vec<AnyElement<'static>> {
        let list_w = (w * 2 / 5).clamp(32, 60);
        let rows = h.saturating_sub(2) as usize;
        let start = self.fsel.saturating_sub(rows / 2);
        let inner = list_w.saturating_sub(5) as usize;
        let mut clicks = vec![];
        let list: Vec<AnyElement<'static>> = if self.found.is_empty() {
            vec![empty_state("Everything is imported", "Claude Code and octomind sessions update by themselves · s rescans")]
        } else {
            self.found
                .iter()
                .enumerate()
                .skip(start)
                .take(rows)
                .map(|(i, c)| {
                    let on = i == self.fsel;
                    let y = 2 + (i - start) as u16;
                    clicks.push((0, y, list_w, y + 1, Action::Found(i)));
                    let meta = format!("{} · {} · {}", c.folder.as_deref().unwrap_or(""), c.msgs.len(), ago(c.updated));
                    let title = fit(&c.title, inner.saturating_sub(meta.chars().count() + 2));
                    let pad = inner.saturating_sub(title.chars().count() + meta.chars().count() + 1);
                    spans(vec![select_bar(on), Styled::new(title, t().fg).bold(), Styled::new(" ".repeat(pad), t().fg), Styled::new(meta, t().dim)], on.then_some(t().selected))
                })
                .collect()
        };
        self.regions.extend(clicks);
        let left = panel("Not imported", Some(format!("{}", self.found.len())), true, list_w, h, list);
        let right_w = w.saturating_sub(list_w + 1);
        let (title, lines) = match self.found.get(self.fsel) {
            Some(c) => (c.title.clone(), thread_lines(c, None, right_w.saturating_sub(4) as usize)),
            None => ("Preview".into(), vec![]),
        };
        let shown = lines.into_iter().take(h.saturating_sub(2) as usize).map(|r| spans(r, None)).collect();
        vec![left, panel(&title, None, false, right_w, h, shown)]
    }

    fn view_search(&mut self, w: u16, h: u16) -> Vec<AnyElement<'static>> {
        let list_w = (w * 2 / 5).clamp(34, 64);
        let (list_h, query_h) = (h.saturating_sub(3), 3);
        let rows = list_h.saturating_sub(2) as usize;
        let inner = list_w.saturating_sub(5) as usize;
        let scoped = self.scoped();
        let start = self.hsel.saturating_sub(rows.saturating_sub(1) / 2);
        let mut clicks = vec![];
        let list: Vec<AnyElement<'static>> = if scoped.is_empty() {
            vec![empty_state(if self.hits.is_empty() { "Search every chat" } else { "No hits in this folder" }, "words match exactly · ≈ meaning, by embeddings")]
        } else {
            scoped
                .iter()
                .enumerate()
                .skip(start)
                .take(rows)
                .map(|(i, h)| {
                    let on = i == self.hsel;
                    let y = 2 + (i - start) as u16;
                    clicks.push((0, y, list_w, y + 1, Action::Hit(i)));
                    let (badge, color) = match h.how {
                        How::Text => ("= ", t().accent),
                        How::Meaning => ("≈ ", t().code),
                        How::Both => ("≡ ", t().ok),
                    };
                    let title = match &h.source {
                        Source::Doc { path, page, .. } => format!("{} · p.{page}", file_name(path)),
                        Source::Chat { chat, .. } => self.chats.iter().find(|c| c.id == *chat).map_or("(gone)".to_string(), |c| c.title.clone()),
                    };
                    let score = if self.details { format!(" {:.3}", h.score) } else { String::new() };
                    let head = fit(&title, inner.saturating_sub(score.len() + 2).min(28));
                    let rest = inner.saturating_sub(head.chars().count() + score.len() + 4);
                    spans(
                        vec![select_bar(on), Styled::new(badge, color).bold(), Styled::new(head, t().fg).bold(), Styled::new(score, t().dim), Styled::new(format!("  {}", fit(&h.snippet, rest)), t().muted)],
                        on.then_some(t().selected),
                    )
                })
                .collect()
        };
        let meta = match &self.scope {
            Some(f) => format!("{}/{} in {f}", scoped.len(), self.hits.len()),
            None => format!("{}", self.hits.len()),
        };
        let left = panel("Hits", Some(meta), true, list_w, list_h, list);
        let right_w = w.saturating_sub(list_w + 1);
        let width = right_w.saturating_sub(4) as usize;
        let hit = scoped.get(self.hsel).map(|h| (*h).clone());
        self.regions.extend(clicks);
        let (title, shown) = match (&self.preview, &hit) {
            (_, Some(Hit { source: Source::Doc { doc, page, path }, .. })) => match self.page.as_ref().filter(|p| (p.0, p.1) == (*doc, *page)) {
                Some((.., text)) => (format!("{} · p.{page}", file_name(path)), md_lines(text, width).into_iter().take(h.saturating_sub(2) as usize).map(|r| spans(r, None)).collect()),
                None => (file_name(path), vec![]),
            },
            (Some(c), Some(picked)) if Some(c.id) == picked.chat() => {
                let mut c = c.clone();
                if let Some(m) = picked.msg().filter(|m| !c.thread().iter().any(|x| x.id == *m)) {
                    c.head = Some(c.leaf(m));
                }
                let (mut lines, at) = thread_lines_at(&c, None, width, false);
                let from = picked.msg().and_then(|m| at.iter().find(|(id, _)| *id == m)).map_or(0, |(_, i)| *i);
                if let Some(l) = lines.get_mut(from).filter(|_| picked.msg().is_some()) {
                    for s in l.iter_mut() {
                        s.bg = Some(t().selected); // the matched message's header
                    }
                }
                let body = lines.into_iter().skip(from.saturating_sub(1)).take(h.saturating_sub(2) as usize).map(|r| spans(r, None)).collect();
                (c.title.clone(), body)
            }
            _ => ("Preview".into(), vec![]),
        };
        let preview = panel(&title, hit.map(|h| format!("{:?}", h.how).to_lowercase()), false, right_w, h, shown);
        let query = panel("Query", None, true, list_w, query_h, vec![line(Styled::new(format!("{}▏", self.query), t().fg), None)]);
        vec![
            element! { View(width: list_w, height: h, flex_direction: FlexDirection::Column) { #(left) #(query) } }.into_any(),
            preview,
        ]
    }

    fn view_kernel(&mut self, w: u16, h: u16) -> Vec<AnyElement<'static>> {
        let kv = |k: &str, v: String, c: Color| spans(vec![Styled::new(format!("{k:<14}"), t().dim), Styled::new(v, c)], None);
        let mut rows = vec![];
        match (&self.link, &self.status) {
            (Some(_), Some((_, s))) => {
                let up = now().saturating_sub(s.started);
                rows.push(kv("process", format!("pid {} · up {}h{:02}m", s.pid, up / 3600, up / 60 % 60), t().fg));
                rows.push(kv("data", kojiro_commons::store::dir().display().to_string(), t().fg));
                rows.push(kv("chats", format!("{} · database {:.1} MB · attachments {:.1} MB · read pages {:.1} MB", s.chats, s.db_bytes as f64 / 1e6, s.files_bytes as f64 / 1e6, s.docs_bytes as f64 / 1e6), t().fg));
                rows.push(kv("reading", format!("{} folders · {} pages read · {} waiting (only files asked for)", s.roots, s.reading.0, s.reading.1), if s.reading.1 > 0 { t().warn } else { t().muted }));
                rows.push(kv("maintenance", s.maintained.as_ref().map_or("daily: an hour after start, then every day".into(), |(at, r)| format!("{} ago · {r}", ago(*at))), t().muted));
                rows.push(kv("sync", if s.synced { "Turso Cloud, every minute".into() } else { "local only (Settings › Data)".into() }, if s.synced { t().ok } else { t().muted }));
                rows.push(kv("generating", if s.live.is_empty() { "nothing".into() } else { format!("{} chats", s.live.len()) }, if s.live.is_empty() { t().muted } else { t().code }));
                rows.push(kv("harnesses", format!("{} sessions not imported · watching {}", s.found, s.watched.join(", ")), t().muted));
                let (done, waiting) = s.embedded;
                rows.push(kv("embeddings", if waiting == 0 { format!("{done} messages") } else { format!("{done} messages · {waiting} waiting") }, if waiting == 0 { t().ok } else { t().warn }));
                rows.push(kv("distiller", s.distill.clone(), if s.distill.starts_with("off") { t().muted } else { t().fg }));
                if let Some(st) = &self.distill_stats {
                    let n = |op: &str| st.ops.iter().find(|(o, ..)| o == op).map_or(0, |(_, _, week)| *week);
                    let max = st.daily.iter().copied().max().unwrap_or(0).max(1);
                    let spark: String = st.daily.iter().map(|d| ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][(d * 7 / max).min(7)]).collect();
                    rows.push(kv("", format!("{} memories · {} notes kept from {} chats", st.memories, st.notes, st.chats), t().fg));
                    rows.push(kv("", format!("this week: {} added · {} updated · {} forgotten · {} skipped  {spark}", n("add"), n("update"), n("forget"), n("skip")), t().muted));
                    if let Some((at, e)) = &st.last_error {
                        rows.push(kv("", format!("last error {}: {e}", ago(*at)), t().err));
                    }
                }
            }
            _ => rows.push(kv("kernel", "not connected · r starts it".into(), t().err)),
        }
        rows.push(line(Styled::new("", t().fg), None));
        let set = Settings::load();
        rows.push(kv("provider", set.provider().map_or("none".into(), |p| p.name.clone()), t().fg));
        let a = &self.agent;
        if a.connected || a.error.is_some() {
            let mode = a.mode.as_ref().and_then(|m| a.modes.iter().find(|x| &x.id == m)).map(|m| format!(" · mode {}", m.name)).unwrap_or_default();
            rows.push(kv("agent", format!("{} {}{mode}", a.name, a.version), if a.connected { t().ok } else { t().err }));
            if let Some(e) = &a.error {
                rows.push(kv("", e.clone(), t().err));
            }
            if !a.commands.is_empty() {
                rows.push(kv("commands", a.commands.iter().map(|c| format!("/{}", c.name)).collect::<Vec<_>>().join(" "), t().muted));
            }
        }
        vec![panel("Kernel", None, true, w, h, rows)]
    }
}

/// Requests are not `Clone` (chats are big); this copies the small ones a retry needs.
fn clone_req(r: &Req) -> Req {
    serde_json::from_slice(&serde_json::to_vec(r).expect("serializes")).expect("round-trips")
}

fn spinner() -> &'static str {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    SPINNER[(ms / 100 % SPINNER.len() as u128) as usize]
}

fn ago(t: u64) -> String {
    match now().saturating_sub(t) {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or(path.to_string(), |n| n.to_string_lossy().into_owned())
}

fn fit(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>())
}

/// The thread of `c` (its current branch), plus the reply being generated, as wrapped lines.
fn thread_lines(c: &Chat, live: Option<&Partial>, width: usize) -> Vec<Row> {
    thread_lines_at(c, live, width, false).0
}

/// [`thread_lines`], plus the line each message starts at. Laid out like Claude Code: your
/// messages behind `>`, replies behind `⏺`, reasoning behind `✻`, attachments and tools behind `⎿`,
/// everything else on a two-column gutter.
fn thread_lines_at(c: &Chat, live: Option<&Partial>, width: usize, thoughts: bool) -> (Vec<Row>, Vec<(Uuid, usize)>) {
    let (mut out, mut at) = (vec![], vec![]);
    let w = width.saturating_sub(2).max(1);
    let gutter = |mark: &str, color: Color, row: Row| -> Row {
        let mut r = vec![Styled::new(mark.to_string(), color)];
        r.extend(row);
        r
    };
    for m in c.thread() {
        at.push((m.id, out.len()));
        if m.role == Role::User {
            let shown = kojiro_commons::store::Ref::plain(&m.text);
            for (i, l) in shown.trim_end().lines().flat_map(|l| textwrap::wrap(l, w).into_iter().map(|s| s.into_owned()).collect::<Vec<_>>()).enumerate() {
                out.push(gutter(if i == 0 { "> " } else { "  " }, t().dim, vec![Styled::new(l, t().muted)]));
            }
        } else {
            if !m.thought.trim().is_empty() {
                if thoughts {
                    out.extend(thought_rows(m.thought.lines(), w));
                } else {
                    let words = m.thought.split_whitespace().count();
                    out.push(gutter("✻ ", t().dim, vec![Styled::new(format!("Thought · {words} words "), t().dim).italic(), Styled::new("(⌘O to expand)", t().dim)]));
                }
            }
            out.extend(refs_line(&m.refs, w));
            out.extend(step_lines(&m.steps, &m.plan, w, thoughts));
            let mut first = true;
            for row in md_lines(&m.text, w) {
                let mark = if first && !row.is_empty() { "⏺ " } else { "  " };
                first &= row.is_empty();
                out.push(gutter(mark, t().fg, row));
            }
        }
        for f in &m.files {
            out.push(gutter("  ", t().dim, vec![Styled::new(format!("⎿  📎 {}", f.name), t().dim)]));
        }
        out.push(vec![]);
    }
    if let Some(p) = live {
        let thought: Vec<&str> = p.thought.lines().filter(|l| !l.trim().is_empty()).collect();
        out.extend(thought_rows(thought[thought.len().saturating_sub(3)..].iter().copied(), w));
        out.extend(refs_line(&p.refs, w));
        out.extend(step_lines(&p.steps, &p.plan, w, thoughts));
        let mut first = true;
        for row in md_lines(&p.text, w) {
            let mark = if first && !row.is_empty() { "⏺ " } else { "  " };
            first &= row.is_empty();
            out.push(gutter(mark, t().fg, row));
        }
        let verb = if p.text.is_empty() { "Thinking" } else { "Writing" };
        out.push(vec![]);
        out.push(gutter(&format!("{} ", spinner()), t().warn, vec![Styled::new(format!("{verb}… "), t().warn), Styled::new(format!("({}s · esc to interrupt)", now().saturating_sub(p.started)), t().dim)]));
    }
    (out, at)
}

/// Reasoning, dim and italic, wrapped to `w`: `✻` on its first row only, the rest indented.
fn thought_rows<'a>(lines: impl Iterator<Item = &'a str>, w: usize) -> Vec<Row> {
    lines
        .filter(|l| !l.trim().is_empty())
        .flat_map(|l| textwrap::wrap(l, w).into_iter().map(|s| s.into_owned()).collect::<Vec<_>>())
        .enumerate()
        .map(|(i, l)| vec![Styled::new(if i == 0 { "✻ " } else { "  " }, t().dim), Styled::new(l, t().dim).italic()])
        .collect()
}

/// `⎿ context: notes.pdf p.3 · Chat title`: what went into a reply besides the conversation.
fn refs_line(refs: &[kojiro_commons::store::Ref], w: usize) -> Option<Row> {
    let mut seen = std::collections::HashSet::new();
    let items: Vec<String> = refs
        .iter()
        .filter(|r| seen.insert((r.kind.as_str(), r.id, r.page)))
        .map(|r| match (r.kind.as_str(), r.page) {
            ("chat", _) => format!("💬 {}", r.label),
            (_, 0) => r.label.clone(),
            (_, p) => format!("{} p.{p}", r.label),
        })
        .collect();
    (!items.is_empty()).then(|| vec![Styled::new("  ⎿ context: ", t().dim), Styled::new(fit(&items.join(" · "), w.saturating_sub(14)), t().accent)])
}

/// An agent's plan and steps, Claude Code style: `⏺ Bash(cargo test) ✓` with `⎿` and the
/// output's first line; `full` (t) adds the input and more of the output.
fn step_lines(steps: &[kojiro_commons::store::Step], plan: &[kojiro_commons::store::PlanItem], w: usize, full: bool) -> Vec<Row> {
    let mut out = vec![];
    for p in plan {
        let (mark, color) = match p.status.as_str() {
            "completed" => ("☑ ", t().ok),
            "in_progress" => ("◐ ", t().accent),
            _ => ("☐ ", t().dim),
        };
        out.push(vec![Styled::new("  ", t().fg), Styled::new(mark, color), Styled::new(fit(&p.text, w.saturating_sub(4)), t().muted)]);
    }
    for s in steps {
        let (mark, color) = match s.status.as_str() {
            "completed" => ("✓", t().ok),
            "failed" => ("✗", t().err),
            _ => ("…", t().warn),
        };
        let title = Styled::new(fit(&s.title, w.saturating_sub(6)), t().fg).bold();
        // A step on a file: ⌘-click opens it.
        let title = if s.path.starts_with('/') { title.link(s.path.clone()) } else { title };
        out.push(vec![Styled::new("⏺ ", if s.status == "failed" { t().err } else { t().ok }), title, Styled::new(format!(" {mark}"), color)]);
        let body: Vec<&str> = s.output.lines().filter(|l| !l.trim().is_empty()).collect();
        if full {
            // Highlighted like code in replies: the command as bash, a diff as diff, …
            let (input, output) = s.fenced();
            let clip = |md: String, n: usize| -> String { md.lines().take(n + 1).chain(md.lines().last().filter(|_| md.lines().count() > n + 1)).collect::<Vec<_>>().join("\n") };
            for (i, row) in md_lines(&clip(input, 6), w.saturating_sub(4)).into_iter().enumerate() {
                let mut r = vec![Styled::new(if i == 0 { "  ⎿ " } else { "    " }, t().dim)];
                r.extend(row);
                out.push(r);
            }
            for row in md_lines(&clip(output, 14), w.saturating_sub(4)) {
                let mut r = vec![Styled::new("    ", t().dim)];
                r.extend(row);
                out.push(r);
            }
        } else if let Some(first) = body.first() {
            let more = if body.len() > 1 { format!("  (+{} lines · ⌘O)", body.len() - 1) } else { String::new() };
            out.push(vec![Styled::new("  ⎿ ", t().dim), Styled::new(fit(first, w.saturating_sub(8 + more.len())), t().dim), Styled::new(more, t().dim)]);
        }
    }
    out
}

fn md_lines(text: &str, width: usize) -> Vec<Row> {
    markdown::render(text, width)
}

/// Left accent bar marking the selected row.
fn select_bar(on: bool) -> Styled {
    if on { Styled::new("▌", t().accent) } else { Styled::new(" ", t().fg) }
}

/// A centred two-line message for an empty list.
fn empty_state(title: &str, hint: &str) -> AnyElement<'static> {
    let (title, hint) = (title.to_owned(), hint.to_owned());
    element! {
        View(flex_grow: 1.0, flex_direction: FlexDirection::Column, justify_content: JustifyContent::Center, align_items: AlignItems::Center) {
            Text(content: title, color: t().fg, weight: Weight::Bold)
            Text(content: hint, color: t().dim)
        }
    }
    .into_any()
}

/// One row: a single styled line, never wrapped (row counts drive scrolling).
fn line(s: Styled, bg: Option<Color>) -> AnyElement<'static> {
    spans(vec![s], bg)
}

fn spans(parts: Vec<Styled>, bg: Option<Color>) -> AnyElement<'static> {
    element! {
        View(height: 1, background_color: bg, flex_direction: FlexDirection::Row, overflow: Overflow::Hidden, flex_shrink: 0.0) {
            #(parts.into_iter().map(|p| element! {
                View(background_color: p.bg, flex_shrink: 0.0) {
                    Text(content: p.text, color: p.color, weight: if p.bold { Weight::Bold } else { Weight::Normal }, italic: p.italic, wrap: TextWrap::NoWrap, hyperlink: p.link)
                }
            }))
        }
    }
    .into_any()
}

/// Where a new chat started here works: the git repository kojiro was started in (an agent then
/// works in it, as Claude Code does in the folder it starts in); elsewhere, nowhere in particular.
pub(crate) fn here() -> Option<String> {
    let dir = std::env::current_dir().ok()?;
    kojiro_commons::git::root(&dir).map(|r| r.to_string_lossy().into_owned())
}

/// A desktop notification through the terminal (OSC 9: WezTerm, iTerm2, Ghostty, Windows
/// Terminal; others ignore it).
fn notify(text: &str) {
    let clean: String = text.chars().filter(|c| !c.is_control() && *c != ';').take(200).collect();
    if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        use std::io::Write as _;
        write!(tty, "\x1b]9;{clean}\x07").ok();
    }
}

/// The harnesses whose sessions get a section of the chat list.
const HARNESSES: [&str; 2] = ["Claude Code", "octomind"];

/// A rounded box of exactly `width`×`height` with the title set into its top border:
/// `╭─ Title ──────── meta ─╮`. Focused panels get the accent border.
fn panel(title: &str, meta: Option<String>, focused: bool, width: u16, height: u16, rows: Vec<AnyElement<'static>>) -> AnyElement<'static> {
    let color = if focused { t().accent } else { t().border };
    let inner = width.saturating_sub(2) as usize;
    let title = fit(title, inner.saturating_sub(6));
    let meta = meta.map(|m| fit(&m, inner.saturating_sub(title.chars().count() + 8)));
    let used = 3 + title.chars().count() + meta.as_ref().map_or(0, |m| m.chars().count() + 3);
    let fill = "─".repeat(inner.saturating_sub(used));
    let mut top = vec![Styled::new("╭─ ", color), Styled::new(title, if focused { t().fg } else { t().muted }).bold(), Styled::new(format!(" {fill}"), color)];
    if let Some(m) = meta {
        top.push(Styled::new(format!(" {m} "), t().dim));
        top.push(Styled::new("─", color));
    }
    top.push(Styled::new("╮", color));
    element! {
        View(width, height, flex_direction: FlexDirection::Column, flex_shrink: 0.0) {
            #(spans(top, None))
            View(
                flex_grow: 1.0,
                border_style: BorderStyle::Round,
                border_color: color,
                border_edges: Edges::Left | Edges::Right | Edges::Bottom,
                flex_direction: FlexDirection::Column,
                overflow: Overflow::Hidden,
                padding_left: 1,
            ) {
                #(rows)
            }
        }
    }
    .into_any()
}

/// Hands the initial `App` to the root component, which takes it once on first render.
static APP: Mutex<Option<App>> = Mutex::new(None);

/// Runs on a blocking thread of the CLI's runtime: requests use `Handle::block_on`, and iocraft's
/// loop runs on its own executor, so no runtime is nested.
pub fn run(rt: Handle) -> anyhow::Result<()> {
    theme::set(theme::load(Settings::load().tui_theme.as_deref().unwrap_or("kojiro")));
    let link = rt.block_on(Link::connect())?;
    *APP.lock().unwrap() = Some(App::new(rt.clone(), Some(link.clone())));
    loop {
        let wake = link.events()?;
        let ran = futures::executor::block_on(element!(Root(rt: Some(rt.clone()), wake: Mutex::new(Some(wake)))).fullscreen());
        // iocraft popped its own keyboard flags; pop the ones `Root` pushed.
        keyboard_flags(false);
        ran?;
        // `Root` hands the app back when it steps aside for something; then it comes back.
        let Some(mut app) = APP.lock().unwrap().take() else { return Ok(()) };
        match app.suspend.take() {
            Some(Suspend::EditSettings) => match crate::edit_settings() {
                Ok(true) => app.note("settings saved", t().ok),
                Ok(false) => app.note("settings unchanged", t().dim),
                Err(e) => app.note(format!("✗ {e:#}"), t().err),
            },
            Some(Suspend::Claude { folder, transcript }) => match std::process::Command::new("claude").arg("--resume").arg(&transcript).current_dir(&folder).status() {
                Ok(_) => app.note("back from Claude Code (its turns come into the chat)", t().ok),
                Err(e) => app.note(format!("✗ claude: {e}"), t().err),
            },
            None => return Ok(()),
        }
        app.quit = false;
        app.reload();
        *APP.lock().unwrap() = Some(app);
    }
}

/// The kitty keyboard protocol with modifiers disambiguated (1) and key releases (2): iocraft
/// asks for releases only, and without the first flag terminals don't report ⌘ (Super).
/// Terminals without the protocol ignore it (WezTerm needs `enable_kitty_keyboard = true`).
/// Written to the tty: iocraft holds stdout while it renders, and pushes its own flags when input
/// starts, so ours must go on top of the stack after that (from the first render on).
fn keyboard_flags(on: bool) {
    use std::io::Write;
    if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        tty.write_all(if on { b"\x1b[>3u" } else { b"\x1b[<1u" }).and_then(|()| tty.flush()).ok();
    }
}

#[derive(Default, Props)]
struct RootProps {
    rt: Option<Handle>,
    /// Kernel events, only to schedule re-renders (the `App` reads its own copy).
    wake: Mutex<Option<broadcast::Receiver<Event>>>,
}

#[component]
fn Root(props: &RootProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let mut app = hooks.use_ref(|| APP.lock().unwrap().take().expect("tui: App was not installed"));
    // Bumped by kernel events, the 1 s clock and input; changing it schedules a re-render.
    let mut tick = hooks.use_state(|| 0u64);
    let (w, h) = hooks.use_terminal_size();
    let system = hooks.use_context_mut::<SystemContext>();

    let rt = props.rt.clone().expect("tui: tokio handle missing");
    let wake = props.wake.lock().unwrap().take();
    // Pushed on the second render, once iocraft has set up input (and pushed its own flags).
    let mut renders = hooks.use_ref(|| 0u8);
    hooks.use_future(async move {
        let mut wake = wake;
        loop {
            // While a reply streams, events arrive in bursts: re-render at most every 50 ms.
            let rx = wake.take();
            let (rx, _) = rt
                .spawn(async move {
                    let Some(mut rx) = rx else {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        return (None, ());
                    };
                    tokio::select! {
                        _ = rx.recv() => tokio::time::sleep(Duration::from_millis(50)).await,
                        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
                    (Some(rx), ())
                })
                .await
                .unwrap_or((None, ()));
            wake = rx;
            tick += 1;
        }
    });
    hooks.use_terminal_events(move |ev| {
        let mut a = app.write();
        match ev {
            TerminalEvent::Key(k) if k.kind != KeyEventKind::Release => a.on_key(k.code, k.modifiers),
            TerminalEvent::FullscreenMouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left) => a.on_click(m.column, m.row),
            TerminalEvent::FullscreenMouse(m) if m.kind == MouseEventKind::ScrollUp => a.on_wheel(true, m.column),
            TerminalEvent::FullscreenMouse(m) if m.kind == MouseEventKind::ScrollDown => a.on_wheel(false, m.column),
            _ => return,
        }
        tick += 1;
    });

    if *renders.read() < 2 {
        *renders.write() += 1;
        if *renders.read() == 2 {
            keyboard_flags(true);
        }
    }
    let mut a = app.write();
    a.refresh();
    if a.quit {
        if a.suspend.is_some() {
            let rt = a.rt.clone();
            *APP.lock().unwrap() = Some(std::mem::replace(&mut *a, App::new(rt, None)));
        }
        system.exit();
    }
    a.view(w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_marks_only_its_first_row() {
        let rows = thought_rows("first thought that wraps over several rows\n\nsecond".lines(), 12);
        assert!(rows.len() > 2);
        assert_eq!(rows[0][0].text, "✻ ");
        assert!(rows[1..].iter().all(|r| r[0].text == "  "), "only the first row has the mark");
    }

    fn app() -> App {
        let rt = Box::leak(Box::new(tokio::runtime::Runtime::new().unwrap()));
        let mut a = App::new(rt.handle().clone(), None);
        a.folded.clear(); // the tests' list, not the folds of whoever runs them
        let mut c = Chat::new();
        c.title = "Galois groups of cyclotomic fields".into();
        c.folder = Some("Math".into());
        c.pinned = true;
        let u = c.push(None, Role::User, "Why is [Q(ζn):Q] = φ(n)?".into(), vec![], None);
        c.push(Some(u), Role::Assistant, "## Why\n\nBecause $\\Phi_n$ is **irreducible** over $\\mathbb{Q}$ [1](kojiro://doc/x/3), so\n\n$$[\\mathbb{Q}(\\zeta_n):\\mathbb{Q}] = \\deg \\Phi_n = \\varphi(n)$$\n\n- the roots are the *primitive* $n$-th roots of unity\n- there are $\\varphi(n)$ of them\n\n```rust\nfn phi(n: u64) -> u64 { 0 }\n```".into(), vec![], None);
        let mut d = Chat::new();
        d.title = "Turso writer ordering".into();
        d.push(None, Role::User, "Why do saves land out of order?".into(), vec![], None);
        a.open = Some(d.id);
        a.live.insert(d.id, Partial { text: "Each persist spawned its own task, so".into(), thought: "Look at persist()".into(), steps: vec![kojiro_commons::store::Step { id: "1".into(), kind: "read".into(), title: "Read db.rs".into(), status: "completed".into(), output: "fn persist() {}".into(), ..Default::default() }], plan: vec![], refs: vec![], started: now() });
        a.chats = vec![Meta::of(&c), Meta::of(&d)];
        a.thread = Some(d);
        a.found = vec![{
            let mut f = c.clone();
            f.title = "kojiro kernel plan".into();
            f.folder = Some("Claude Code".into());
            f
        }];
        a
    }

    /// `cargo test -p kojiro-cli frames -- --nocapture` prints each tab as text.
    #[test]
    fn frames() {
        let mut a = app();
        a.query = "galois group".into();
        a.hits = vec![
            Hit { source: Source::Chat { chat: a.chats[0].id, msg: None }, snippet: "Galois groups of cyclotomic fields".into(), how: How::Text, score: 0.033 },
            Hit { source: Source::Doc { doc: Uuid::new_v4(), page: 12, path: "/University/ALyG II/Tema 3.pdf".into() }, snippet: "Una cónica es el lugar de ceros de una forma cuadrática".into(), how: How::Both, score: 0.032 },
            Hit { source: Source::Chat { chat: a.chats[1].id, msg: None }, snippet: "Why do saves land out of order?".into(), how: How::Meaning, score: 0.016 },
        ];
        for tab in [Tab::Chats, Tab::Search, Tab::Harnesses, Tab::Kernel] {
            a.tab = tab;
            println!("{}", a.view(110, 18).to_string());
        }
        a.tab = Tab::Chats;
        a.marked = a.chats.iter().map(|c| c.id).collect();
        println!("{}", a.view(110, 18).to_string());
        a.marked.clear();
        a.focus = Focus::Compose;
        a.input = "and the Galois group?".into();
        println!("{}", a.view(110, 18).to_string());
        // Full screen on the Markdown + math chat.
        a.thread = None;
        a.open = Some(a.chats[0].id);
        a.full = true;
        a.focus = Focus::Thread;
        a.input.clear();
        let c = a.found[0].clone();
        a.thread = Some(Chat { id: a.chats[0].id, ..c });
        println!("{}", a.view(110, 24).to_string());
        a.full = false;
        // The palette, filtered.
        a.palette = Some(Palette::test("comp"));
        println!("{}", a.view(110, 18).to_string());
        // The theme picker on a Helix theme, if Helix is installed.
        a.run(Action::Themes);
        if let Some(i) = theme::names().iter().position(|n| n == "catppuccin_mocha") {
            a.palette.as_mut().unwrap().sel = i;
            a.palette_wheel(false);
            a.palette_wheel(true);
            assert_ne!(t(), theme::KOJIRO);
            println!("{}", a.view(110, 18).to_string());
        }
        a.run(Action::Dismiss);
        assert_eq!(t(), theme::KOJIRO); // esc restores
        assert!(a.palette.is_none());
    }

    /// A new chat lists the recent ones; a click opens one.
    #[test]
    fn new_chat_lists_recent_chats() {
        let mut a = app();
        (a.open, a.thread) = (None, None);
        let frame = a.view(110, 18).to_string();
        println!("{frame}");
        assert!(frame.contains("Recent") && frame.contains("Turso writer ordering"));
        let (x, y, ..) = a.regions.iter().find(|r| matches!(r.4, Action::Open(_))).cloned().unwrap();
        a.on_click(x + 4, y);
        assert!(a.open.is_some());
    }

    /// Clicks land on what was drawn there: a chat row, a palette entry, the dialog's buttons.
    #[test]
    fn clicks_hit_regions() {
        let mut a = app();
        (a.full, a.focus) = (false, Focus::List);
        a.folded.clear(); // not the folds of whoever runs the tests
        a.view(110, 18);
        // Rows: Pinned header, the pinned chat, Today header, the second chat.
        a.on_click(5, 4);
        assert_eq!(a.sel, 1);
        a.full = true;
        a.palette = Some(Palette::test("show the chat list"));
        a.view(110, 18);
        a.on_click(40, 4); // first entry: "Show the chat list"
        assert!(!a.full && a.palette.is_none());
        a.focus = Focus::List;
        // Delete asks first; Cancel keeps the chat, the dialog's Delete removes it.
        a.on_key(KeyCode::Char('d'), KeyModifiers::empty());
        assert!(a.asking.is_some() && a.chats.len() == 2);
        a.on_key(KeyCode::Esc, KeyModifiers::empty());
        assert!(a.asking.is_none() && a.chats.len() == 2);
        a.on_key(KeyCode::Char('d'), KeyModifiers::empty());
        let frame = a.view(110, 18).to_string();
        println!("{frame}");
        let (x, y, ..) = a.regions.iter().find(|r| r.4 == Action::Answer(true)).cloned().unwrap();
        a.on_click(x, y);
        assert!(a.asking.is_none() && a.chats.len() == 1 && !a.sure);
    }
}
