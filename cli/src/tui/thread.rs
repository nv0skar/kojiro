//! The thread pane's message cursor (`[` / `]`) and what it acts on, and the composer's extras
//! (reply, attachments, image generation, effort, slash completion): what the app does per
//! message, from the keyboard.

use base64::Engine as _;
use kojiro_commons::store::{Attachment, Msg};

use super::*;

/// kojiro's own slash commands (an agent's command of the same name wins): name, what it does.
const COMMANDS: &[(&str, &str)] = &[
    ("new", "start a new chat"),
    ("clear", "start a new chat"),
    ("search", "search chats and documents: /search <words>"),
    ("rename", "rename this chat: /rename <title>"),
    ("filter", "filter the chat list: /filter <words> (nothing clears it)"),
    ("diff", "what changed in this chat's working folder (git diff)"),
    ("rename-folder", "rename a knowledge folder: /rename-folder <old> → <new>"),
    ("move", "move this chat to a folder: /move <folder> (- for none)"),
    ("pin", "pin or unpin this chat"),
    ("delete", "delete this chat"),
    ("fork", "copy this chat into a new one"),
    ("retry", "generate the last reply again, as a new branch"),
    ("copy", "copy the last reply"),
    ("branches", "switch to another branch of this chat"),
    ("attach", "attach a file to the next message: /attach <path>"),
    ("image", "image generation on or off"),
    ("effort", "reasoning effort: /effort low|medium|high|default"),
    ("docs", "documents from the knowledge folders in answers, on or off"),
    ("thoughts", "show or hide the reasoning of replies"),
    ("provider", "switch provider: /provider <name>"),
    ("mode", "switch the agent's mode: /mode <name>"),
    ("theme", "pick a theme: /theme <name>"),
    ("chats", "show or hide the chat list"),
    ("settings", "edit the settings in $EDITOR"),
    ("export", "export this chat: /export <folder>"),
    ("import", "import chats: /import <path>"),
    ("sync", "sync with Turso Cloud now"),
    ("distill", "distill this chat now, or set it: /distill on|off|auto"),
    ("harnesses", "Claude Code and octomind sessions not imported yet"),
    ("files", "the knowledge folders' files: what was read, and what to read"),
    ("claude", "continue this chat in Claude Code: /claude [folder]"),
    ("folder", "this chat's working folder (agents start there): /folder <path> | -"),
    ("kernel", "the kernel: status, stop, documents"),
    ("help", "everything kojiro can do"),
    ("quit", "leave kojiro"),
];

/// Effort levels `^E` cycles through (None: the provider's default).
const EFFORTS: [Option<&str>; 4] = [None, Some("low"), Some("medium"), Some("high")];

impl App {
    /// The open chat's current branch, oldest first.
    fn thread_msgs(&self) -> Vec<Msg> {
        self.opened().map(Chat::thread).unwrap_or_default()
    }

    /// The message under the cursor, when it is on the current branch.
    pub(super) fn picked_msg(&self) -> Option<Msg> {
        let id = self.msel?;
        self.thread_msgs().into_iter().find(|m| m.id == id)
    }

    /// Moves the cursor `d` messages (starting from the newest) and brings it into view.
    pub(super) fn move_msg(&mut self, d: isize) {
        let ids: Vec<Uuid> = self.thread_msgs().iter().map(|m| m.id).collect();
        if ids.is_empty() {
            return;
        }
        let at = self.msel.and_then(|id| ids.iter().position(|x| *x == id)).map_or(ids.len() as isize, |i| i as isize);
        let i = (at + d).clamp(0, ids.len() as isize - 1) as usize;
        self.msel = Some(ids[i]);
        self.jump = self.msel;
        self.focus = Focus::Thread;
        self.output = None;
    }

    /// Saves `c` and starts its reply with the composer's settings.
    pub(super) fn start_turn(&mut self, c: Chat) {
        let id = c.id;
        self.upsert(c.clone());
        self.open = Some(id);
        self.scroll = 0;
        let effort = self.effort.map(String::from);
        if self.ask(Req::Save(c)).is_some() && self.ask(Req::Turn { chat: id, image: self.image, effort, provider: None, cite: self.cite }).is_some() {
            self.live.insert(id, Partial { started: now(), ..Default::default() });
        }
    }

    /// `R`: the next message quotes this one.
    pub(super) fn reply_to_msg(&mut self) {
        if let Some(m) = self.picked_msg() {
            self.reply = Some(m.id);
            self.focus = Focus::Compose;
        }
    }

    /// `e`: a question back in the composer; sending it starts a branch beside the original.
    pub(super) fn edit_msg(&mut self) {
        let Some(m) = self.picked_msg().filter(|m| m.role == Role::User) else { return self.note("e edits your messages; g retries replies", t().dim) };
        if let Some(c) = self.thread.as_mut() {
            c.head = m.parent;
        }
        self.input = m.text;
        self.focus = Focus::Compose;
        self.note("editing: ⏎ sends it as a new branch", t().accent);
    }

    /// `g`: the reply generated again, as a new branch beside it.
    pub(super) fn retry_msg(&mut self) {
        let Some(m) = self.picked_msg().filter(|m| m.role == Role::Assistant) else { return self.note("g retries replies; e edits your messages", t().dim) };
        let Some(mut c) = self.opened().cloned() else { return };
        if self.live.contains_key(&c.id) {
            return self.note("still generating; x stops it", t().warn);
        }
        c.head = m.parent;
        self.msel = None;
        self.start_turn(c);
    }

    /// `<` / `>`: the previous or next branch at the cursor's message.
    pub(super) fn sibling(&mut self, d: isize) {
        let (Some(m), Some(mut c)) = (self.picked_msg(), self.opened().cloned()) else { return };
        if c.siblings(&m).len() < 2 {
            return self.note("no other branch here", t().dim);
        }
        c.switch(m.id, d);
        // The cursor follows to the sibling now on screen.
        let at = self.thread_msgs().iter().position(|x| x.id == m.id);
        self.upsert(c.clone());
        self.msel = at.and_then(|i| c.thread().get(i).map(|x| x.id));
        self.ask(Req::Save(c));
    }

    /// `F`: a new chat with the thread up to the cursor.
    pub(super) fn fork_msg(&mut self) {
        let (Some(m), Some(c)) = (self.picked_msg(), self.opened()) else { return };
        let f = c.fork(m.id);
        let (id, title) = (f.id, f.title.clone());
        self.upsert(f.clone());
        if self.ask(Req::Save(f)).is_some() {
            self.run(Action::Open(id));
            self.note(format!("forked into “{title}”"), t().ok);
        }
    }

    /// `y`: the message's Markdown to the clipboard.
    pub(super) fn copy_msg(&mut self) {
        if let Some(m) = self.picked_msg() {
            copy(&m.text);
            self.note("copied", t().ok);
        }
    }

    pub(super) fn copy_last(&mut self) {
        match self.thread_msgs().into_iter().rev().find(|m| m.role == Role::Assistant) {
            Some(m) => {
                copy(&m.text);
                self.note("copied the last reply", t().ok);
            }
            None => self.note("no reply to copy", t().dim),
        }
    }

    /// `o`: the pages the message cites, in the side pane; `O`: their files, in the system viewer.
    pub(super) fn open_citations(&mut self, files: bool) {
        let Some(m) = self.picked_msg() else { return };
        let cites = citations(&m.text);
        if cites.is_empty() {
            return self.note("no citations in this message", t().dim);
        }
        if files {
            let mut docs: Vec<Uuid> = cites.iter().map(|c| c.0).collect();
            docs.dedup();
            for doc in docs {
                if let Some(Resp::Text(path)) = self.ask(Req::DocPath(doc)) {
                    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
                    std::process::Command::new(opener).arg(&path).spawn().ok();
                }
            }
            return;
        }
        let mut out = String::new();
        for (doc, page) in cites {
            let path = match self.ask(Req::DocPath(doc)) {
                Some(Resp::Text(p)) => file_name(&p),
                _ => doc.to_string()[..8].to_string(),
            };
            let text = match self.ask(Req::Page { doc, page }) {
                Some(Resp::Text(t)) => t,
                _ => "(page not read yet)".into(),
            };
            out += &format!("## {path} · p.{page}\n\n{text}\n\n");
        }
        self.output = Some((out, false));
    }

    /// `^G`.
    pub(super) fn toggle_image(&mut self) {
        self.image = !self.image;
        self.note(if self.image { "image generation on" } else { "image generation off" }, t().dim);
    }

    /// `^E`: the next effort level.
    pub(super) fn cycle_effort(&mut self) {
        let i = EFFORTS.iter().position(|e| *e == self.effort).unwrap_or(0);
        self.effort = EFFORTS[(i + 1) % EFFORTS.len()];
        self.note(format!("effort: {}", self.effort.unwrap_or("default")), t().dim);
    }

    /// `/attach <path>`: the file goes with the next message.
    pub(super) fn attach(&mut self, raw: &str) {
        let path = expand(raw.trim());
        match Attachment::import(&path) {
            Ok(a) => {
                self.note(format!("attached {}", a.name), t().ok);
                self.files.push(a);
            }
            Err(e) => self.note(format!("✗ {e:#}"), t().err),
        }
    }

    /// Tab in the composer: completes `/attach` paths, and slash commands.
    pub(super) fn complete(&mut self) {
        if let Some(raw) = self.input.strip_prefix("/attach ") {
            if let Some(done) = complete_path(raw) {
                self.input = format!("/attach {done}");
            }
            return;
        }
        if let Some(picked) = self.slash_matches().get(self.ssel) {
            self.input = format!("/{} ", picked.0);
            self.ssel = 0;
        }
    }

    /// Runs one of kojiro's slash commands; false when `name` isn't one (or the agent has it).
    pub(super) fn slash(&mut self, name: &str, arg: &str) -> bool {
        if self.agent.commands.iter().any(|c| c.name == name) || !COMMANDS.iter().any(|(n, _)| *n == name) {
            return false;
        }
        let open = self.open;
        match name {
            "new" | "clear" => self.run(Action::New),
            "chats" => self.run(Action::Full),
            "search" => {
                (self.tab, self.query) = (Tab::Search, arg.to_string());
                if !arg.is_empty() {
                    self.search();
                }
            }
            "distill" if !arg.is_empty() => {
                let mode = match arg { "on" | "always" => Some(true), "off" | "never" => Some(false), "auto" => None, _ => {
                    self.note("/distill on | off | auto", t().warn);
                    return true;
                } };
                if let Some(mut c) = self.opened().cloned() {
                    c.distill = mode;
                    self.upsert(c.clone());
                    self.ask(Req::Save(c));
                    self.note(format!("distillation: {}", match mode { Some(true) => "always", Some(false) => "never", None => "follows the distiller" }), t().ok);
                }
            }
            "diff" => {
                let dir = self.opened().and_then(|c| c.cwd.clone()).map(std::path::PathBuf::from).or_else(|| {
                    Settings::load().provider().and_then(|p| match &p.backend {
                        kojiro_commons::store::Backend::Acp { cwd, sandbox, .. } => Some(kojiro_commons::acp::work_dir(&p.name, cwd.as_deref(), *sandbox)),
                        _ => None,
                    })
                });
                let dir = if arg.is_empty() { dir } else { Some(expand(arg)) };
                match dir.map(|d| kojiro_commons::git::diff(&d)) {
                    Some(Ok(md)) => self.output = Some((md, false)),
                    Some(Err(e)) => self.note(format!("✗ {e:#}"), t().err),
                    None => self.note("no working folder: /folder sets one, or /diff <path>", t().warn),
                }
            }
            "filter" => {
                self.filter = arg.to_string();
                self.sel = 0;
                (self.focus, self.full) = (Focus::List, false);
                self.note(if arg.is_empty() { "filter cleared".to_string() } else { format!("filter: {arg}") }, t().dim);
            }
            "rename-folder" => match arg.split_once(" → ").or_else(|| arg.split_once(" -> ")).or_else(|| arg.split_once(char::is_whitespace)) {
                Some((old, new)) if !new.trim().is_empty() => match self.ask(Req::RenameRoot(old.trim().to_string(), new.trim().to_string())) {
                    Some(Resp::Err(e)) => self.note(format!("✗ {e}"), t().err),
                    _ => {
                        self.note(format!("renamed {old} → {}", new.trim()), t().ok);
                        self.load_files();
                    }
                },
                _ => self.note("/rename-folder <old> → <new>", t().warn),
            },
            "rename" | "move" | "pin" | "delete" | "distill" => {
                let Some(id) = open else {
                    self.note("open a chat first", t().warn);
                    return true;
                };
                // These act on the list's cursor: put it on the open chat.
                self.filter.clear();
                self.marked.clear();
                self.sel = self.visible().iter().position(|&i| self.chats[i].id == id).unwrap_or(0);
                match (name, arg) {
                    ("rename", "") => self.run(Action::Rename),
                    ("rename", title) => {
                        let title = title.to_string();
                        self.change(|c| c.title = title.clone());
                    }
                    ("move", "") => self.run(Action::Move),
                    ("move", f) => {
                        let folder = (f != "-").then(|| f.to_string());
                        self.change(|c| c.folder = folder.clone());
                    }
                    ("pin", _) => self.run(Action::Pin),
                    ("delete", _) => self.run(Action::Delete),
                    _ => self.run(Action::Distill),
                }
            }
            "fork" => self.run(Action::Fork),
            "retry" => self.run(Action::Retry),
            "copy" => self.copy_last(),
            "branches" => self.open_palette_with("Branch: "),
            "attach" if arg.is_empty() => self.input = "/attach ".into(),
            "attach" => self.attach(arg),
            "image" => self.toggle_image(),
            "effort" => match EFFORTS.iter().find(|e| e.unwrap_or("default") == arg) {
                Some(e) => {
                    self.effort = *e;
                    self.note(format!("effort: {arg}"), t().dim);
                }
                None => self.cycle_effort(),
            },
            "docs" => self.run(Action::Docs),
            "thoughts" => self.run(Action::Thoughts),
            "provider" => match Settings::load().providers.iter().position(|p| p.name.eq_ignore_ascii_case(arg)) {
                Some(i) if !arg.is_empty() => self.run(Action::Provider(i)),
                _ => self.open_palette_with("Use provider: "),
            },
            "mode" => match self.agent.modes.iter().find(|m| !arg.is_empty() && (m.id == arg || m.name.eq_ignore_ascii_case(arg))) {
                Some(m) => {
                    let id = m.id.clone();
                    self.run(Action::Mode(id));
                }
                None => self.open_palette_with("Agent mode: "),
            },
            "theme" if arg.is_empty() => self.run(Action::Themes),
            "theme" => {
                theme::set(theme::load(arg));
                let mut set = Settings::load();
                set.tui_theme = Some(arg.to_string()).filter(|n| n != "kojiro");
                set.save().ok();
            }
            "settings" => self.run(Action::Settings),
            "export" if arg.is_empty() => self.run(Action::ExportChat),
            "export" => self.apply_edit(Edit::ExportChat, arg),
            "import" if arg.is_empty() => self.run(Action::Import),
            "import" => self.apply_edit(Edit::Import, arg),
            "sync" => self.run(Action::Sync),
            "harnesses" => self.tab = Tab::Harnesses,
            "kernel" => self.tab = Tab::Kernel,
            "files" => self.tab = Tab::Files,
            "folder" | "claude" => {
                let Some(mut c) = self.opened().cloned() else {
                    self.note("open a chat first", t().warn);
                    return true;
                };
                let folder = (!arg.is_empty()).then(|| expand(arg));
                if name == "folder" {
                    match folder {
                        None => self.note(format!("folder: {}", c.cwd.as_deref().unwrap_or("none (the provider's)")), t().dim),
                        Some(f) if arg == "-" => {
                            let _ = f;
                            c.cwd = None;
                            self.upsert(c.clone());
                            self.ask(Req::Save(c));
                            self.note("no folder: the provider's", t().ok);
                        }
                        Some(f) => match std::fs::canonicalize(&f) {
                            Ok(f) if f.is_dir() => {
                                c.cwd = Some(f.to_string_lossy().into_owned());
                                self.upsert(c.clone());
                                self.ask(Req::Save(c));
                                self.note(format!("folder: {}", f.display()), t().ok);
                            }
                            _ => self.note(format!("✗ not a folder: {arg}"), t().err),
                        },
                    }
                    return true;
                }
                match kojiro_commons::claude::resume_target(&mut c, folder) {
                    Ok((folder, transcript)) => {
                        self.upsert(c.clone());
                        self.ask(Req::Save(c));
                        self.suspend = Some(Suspend::Claude { folder, transcript });
                        self.quit = true;
                    }
                    Err(e) => self.note(format!("✗ {e:#}"), t().err),
                }
            }
            "help" => self.open_palette(),
            _ => self.quit = true,
        }
        true
    }

    /// Slash commands matching what is typed: the agent's, kojiro's own, (name, description).
    pub(super) fn slash_matches(&self) -> Vec<(String, String)> {
        let Some(typed) = self.input.strip_prefix('/').filter(|s| !s.contains(char::is_whitespace)) else { return vec![] };
        let mut all: Vec<(String, String)> = self.agent.commands.iter().map(|c| (c.name.clone(), c.description.clone())).collect();
        all.push(("compact".into(), "summarize the chat so far; later turns start from it".into()));
        all.extend(COMMANDS.iter().map(|(n, d)| (n.to_string(), d.to_string())));
        let typed = typed.to_lowercase();
        let mut hits: Vec<(String, String)> = all.iter().filter(|(n, _)| n.to_lowercase().starts_with(&typed)).cloned().collect();
        hits.extend(all.into_iter().filter(|(n, _)| !n.to_lowercase().starts_with(&typed) && n.to_lowercase().contains(&typed)));
        hits.dedup_by(|a, b| a.0 == b.0);
        hits
    }
}

/// `kojiro://doc/<doc>/<page>` links in a message, in order, each once.
pub(super) fn citations(text: &str) -> Vec<(Uuid, usize)> {
    let mut out = vec![];
    for part in text.split("kojiro://doc/").skip(1) {
        let mut it = part.splitn(3, '/');
        let (Some(doc), Some(page)) = (it.next(), it.next()) else { continue };
        let page: String = page.chars().take_while(char::is_ascii_digit).collect();
        if let (Ok(doc), Ok(page)) = (doc.parse(), page.parse())
            && !out.contains(&(doc, page))
        {
            out.push((doc, page));
        }
    }
    out
}

/// Copies to the system clipboard through the terminal (OSC 52: works over ssh too).
fn copy(text: &str) {
    use std::io::Write;
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        write!(tty, "\x1b]52;c;{b64}\x07").and_then(|()| tty.flush()).ok();
    }
}

/// `~/x` → `$HOME/x`.
pub(super) fn expand(raw: &str) -> std::path::PathBuf {
    match raw.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => std::path::PathBuf::from(raw),
    }
}

/// The longest completion of a typed path that every match shares (a folder gets its `/`).
fn complete_path(raw: &str) -> Option<String> {
    let (dir, stem) = match raw.rfind('/') {
        Some(i) => (&raw[..=i], &raw[i + 1..]),
        None => ("", raw),
    };
    let base = if dir.is_empty() { std::path::PathBuf::from(".") } else { expand(dir) };
    let names: Vec<(String, bool)> = std::fs::read_dir(base)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            (n.starts_with(stem) && (stem.starts_with('.') || !n.starts_with('.'))).then(|| (n, e.path().is_dir()))
        })
        .collect();
    let first = names.first()?;
    let mut common = first.0.clone();
    for (n, _) in &names[1..] {
        while !n.starts_with(&common) {
            common.pop();
        }
    }
    let slash = if names.len() == 1 && first.1 { "/" } else { "" };
    Some(format!("{dir}{common}{slash}"))
}

/// An `@` completion: kind (`chat`, `doc`), id, label, where it lives.
pub(super) type Mention = (&'static str, Uuid, String, String);

impl App {
    /// The command names the prompt renders as tokens: the agent's, then kojiro's.
    fn command_names(&self) -> Vec<String> {
        self.agent.commands.iter().map(|c| c.name.clone()).chain(["compact".to_string()]).chain(COMMANDS.iter().map(|(n, _)| n.to_string())).collect()
    }

    /// Chats and indexed documents matching the `@word` being typed: (kind, id, label, detail).
    pub(super) fn mention_matches(&self) -> Vec<Mention> {
        let word = self.input.rsplit(char::is_whitespace).next().unwrap_or_default();
        let Some(q) = word.strip_prefix('@').filter(|q| !q.starts_with('[')) else { return vec![] };
        let q = q.to_lowercase();
        let chats = self.chats.iter().filter(|c| Some(c.id) != self.open).map(|c| ("chat", c.id, c.title.clone(), "chat".to_string()));
        let docs = self.explorer.roots.iter().flat_map(|(r, fs)| fs.iter().map(move |f| ("doc", f.id, f.rel.rsplit('/').next().unwrap_or(&f.rel).to_string(), format!("{}/{}", r.name, f.rel))));
        let mut v: Vec<(usize, Mention)> = chats
            .chain(docs)
            .filter_map(|it| {
                let l = it.2.to_lowercase();
                let score = if q.is_empty() || l.starts_with(&q) { 0 } else if l.contains(&q) { 1 } else if it.3.to_lowercase().contains(&q) { 2 } else { return None };
                Some((score, it))
            })
            .collect();
        v.sort_by_key(|(s, _)| *s);
        v.into_iter().take(30).map(|(_, it)| it).collect()
    }

    /// Replaces the `@word` with the picked reference.
    pub(super) fn complete_mention(&mut self) {
        let Some((kind, id, label, _)) = self.mention_matches().into_iter().nth(self.ssel) else { return };
        let word = self.input.rsplit(char::is_whitespace).next().unwrap_or_default().len();
        self.input.truncate(self.input.len() - word);
        self.input += &kojiro_commons::prompt::reference(kind, id, &label);
        self.input.push(' ');
        self.ssel = 0;
    }

    /// Backspace: a reference at the end goes whole; anything else one character.
    pub(super) fn backspace(&mut self) {
        let names = self.command_names();
        let n = self.input.len();
        let last = kojiro_commons::prompt::spans(&self.input, n + 1, &|c| names.iter().any(|x| x == c)).into_iter().last();
        match last {
            Some(s) if s.range.end == n && (s.id.starts_with("chat:") || s.id.starts_with("doc:")) => self.input.truncate(s.range.start),
            _ => drop(self.input.pop()),
        }
        self.ssel = 0;
    }

    /// The composer's text, rendered: references as `@name`, a known command and finished inline
    /// markdown styled (the caret sits at the end, so what is being typed stays raw), wrapped.
    pub(super) fn prompt_rows(&self, caret: &str, width: usize) -> Vec<Row> {
        let names = self.command_names();
        let text = &self.input;
        let spans = kojiro_commons::prompt::spans(text, text.len(), &|c| names.iter().any(|x| x == c));
        // (char, colour, bold, italic) for every shown character.
        let mut cells: Vec<(char, Color, bool, bool)> = vec![];
        let mut at = 0;
        for s in &spans {
            cells.extend(text[at..s.range.start].chars().map(|c| (c, t().fg, false, false)));
            let (shown, color, bold, italic) = match s.id.split_once(':').map_or(s.id.as_str(), |(k, _)| k) {
                "chat" => (format!("@{}", s.label), t().accent, true, false),
                "doc" => (format!("@{}", s.label), t().accent, true, false),
                "cmd" => (s.label.clone(), t().accent, true, false),
                _ => match s.id.as_str() {
                    "md:code" => (s.label.clone(), t().code, false, false),
                    "md:bold" => (s.label.clone(), t().fg, true, false),
                    "md:italic" => (s.label.clone(), t().fg, false, true),
                    "md:strike" => (s.label.clone(), t().dim, false, false),
                    _ => (s.label.clone(), t().accent, false, false),
                },
            };
            cells.extend(shown.chars().map(|c| (c, color, bold, italic)));
            at = s.range.end;
        }
        cells.extend(text[at..].chars().map(|c| (c, t().fg, false, false)));
        cells.extend(caret.chars().map(|c| (c, t().fg, false, false)));
        // Lines, then rows of at most `width` characters (broken after a space when one is near).
        let w = width.max(1);
        let mut rows: Vec<Vec<(char, Color, bool, bool)>> = vec![];
        for line in cells.split(|c| c.0 == '\n') {
            let mut rest = line;
            loop {
                if rest.len() <= w {
                    rows.push(rest.to_vec());
                    break;
                }
                let cut = rest[..w].iter().rposition(|c| c.0 == ' ').filter(|&i| i > w / 2).map_or(w, |i| i + 1);
                rows.push(rest[..cut].to_vec());
                rest = &rest[cut..];
            }
        }
        rows.into_iter()
            .map(|r| {
                let mut out: Row = vec![];
                for (ch, color, bold, italic) in r {
                    match out.last_mut() {
                        Some(s) if s.color == color && s.bold == bold && s.italic == italic => s.text.push(ch),
                        _ => {
                            let mut s = Styled::new(ch.to_string(), color);
                            (s.bold, s.italic) = (bold, italic);
                            out.push(s);
                        }
                    }
                }
                out
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_citations_and_completes_paths() {
        let d = "6f2ab9f2-55d2-5150-ae91-765b02d4bad0";
        let text = format!("see [1] [a · p.3](kojiro://doc/{d}/3) and [2](kojiro://doc/{d}/12)\n[1](kojiro://doc/{d}/3)");
        assert_eq!(citations(&text), vec![(d.parse().unwrap(), 3), (d.parse().unwrap(), 12)]);
        let root = std::env::temp_dir().join(format!("kj-complete-{}", std::process::id()));
        std::fs::create_dir_all(root.join("notes-a")).unwrap();
        std::fs::write(root.join("notes-b.md"), "").unwrap();
        let r = root.to_string_lossy();
        assert_eq!(complete_path(&format!("{r}/no")).unwrap(), format!("{r}/notes-"));
        assert_eq!(complete_path(&format!("{r}/notes-a")).unwrap(), format!("{r}/notes-a/"));
        std::fs::remove_dir_all(root).ok();
    }
}
