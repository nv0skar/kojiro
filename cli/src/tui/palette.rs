//! Everything the TUI can do, as [`Action`]s: keys, the command palette (`:` / Ctrl-P) and mouse
//! clicks all run them through [`App::run`], so the three can't drift apart.

use nucleo_matcher::{
    Config, Matcher,
    pattern::{CaseMatching, Normalization, Pattern},
};

use super::*;

#[derive(Clone, PartialEq)]
pub(super) enum Action {
    Tab(Tab),
    Open(Uuid),
    /// Mouse targets: a chat list row, a search hit, a found session (indices into their lists),
    /// a pane, a palette row, and outside the palette.
    Row(usize),
    /// A section's header in the chat list (its fold key): fold or unfold it.
    Section(String),
    Hit(usize),
    Found(usize),
    Focus(Focus),
    Entry(usize),
    Dismiss,
    /// The confirmation dialog's answer.
    Answer(bool),
    New,
    Write,
    Filter,
    Rename,
    Move,
    Pin,
    Delete,
    Distill,
    Stop,
    Docs,
    Full,
    Thoughts,
    Themes,
    Compact,
    CompactDb,
    Sync,
    Rescan,
    ImportAll,
    AddRoot,
    RemoveRoot(String),
    Reread,
    Reconnect,
    Shutdown,
    Quit,
    // The message under the thread cursor.
    Reply,
    EditMsg,
    Retry,
    Sibling(isize),
    Fork,
    Copy,
    CopyLast,
    Sources(bool),
    // The composer.
    Image,
    Effort,
    Attach,
    // Providers and the agent.
    Provider(usize),
    Mode(String),
    Config(String, serde_json::Value),
    Preset(Option<String>),
    AgentDir,
    Settings,
    // Data and folders.
    Branch(Uuid),
    /// A row of the Files view.
    FileRow(usize),
    Claude,
    Folder,
    DistillMode(Option<bool>),
    Import,
    ExportChat,
    ExportMarkdown,
    ExportJson,
    NewFolder,
    RenameFolder(usize),
    DeleteFolder(usize),
}

pub(super) struct Palette {
    query: String,
    pub(super) sel: usize,
    /// Picking a theme: every name, and the theme to go back to on Esc.
    themes: Option<(Vec<String>, Theme)>,
    /// Knowledge folders, for "Remove folder: …".
    roots: Vec<String>,
}

/// A palette row: label, key hint, what it does.
type Entry = (String, &'static str, Action);

/// A screen rectangle (x0, y0, x1, y1; ends exclusive) and what a click on it does.
pub(super) type Region = (u16, u16, u16, u16, Action);

struct Label(usize, String);
impl AsRef<str> for Label {
    fn as_ref(&self) -> &str {
        &self.1
    }
}

#[cfg(test)]
impl Palette {
    pub(super) fn test(query: &str) -> Self {
        Self { query: query.into(), sel: 0, themes: None, roots: vec!["University".into()] }
    }
}

impl App {
    pub(super) fn open_palette(&mut self) {
        let roots = match self.ask(Req::Roots) {
            Some(Resp::Roots(r)) => r.into_iter().map(|r| r.name).collect(),
            _ => vec![],
        };
        self.palette = Some(Palette { query: String::new(), sel: 0, themes: None, roots });
    }

    /// The palette with a query typed in (`/provider` → "Use provider: ").
    pub(super) fn open_palette_with(&mut self, query: &str) {
        self.open_palette();
        if let Some(p) = self.palette.take() {
            self.settle(Palette { query: query.into(), ..p });
        }
    }

    fn entries(&self, p: &Palette) -> Vec<Entry> {
        if let Some((names, _)) = &p.themes {
            let current = Settings::load().tui_theme.unwrap_or_else(|| "kojiro".into());
            return names.iter().map(|n| (n.clone(), if *n == current { "●" } else { "" }, Action::Dismiss)).collect();
        }
        let e = |label: &str, key: &'static str, a: Action| (label.to_string(), key, a);
        let mut out = vec![
            e("New chat", "n", Action::New),
            e("Write a message", "i", Action::Write),
            e("Search", "2", Action::Tab(Tab::Search)),
            e(if self.full { "Show the chat list" } else { "Hide the chat list" }, "/chats", Action::Full),
            e(if self.thoughts { "Compact reasoning and tool calls" } else { "Reasoning and tool calls in full" }, "⌘O", Action::Thoughts),
            e("Filter chats", "/", Action::Filter),
            e("Rename chat", "r", Action::Rename),
            e("Move to folder", "m", Action::Move),
            e("Pin / unpin", "p", Action::Pin),
            e("Delete chat", "d", Action::Delete),
            e("Stop the reply", "x", Action::Stop),
            e("Distill into Octobrain", "K", Action::Distill),
            e("Compact this chat (/compact)", "", Action::Compact),
            e(if self.cite { "Documents in answers: off" } else { "Documents in answers: on" }, "^D", Action::Docs),
            e("Theme…", "", Action::Themes),
            e("Chats", "1", Action::Tab(Tab::Chats)),
            e("Harnesses", "3", Action::Tab(Tab::Harnesses)),
            e("Kernel", "4", Action::Tab(Tab::Kernel)),
            e("Files: what the knowledge folders hold, and what gets read", "/files", Action::Tab(Tab::Files)),
            e("Rescan harnesses", "s", Action::Rescan),
            e("Import all found sessions", "a", Action::ImportAll),
            e("Sync now", "y", Action::Sync),
            e("Compact the database", "", Action::CompactDb),
            e("Add a knowledge folder", "", Action::AddRoot),
            e("Reread documents", "", Action::Reread),
        ];
        out.extend(p.roots.iter().map(|r| (format!("Remove folder: {r}"), "", Action::RemoveRoot(r.clone()))));
        if self.opened().is_some() {
            out.extend([
                e("Message: reply to it", "R", Action::Reply),
                e("Message: edit as a new branch", "e", Action::EditMsg),
                e("Message: retry as a new branch", "g", Action::Retry),
                e("Message: previous branch", "<", Action::Sibling(-1)),
                e("Message: next branch", ">", Action::Sibling(1)),
                e("Message: fork into a new chat", "F", Action::Fork),
                e("Message: copy", "y", Action::Copy),
                e("Message: show the cited pages", "o", Action::Sources(false)),
                e("Message: open the cited files", "O", Action::Sources(true)),
                e("Copy the last reply", "", Action::CopyLast),
                e("Export this chat…", "", Action::ExportChat),
                e("Continue in Claude Code", "/claude", Action::Claude),
                e("Distillation of this chat: always", "/distill on", Action::DistillMode(Some(true))),
                e("Distillation of this chat: never", "/distill off", Action::DistillMode(Some(false))),
                e("Distillation of this chat: follow the distiller", "/distill auto", Action::DistillMode(None)),
                e("Working folder of this chat…", "/folder", Action::Folder),
            ]);
            if let Some(c) = self.opened() {
                let leaves = c.leaves();
                if leaves.len() > 1 {
                    for leaf in leaves {
                        let Some(m) = c.get(leaf) else { continue };
                        let line: String = m.text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().chars().take(60).collect();
                        let cur = if Some(leaf) == c.head { " ●" } else { "" };
                        out.push((format!("Branch: {line}{cur}"), "", Action::Branch(leaf)));
                    }
                }
            }
        }
        out.extend([
            e(if self.image { "Image generation: off" } else { "Image generation: on" }, "^G", Action::Image),
            (format!("Effort: {} → next", self.effort.unwrap_or("default")), "^E", Action::Effort),
            e("Attach a file…", "/attach", Action::Attach),
        ]);
        let set = Settings::load();
        out.extend(set.providers.iter().enumerate().map(|(i, p)| (format!("Use provider: {}{}", p.name, if i == set.active { " ●" } else { "" }), "", Action::Provider(i))));
        out.extend(self.agent.modes.iter().map(|m| (format!("Agent mode: {}{}", m.name, if Some(&m.id) == self.agent.mode.as_ref() { " ●" } else { "" }), "", Action::Mode(m.id.clone()))));
        for o in &self.agent.config {
            match &o.value {
                kojiro_commons::acp::ConfigValue::Bool(b) => out.push((format!("Agent option: {} → {}", o.name, if *b { "off" } else { "on" }), "", Action::Config(o.id.clone(), serde_json::Value::Bool(!b)))),
                kojiro_commons::acp::ConfigValue::Select { current, options } => out.extend(options.iter().filter(|c| c.id != *current).map(|c| (format!("Agent option: {} → {}", o.name, c.name), "", Action::Config(o.id.clone(), serde_json::Value::String(c.id.clone()))))),
            }
        }
        if set.provider().is_some_and(|p| matches!(p.backend, kojiro_commons::store::Backend::Acp { .. })) {
            out.push(e("Agent folder…", "", Action::AgentDir));
        }
        let presets = kojiro_commons::skills::presets(set.prompts_dir.as_deref());
        if !presets.is_empty() {
            out.push(e("Prompt preset: none", "", Action::Preset(None)));
            out.extend(presets.into_iter().map(|(n, _)| (format!("Prompt preset: {n}{}", if set.prompt_preset.as_ref() == Some(&n) { " ●" } else { "" }), "", Action::Preset(Some(n)))));
        }
        out.extend([e("Edit settings…", "", Action::Settings), e("Import chats…", "", Action::Import), e("Export all chats as Markdown…", "", Action::ExportMarkdown), e("Export all chats as JSON…", "", Action::ExportJson), e("New folder…", "", Action::NewFolder)]);
        out.extend(set.folders.iter().enumerate().flat_map(|(i, f)| [(format!("Rename folder: {f}"), "", Action::RenameFolder(i)), (format!("Delete folder: {f}"), "", Action::DeleteFolder(i))]));
        out.extend([e("Reconnect to the kernel", "r", Action::Reconnect), e("Stop the kernel", "S", Action::Shutdown), e("Quit", "q", Action::Quit)]);
        out.extend(self.chats.iter().map(|c| (format!("Open: {}", c.title), "", Action::Open(c.id))));
        out
    }

    /// The entries matching the query, best first.
    fn matches(&self, p: &Palette) -> Vec<Entry> {
        let all = self.entries(p);
        if p.query.is_empty() {
            return all;
        }
        let pattern = Pattern::parse(&p.query, CaseMatching::Ignore, Normalization::Smart);
        let labels = all.iter().enumerate().map(|(i, e)| Label(i, e.0.clone()));
        let order: Vec<usize> = pattern.match_list(labels, &mut Matcher::new(Config::DEFAULT)).into_iter().map(|(l, _)| l.0).collect();
        let mut all: Vec<Option<Entry>> = all.into_iter().map(Some).collect();
        order.into_iter().filter_map(|i| all[i].take()).collect()
    }

    /// Keys while the palette is open.
    pub(super) fn on_palette_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        let Some(mut p) = self.palette.take() else { return };
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        match code {
            KeyCode::Esc => {
                if let Some((_, before)) = p.themes {
                    theme::set(before);
                }
                return;
            }
            KeyCode::Enter => {
                let picked = self.matches(&p).into_iter().nth(p.sel);
                match (&p.themes, picked) {
                    (Some(_), Some((name, ..))) => {
                        let mut s = Settings::load();
                        s.tui_theme = Some(name.clone()).filter(|n| n != "kojiro");
                        match s.save() {
                            Ok(()) => self.note(format!("theme {name}"), t().ok),
                            Err(e) => self.note(format!("✗ {e:#}"), t().err),
                        }
                    }
                    (None, Some((.., a))) => self.run(a),
                    _ => {}
                }
                return;
            }
            KeyCode::Up => p.sel = p.sel.saturating_sub(1),
            KeyCode::Char('p') if ctrl => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down => p.sel += 1,
            KeyCode::Char('n') if ctrl => p.sel += 1,
            KeyCode::PageUp => p.sel = p.sel.saturating_sub(10),
            KeyCode::PageDown => p.sel += 10,
            KeyCode::Backspace => {
                p.query.pop();
                p.sel = 0;
            }
            KeyCode::Char('u') if ctrl => (p.query, p.sel) = (String::new(), 0),
            KeyCode::Char(c) if !ctrl => {
                p.query.push(c);
                p.sel = 0;
            }
            _ => {}
        }
        self.settle(p);
    }

    /// Clamps the cursor, previews the theme under it, and keeps the palette open.
    fn settle(&mut self, mut p: Palette) {
        let m = self.matches(&p);
        p.sel = p.sel.min(m.len().saturating_sub(1));
        if p.themes.is_some()
            && let Some((name, ..)) = m.get(p.sel)
        {
            theme::set(theme::load(name));
        }
        self.palette = Some(p);
    }

    pub(super) fn palette_wheel(&mut self, up: bool) {
        if let Some(mut p) = self.palette.take() {
            p.sel = if up { p.sel.saturating_sub(1) } else { p.sel + 1 };
            self.settle(p);
        }
    }

    pub(super) fn on_click(&mut self, x: u16, y: u16) {
        let hit = self.regions.iter().rev().find(|(x0, y0, x1, y1, _)| (*x0..*x1).contains(&x) && (*y0..*y1).contains(&y)).map(|r| r.4.clone());
        match hit {
            Some(a) => self.run(a),
            None if self.palette.is_some() => self.run(Action::Dismiss),
            None => {}
        }
    }

    pub(super) fn run(&mut self, a: Action) {
        match a {
            Action::Tab(t) => self.tab = t,
            Action::Open(id) => {
                self.filter.clear();
                // A chat in a folded section: unfold it, so the list shows what's open.
                if let Some(ci) = self.chats.iter().position(|c| c.id == id) {
                    let key = self.section(ci).2;
                    if self.folded.contains(&key) {
                        self.fold(key);
                    }
                }
                self.sel = self.visible().iter().position(|&i| self.chats[i].id == id).unwrap_or(0);
                self.open_selected();
            }
            Action::Row(i) => {
                self.sel = i;
                self.open_selected();
            }
            Action::Section(key) => self.fold(key),
            Action::Hit(i) if i == self.hsel => self.open_hit(),
            Action::Hit(i) => self.pick(i),
            Action::Found(i) => self.fsel = i,
            Action::Focus(f) => self.focus = f,
            Action::Entry(i) => {
                if let Some(p) = self.palette.as_mut() {
                    p.sel = i;
                }
                self.on_palette_key(KeyCode::Enter, KeyModifiers::empty());
            }
            Action::Dismiss => self.on_palette_key(KeyCode::Esc, KeyModifiers::empty()),
            Action::Answer(yes) => {
                if let Some((_, again)) = self.asking.take()
                    && yes
                {
                    self.sure = true;
                    self.run(again);
                    self.sure = false;
                }
            }
            Action::New => {
                (self.open, self.thread, self.output) = (None, None, None);
                (self.tab, self.focus) = (Tab::Chats, Focus::Compose);
            }
            Action::Write => (self.tab, self.focus) = (Tab::Chats, Focus::Compose),
            Action::Filter => {
                self.edit = Some((Edit::Filter, self.filter.clone()));
                (self.tab, self.focus) = (Tab::Chats, Focus::List);
            }
            Action::Rename => self.edit = self.selected().map(|c| (Edit::Rename, c.title.clone())),
            Action::Move => self.edit = self.selected().map(|c| (Edit::Move, c.folder.clone().unwrap_or_default())),
            Action::Pin => {
                // Pin them all, or unpin them all if they already are.
                let ids = self.targets();
                let on = !ids.iter().all(|id| self.chats.iter().any(|c| c.id == *id && c.pinned));
                self.change(|c| c.pinned = on);
            }
            Action::Delete => {
                let ids = self.targets();
                let what = match (ids.len(), self.selected()) {
                    (1, Some(c)) if self.marked.is_empty() => format!("Delete “{}”?", c.title),
                    (n, _) => format!("Delete {n} chats?"),
                };
                if !ids.is_empty() && self.confirmed(what, Action::Delete) {
                    for id in ids {
                        self.chats.retain(|x| x.id != id);
                        self.ask(Req::Delete(id));
                    }
                    self.marked.clear();
                    self.sel = self.sel.min(self.visible().len().saturating_sub(1));
                }
            }
            Action::Distill => {
                if let Some(id) = self.selected().map(|c| c.id)
                    && self.ask(Req::Distill(id)).is_some()
                {
                    self.note("distilling…", t().accent);
                }
            }
            Action::Stop => {
                if let Some(id) = self.open.filter(|id| self.live.contains_key(id)) {
                    self.ask(Req::Cancel(id));
                }
            }
            Action::Docs => {
                self.cite = !self.cite;
                self.note(if self.cite { "documents go with your questions" } else { "documents off" }, t().dim);
            }
            Action::Thoughts => self.thoughts = !self.thoughts,
            Action::Full => {
                self.full = !self.full;
                self.tab = Tab::Chats;
            }
            Action::Themes => {
                let names = theme::names();
                let current = Settings::load().tui_theme.unwrap_or_else(|| "kojiro".into());
                let sel = names.iter().position(|n| *n == current).unwrap_or(0);
                let roots = self.palette.take().map(|p| p.roots).unwrap_or_default();
                self.palette = Some(Palette { query: String::new(), sel, themes: Some((names, t())), roots });
            }
            Action::Compact => {
                if self.open.is_none() {
                    return self.note("open a chat to compact it", t().warn);
                }
                self.input = "/compact".into();
                self.tab = Tab::Chats;
                self.send();
            }
            Action::CompactDb => match self.ask(Req::Compact) {
                Some(Resp::Text(report)) => self.note(report.lines().next().unwrap_or("compacted").to_string(), t().ok),
                Some(Resp::Err(e)) => self.note(format!("✗ {e}"), t().err),
                _ => {}
            },
            Action::Sync => {
                if self.ask(Req::Sync).is_some() {
                    self.note("syncing…", t().accent);
                }
            }
            Action::Rescan => {
                if self.ask(Req::Scan).is_some() {
                    self.note("rescanned", t().ok);
                }
            }
            Action::ImportAll => {
                if !self.found.is_empty() && self.confirmed(format!("Import all {} sessions?", self.found.len()), Action::ImportAll) {
                    let ids = self.found.iter().map(|c| c.id).collect();
                    self.ask(Req::Import(ids));
                    self.note("imported all", t().ok);
                }
            }
            Action::AddRoot => self.edit = Some((Edit::Root, String::new())),
            Action::RemoveRoot(name) => {
                if self.confirmed(format!("Stop indexing {name}? Its transcriptions and vectors are dropped; the files stay."), Action::RemoveRoot(name.clone())) && self.ask(Req::RemoveRoot(name.clone())).is_some() {
                    self.note(format!("removed {name}"), t().ok);
                }
            }
            Action::Reread => {
                if self.ask(Req::Reread(None)).is_some() {
                    self.note("rereading documents…", t().accent);
                }
            }
            Action::Reconnect => {
                if self.link.is_none() {
                    self.link = self.rt.block_on(Link::connect()).inspect_err(|e| self.note(format!("✗ {e:#}"), t().err)).ok();
                    self.events = self.link.as_ref().and_then(|l| l.events().ok());
                }
                self.reload();
            }
            Action::Shutdown => {
                if self.confirmed("Stop the kernel?".into(), Action::Shutdown) {
                    self.ask(Req::Shutdown);
                    (self.link, self.events) = (None, None);
                    self.note("kernel stopped; r starts it again", t().warn);
                }
            }
            Action::Quit => self.quit = true,
            Action::Reply => self.reply_to_msg(),
            Action::EditMsg => self.edit_msg(),
            Action::Retry => {
                // From the palette with no message picked: the last reply.
                if self.picked_msg().is_none() {
                    self.msel = self.opened().and_then(|c| c.thread().into_iter().rev().find(|m| m.role == Role::Assistant).map(|m| m.id));
                }
                self.retry_msg()
            }
            Action::Sibling(d) => self.sibling(d),
            Action::Fork => {
                if self.picked_msg().is_none() {
                    self.msel = self.opened().and_then(|c| c.head);
                }
                self.fork_msg()
            }
            Action::Copy => self.copy_msg(),
            Action::CopyLast => self.copy_last(),
            Action::Sources(files) => self.open_citations(files),
            Action::Image => self.toggle_image(),
            Action::Effort => self.cycle_effort(),
            Action::Attach => {
                (self.tab, self.focus) = (Tab::Chats, Focus::Compose);
                self.input = "/attach ".into();
            }
            Action::Provider(i) => {
                let mut set = Settings::load();
                if i < set.providers.len() {
                    set.active = i;
                    let name = set.providers[i].name.clone();
                    match set.save() {
                        Ok(()) => self.note(format!("provider {name}"), t().ok),
                        Err(e) => self.note(format!("✗ {e:#}"), t().err),
                    }
                    if let Some(Resp::Agent(a)) = self.ask(Req::Agent) {
                        self.agent = a;
                    }
                }
            }
            Action::Mode(id) => {
                self.ask(Req::SetMode(id));
            }
            Action::Config(id, v) => {
                self.ask(Req::SetConfig(id, v));
            }
            Action::Preset(name) => {
                let mut set = Settings::load();
                set.prompt_preset = name.clone();
                if set.save().is_ok() {
                    self.note(format!("prompt preset: {}", name.as_deref().unwrap_or("none")), t().ok);
                }
            }
            Action::AgentDir => {
                let cwd = Settings::load().provider().and_then(|p| match &p.backend {
                    kojiro_commons::store::Backend::Acp { cwd, .. } => cwd.clone(),
                    _ => None,
                });
                self.edit = Some((Edit::AgentDir, cwd.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()));
            }
            Action::Settings => {
                self.suspend = Some(Suspend::EditSettings);
                self.quit = true;
            }
            Action::Branch(leaf) => {
                if let Some(mut c) = self.opened().cloned() {
                    c.head = Some(leaf);
                    self.upsert(c.clone());
                    self.ask(Req::Save(c));
                    self.focus = Focus::Compose; // the next message continues this branch
                }
            }
            Action::FileRow(i) => self.pick_file(i),
            Action::DistillMode(m) => {
                self.slash("distill", match m { Some(true) => "on", Some(false) => "off", None => "auto" });
            }
            Action::Claude => {
                self.slash("claude", "");
            }
            Action::Folder => {
                (self.tab, self.focus) = (Tab::Chats, Focus::Compose);
                self.input = "/folder ".into();
            }
            Action::Import => self.edit = Some((Edit::Import, String::new())),
            Action::ExportChat => self.edit = Some((Edit::ExportChat, dirs::download_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default())),
            Action::ExportMarkdown => self.edit = Some((Edit::ExportMarkdown, String::new())),
            Action::ExportJson => self.edit = Some((Edit::ExportJson, "kojiro.json".into())),
            Action::NewFolder => self.edit = Some((Edit::NewFolder, String::new())),
            Action::RenameFolder(i) => self.edit = Settings::load().folders.get(i).map(|f| (Edit::RenameFolder(i), f.clone())),
            Action::DeleteFolder(i) => {
                let Some(name) = Settings::load().folders.get(i).cloned() else { return };
                if self.confirmed(format!("Delete the folder {name}? Its chats stay, outside any folder."), Action::DeleteFolder(i)) {
                    self.folder_change(&name, None);
                }
            }
        }
    }

    /// The footer editor's value for the newer kinds of [`Edit`].
    pub(super) fn apply_edit(&mut self, kind: Edit, text: &str) {
        match kind {
            Edit::AgentDir => {
                let mut set = Settings::load();
                let i = set.active;
                if let Some(kojiro_commons::store::Backend::Acp { cwd, .. }) = set.providers.get_mut(i).map(|p| &mut p.backend) {
                    *cwd = (!text.is_empty()).then(|| thread::expand(text));
                    if set.save().is_ok() {
                        self.note("agent folder set; it applies to new sessions", t().ok);
                    }
                }
            }
            Edit::Import => {
                let paths = vec![thread::expand(text)];
                let r = kojiro_commons::io::import(&paths).map(|chats| {
                    let known: std::collections::HashSet<Uuid> = self.chats.iter().map(|m| m.id).collect();
                    let existing: Vec<Chat> = chats.iter().filter(|c| known.contains(&c.id)).filter_map(|c| match self.ask(Req::Get(c.id)) {
                        Some(Resp::Chat(Some(c))) => Some(c),
                        _ => None,
                    }).collect();
                    let (changed, stats) = kojiro_commons::io::merge(&existing, chats);
                    for c in changed {
                        self.ask(Req::Save(c));
                    }
                    stats
                });
                match r {
                    Ok(stats) => self.note(format!("imported {stats}"), t().ok),
                    Err(e) => self.note(format!("✗ {e:#}"), t().err),
                }
            }
            Edit::ExportChat | Edit::ExportMarkdown | Edit::ExportJson => {
                let ids: Vec<Uuid> = if kind == Edit::ExportChat { self.open.into_iter().collect() } else { self.chats.iter().map(|m| m.id).collect() };
                let chats: Vec<Chat> = ids.into_iter().filter_map(|id| match self.ask(Req::Get(id)) {
                    Some(Resp::Chat(Some(c))) => Some(c),
                    _ => None,
                }).collect();
                let dest = thread::expand(text);
                let r = if kind == Edit::ExportJson { kojiro_commons::io::export_json(&chats, &dest).map(|()| chats.len()) } else { kojiro_commons::io::export_markdown(&chats, &dest) };
                match r {
                    Ok(n) => self.note(format!("exported {n} to {}", dest.display()), t().ok),
                    Err(e) => self.note(format!("✗ {e:#}"), t().err),
                }
            }
            Edit::NewFolder if !text.is_empty() => {
                let mut set = Settings::load();
                if !set.folders.iter().any(|f| f == text) {
                    set.folders.push(text.to_string());
                    set.save().ok();
                }
                self.note(format!("folder {text}"), t().ok);
            }
            Edit::RenameFolder(i) if !text.is_empty() => {
                if let Some(old) = Settings::load().folders.get(i).cloned() {
                    self.folder_change(&old, Some(text.to_string()));
                }
            }
            _ => {}
        }
    }

    /// Renames a folder (`Some`) or deletes it (`None`): the settings and every chat in it.
    fn folder_change(&mut self, old: &str, new: Option<String>) {
        let mut set = Settings::load();
        set.folders.retain(|f| f != old);
        if let Some(n) = &new
            && !set.folders.contains(n)
        {
            set.folders.push(n.clone());
        }
        set.save().ok();
        let ids: Vec<Uuid> = self.chats.iter().filter(|c| c.folder.as_deref() == Some(old)).map(|c| c.id).collect();
        for id in ids {
            if let Some(Resp::Chat(Some(mut c))) = self.ask(Req::Get(id)) {
                c.folder = new.clone();
                self.upsert(c.clone());
                self.ask(Req::Save(c));
            }
        }
        self.note(match &new {
            Some(n) => format!("renamed {old} to {n}"),
            None => format!("deleted the folder {old}"),
        }, t().ok);
    }

    /// The confirmation dialog: the question, then Delete / Cancel (clickable).
    pub(super) fn view_asking(&mut self, w: u16, h: u16) -> Option<AnyElement<'static>> {
        let (what, again) = self.asking.clone()?;
        let verb = match again {
            Action::Delete => "Delete",
            Action::ImportAll => "Import",
            Action::RemoveRoot(_) => "Remove",
            Action::Shutdown => "Stop",
            _ => "Yes",
        };
        let pw = w.saturating_sub(8).min(64);
        let inner = pw.saturating_sub(4) as usize;
        let lines: Vec<String> = textwrap::wrap(&what, inner).into_iter().take(4).map(|l| l.into_owned()).collect();
        let ph = lines.len() as u16 + 5;
        let (left, top) = ((w - pw) / 2, h.saturating_sub(ph) / 3);
        self.regions.push((0, 0, w, h, Action::Answer(false)));
        let yes = format!(" y {verb} ");
        let no = " n Cancel ";
        let y = top + ph - 2;
        let x = left + 2;
        self.regions.push((x, y, x + yes.chars().count() as u16, y + 1, Action::Answer(true)));
        let x2 = x + yes.chars().count() as u16 + 2;
        self.regions.push((x2, y, x2 + no.chars().count() as u16, y + 1, Action::Answer(false)));
        let mut rows: Vec<AnyElement<'static>> = lines.into_iter().map(|l| line(Styled::new(l, t().fg).bold(), None)).collect();
        rows.push(line(Styled::new("", t().fg), None));
        rows.push(spans(vec![Styled::new(yes, t().bg).bold().on(t().err), Styled::new("  ", t().fg), Styled::new(no, t().fg).on(t().keycap)], None));
        let body = panel("Confirm", Some("⏎ yes · esc no".into()), true, pw, ph, rows);
        Some(element! { View(position: Position::Absolute, left, top, width: pw, height: ph, background_color: t().bg) { #(body) } }.into_any())
    }

    pub(super) fn open_selected(&mut self) {
        self.open = self.selected().map(|c| c.id);
        self.load_thread();
        (self.tab, self.focus, self.scroll, self.output) = (Tab::Chats, Focus::Thread, 0, None);
    }

    /// The palette, centred over the screen; its rows are click targets.
    pub(super) fn view_palette(&mut self, w: u16, h: u16) -> Option<AnyElement<'static>> {
        let p = self.palette.take()?;
        let (pw, ph) = (w.saturating_sub(8).min(76), h.saturating_sub(4).min(20));
        let (left, top) = ((w - pw) / 2, 2);
        let m = self.matches(&p);
        let rows = ph.saturating_sub(3) as usize;
        let start = p.sel.saturating_sub(rows.saturating_sub(1));
        let inner = pw.saturating_sub(4) as usize;
        self.regions.push((0, 0, w, h, Action::Dismiss));
        let mut out = vec![spans(vec![Styled::new("❯ ", t().accent).bold(), Styled::new(format!("{}▏", p.query), t().fg)], None)];
        for (i, (label, key, _)) in m.iter().enumerate().skip(start).take(rows) {
            let on = i == p.sel;
            let label = fit(label, inner.saturating_sub(key.chars().count() + 3));
            let pad = inner.saturating_sub(label.chars().count() + key.chars().count() + 1);
            out.push(spans(vec![select_bar(on), Styled::new(label, if on { t().fg } else { t().muted }).bold(), Styled::new(" ".repeat(pad), t().fg), Styled::new(*key, t().dim)], on.then_some(t().selected)));
            let y = top + 2 + (i - start) as u16;
            self.regions.push((left, y, left + pw, y + 1, Action::Entry(i)));
        }
        let title = if p.themes.is_some() { "Theme" } else { "Commands" };
        let meta = if p.themes.is_some() { format!("{} · ⏎ keeps · esc restores", m.len()) } else { format!("{}", m.len()) };
        let body = panel(title, Some(meta), true, pw, ph, out);
        self.palette = Some(p);
        Some(element! { View(position: Position::Absolute, left, top, width: pw, height: ph, background_color: t().bg) { #(body) } }.into_any())
    }
}
