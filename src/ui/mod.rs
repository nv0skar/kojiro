//! Main window: sidebar (search, folders, recents) · thread (virtualized, streaming markdown) · composer.

mod math;
mod archive;
mod form;
mod found;
mod attach;
mod context;
mod preview;
mod settings;
mod sf;
mod sidebar;
mod slash;
mod tabs;
mod tree;

use crate::ui::sf::sf;
use tabs::Tab;

use std::sync::LazyLock;

use gpui_kit::{
    component::{
        ActiveTheme, Icon, Sizable, TitleBar, WindowExt, h_flex, v_flex,
        command::{Command, CommandItem, CommandState},
        resizable::{h_resizable, resizable_panel},
        shimmer::ShimmerText,
        attachment::{Attachment as AttachmentView, AttachmentContent, AttachmentDescription, AttachmentGroup, AttachmentMedia, AttachmentTitle},
        button::{Button, ButtonVariants},
        input::{InputEvent, InputState, Textarea, TextareaState},
        menu::{DropdownMenu, PopupMenuItem},
        message_scroller::{MessageScroller, MessageScrollerState},
        text::{TextView, TextViewState},
        theme::{Theme, ThemeMode},
    },
    *,
};
use gpui_kit::{base::{InteractiveElementExt, Selectable}, prelude::FluentBuilder};
use uuid::Uuid;

use crate::{
    db,
    llm::{self, Ev},
    store::{Attachment, Chat, Msg, Palette, Role, Settings, hex, now},
};

gpui_kit::assets::icon_assets!(ExtraIcons, [Reply, Pencil, GitBranch, Paperclip, Image, X, MessageSquare, CornerDownLeft]);

/// Component icons + the few extra Lucide glyphs we use.
struct AppAssets;
impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(svg) = sf::load(path) {
            return Ok(Some(svg));
        }
        match ExtraIcons.load(path)? {
            Some(b) => Ok(Some(b)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }
    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut v = gpui_kit::assets::Assets.list(path)?;
        v.extend(ExtraIcons.list(path)?);
        Ok(v)
    }
}

gpui_kit::actions!(kojiro, [NewChat, ToggleSidebar, ToggleTree, OpenSettings, CommandPalette, Attach, Retry, CopyLast, ForkChat, DeleteChat, ToggleImage, Quit, Search, CloseTab, NextTab, PrevTab, FilterSidebar, Screenshot, PasteAsFile, ImportChats, ExportAll, ExportChat, ExportJson, TogglePin, ToggleFullWidth, StopGeneration, ToggleContext]);

pub static RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| tokio::runtime::Runtime::new().expect("tokio"));

struct Row {
    msg: Msg,
    text: Entity<TextViewState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SideTab {
    Tree,
    Preview,
    Output,
    Found,
}

impl SideTab {
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Tree => ("Tree", "arrow.triangle.branch"),
            Self::Preview => ("Preview", "play.rectangle"),
            Self::Output => ("Output", "terminal"),
            Self::Found => ("Found", "tray.and.arrow.down"),
        }
    }
}

struct CmdOut {
    cmd: String,
    text: Entity<TextViewState>,
    running: bool,
}

struct Live {
    job: tokio::task::AbortHandle,
    chat: Uuid,
    text: Entity<TextViewState>,
    buf: String,
    files: Vec<Attachment>,
    /// Reasoning stream and tool calls, shown live above the answer.
    thought: String,
    tools: Vec<String>,
    started: std::time::Instant,
}

pub struct Kojiro {
    set: Settings,
    chats: Vec<Chat>,
    cur: Option<Uuid>,
    rows: Vec<Row>,
    live: Option<Live>,
    scroller: Entity<MessageScrollerState>,
    input: Entity<TextareaState>,
    search: Entity<InputState>,
    files: Vec<Attachment>,
    reply: Option<Uuid>,
    /// Branching in place: (chat, head before branching) so the branch can be abandoned.
    branch: Option<(Uuid, Option<Uuid>)>,
    image: bool,
    sidebar: bool,
    tree: bool,
    tabs: Vec<Tab>,
    tab: usize,
    /// Sender of the running generation, used to finish it early on Stop.
    stop_tx: Option<tokio::sync::mpsc::UnboundedSender<Ev>>,
    /// Conversations found by the background scan, awaiting the user's OK (chats, summary).
    found: Option<(Vec<Chat>, String)>,
    /// Found-conversations review pane open, and the one being previewed.
    reviewing: bool,
    found_preview: Option<(Uuid, Entity<TextViewState>)>,
    /// Transient status-bar message.
    flash: Option<String>,
    /// Reasoning effort for OpenAI-compatible reasoning models; None = provider default.
    effort: Option<&'static str>,
    /// Whether the live thinking block is expanded.
    show_thought: bool,
    /// Persistent ACP connection for the active provider (when it is an ACP agent) and its last state.
    acp: Option<crate::acp::Acp>,
    /// Slash-command popup state.
    slash_open: bool,
    slash_sel: usize,
    acp_state: crate::acp::AgentState,
    /// Form factor (desktop / tablet / phone) and, on phones, the screen on top of the stack.
    form: form::Form,
    screen: form::Screen,
    /// In-window settings for touch form factors.
    settings_view: Option<Entity<settings::SettingsView>>,
    /// Output of the last slash command (shown in the side pane, not saved into the chat).
    cmd_out: Option<CmdOut>,
    /// Panel visibility before a transient pane (preview / command / found) opened it; closing
    /// the pane restores it.
    side_restore: Option<bool>,
    /// View picked in the right panel's switcher (None: newest transient view, else the tree).
    side_tab: Option<SideTab>,
    /// Artifact preview (embedded webview) shown in the right-hand pane.
    preview: preview::Preview,
    /// Floating context-breakdown panel (own entity: dragging repaints only it).
    ctx: Option<Entity<context::CtxView>>,
    /// Cached ≈token total for the title-strip chip.
    ctx_total: usize,
    side: sidebar::SideState,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

/// What a command-palette entry does.
#[derive(Clone)]
enum Cmd {
    New,
    Settings,
    Sidebar,
    Tree,
    Search,
    Import,
    ExportAll,
    ExportChat,
    ExportJson,
    Pin,
    FullWidth,
    Context,
    Screenshot,
    PasteFile,
    Image,
    Attach,
    Retry,
    Fork,
    CopyLast,
    Delete,
    Folder(Option<String>),
    Provider(usize),
    Open(Uuid),
    FoundReview,
    FoundImport,
    FoundBanner,
}

fn age(t: u64) -> &'static str {
    match now().saturating_sub(t) / 86_400 {
        0 => "Today",
        1 => "Yesterday",
        2..7 => "Previous 7 days",
        7..30 => "Previous 30 days",
        _ => "Older",
    }
}

fn ago(t: u64) -> String {
    match now().saturating_sub(t) {
        0..60 => "now".into(),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// Linear blend of two 0xRRGGBB colours.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |c: u32, s: u32| ((c >> s) & 0xff) as f32;
    [16, 8, 0].iter().fold(0, |acc, &s| acc | (((ch(a, s) * (1. - t) + ch(b, s) * t).round() as u32) << s))
}

/// Derive the whole theme from the five palette colours; fonts from settings.
pub fn apply_theme(set: &Settings, cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let (p, f) = (&set.palette, set.fonts.clone());
    let d = Palette::default();
    let (base, accent, editor, panel, text) =
        (hex(&p.base, hex(&d.base, 0)), hex(&p.accent, hex(&d.accent, 0)), hex(&p.editor, hex(&d.editor, 0)), hex(&p.panel, hex(&d.panel, 0)), hex(&p.text, hex(&d.text, 0)));
    math::INK.store(text, std::sync::atomic::Ordering::Relaxed);
    Theme::update(cx, |t| {
        let c = &mut t.colors;
        c.background = rgb(editor).into();
        c.foreground = rgb(text).into();
        c.muted = rgb(panel).into();
        c.muted_foreground = rgb(mix(text, editor, 0.42)).into();
        c.border = rgb(mix(panel, text, 0.10)).into();
        c.primary = rgb(accent).into();
        c.primary_foreground = rgb(editor).into();
        c.sidebar = rgb(mix(editor, panel, 0.55)).into();
        c.sidebar_foreground = rgb(mix(text, editor, 0.15)).into();
        c.sidebar_accent = rgb(mix(panel, base, 0.45)).into();
        c.sidebar_accent_foreground = rgb(text).into();
        c.sidebar_border = rgb(mix(panel, editor, 0.3)).into();
        c.sidebar_primary = rgb(accent).into();
        c.selection = rgb(mix(editor, accent, 0.35)).into();
        c.title_bar = rgb(editor).into();
        c.title_bar_border = rgb(editor).into();
        t.font_family = f.ui.into();
        t.mono_font_family = f.mono.into();
        t.font_size = px(set.layout.ui_size);
        t.mono_font_size = px(set.fonts.mono_size);
    });
}


/// macOS title-bar behaviour for our own strips: drag moves the window, double-click zooms/minimises
/// (per system setting). Presses already handled by a button (default prevented) don't move it.
/// Cheap "liquid glass": translucent light-to-dark fill, bright top rim (inset 1px highlight),
/// faint border and a soft drop shadow. No backdrop blur (gpui would need an offscreen pass),
/// so it costs nothing per frame. `lit`: focused — rim and glow pick up the accent.
pub(crate) fn glass<E: Styled>(e: E, t: &gpui_kit::component::Theme, lit: bool) -> E {
    let white = hsla(0., 0., 1., 1.);
    let accent = t.colors.primary;
    e.bg(linear_gradient(180., linear_color_stop(white.opacity(0.13), 0.), linear_color_stop(white.opacity(0.04), 1.)))
        .border_1()
        .border_color(if lit { accent.opacity(0.45) } else { white.opacity(0.10) })
        .shadow(vec![
            BoxShadow { color: white.opacity(0.16), offset: point(px(0.), px(1.)), blur_radius: px(0.), spread_radius: px(0.), inset: true },
            BoxShadow { color: hsla(0., 0., 0., 0.22), offset: point(px(0.), px(2.)), blur_radius: px(8.), spread_radius: px(-2.), inset: false },
            BoxShadow { color: if lit { accent.opacity(0.08) } else { hsla(0., 0., 0., 0.) }, offset: point(px(0.), px(0.)), blur_radius: px(18.), spread_radius: px(0.), inset: false },
        ])
}

pub(crate) fn titlebar(el: Stateful<Div>) -> Stateful<Div> {
    // Arm on press, move on the first drag: macOS only honours `performWindowDragWithEvent`
    // while a drag event is current (same approach as gpui-component's TitleBar).
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static ARMED: AtomicBool = AtomicBool::new(false);
    el.on_mouse_down(MouseButton::Left, |_, window, _| ARMED.store(!window.default_prevented(), Relaxed))
        .on_mouse_up(MouseButton::Left, |_, _, _| ARMED.store(false, Relaxed))
        .on_mouse_move(|e: &MouseMoveEvent, window, _| {
            if e.pressed_button == Some(MouseButton::Left) && ARMED.swap(false, Relaxed) {
                window.start_window_move();
            }
        })
        .on_double_click(|_, window, _| window.titlebar_double_click())
}

/// `\( \)` / `\[ \]` (common in model output and the archive) → `$ $` / `$$ $$`, which the math plugins render.
pub(crate) fn tex(md: &str) -> String {
    md.replace("\\[", "$$").replace("\\]", "$$").replace("\\(", "$").replace("\\)", "$")
}

/// One-line preview of a message: markup characters dropped, whitespace collapsed.
pub(crate) fn plain(md: &str) -> String {
    md.split_whitespace().collect::<Vec<_>>().join(" ").replace(['*', '`', '$', '#', '\\', '{', '}'], "").chars().take(160).collect()
}

fn persist(c: &Chat) {
    let c = c.clone();
    RT.spawn(async move { db::save(c).await.inspect_err(|e| eprintln!("db: {e:#}")) });
}

impl Kojiro {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let enter = Settings::load().layout.send_on_enter;
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 12).placeholder("Reply…").submit_on_enter(enter));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats"));
        let subs = vec![
            cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    let slash = input.read(cx).value().starts_with('/');
                    if slash || this.slash_open {
                        this.slash_open = slash;
                        this.slash_sel = 0;
                        cx.notify();
                    }
                }
                // Enter (when enabled) or ⌘Enter sends.
                if let InputEvent::PressEnter { shift: false, secondary } = ev
                    && (*secondary || this.set.layout.send_on_enter)
                {
                    this.send(window, cx);
                }
            }),
            cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify()),
        ];
        input.update(cx, |s, cx| s.focus(window, cx));
        let (side, side_sub) = sidebar::SideState::new(window, cx);
        let mut subs = subs;
        subs.push(side_sub);
        let chats = RT.block_on(db::load()).unwrap_or_else(|e| { eprintln!("db: {e:#}"); vec![] });
        Self {
            set: Settings::load(),
            chats,
            cur: None,
            rows: vec![],
            live: None,
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            input,
            search,
            files: vec![],
            reply: None,
            branch: None,
            image: false,
            sidebar: true,
            tree: false,
            stop_tx: None,
            flash: None,
            found: None,
            reviewing: false,
            found_preview: None,
            effort: None,
            show_thought: true,
            ctx: None,
            preview: Default::default(),
            cmd_out: None,
            side_restore: None,
            side_tab: None,
            form: form::Form::detect(),
            screen: form::Screen::List,
            settings_view: None,
            acp: None,
            slash_open: false,
            slash_sel: 0,
            acp_state: Default::default(),
            ctx_total: 0,
            tabs: vec![Tab::Draft],
            tab: 0,
            side,
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// Keep exactly one live connection for the active ACP provider; mirror its state into the view.
    pub(super) fn ensure_acp(&mut self, cx: &mut Context<Self>) {
        let key = self.set.provider().and_then(crate::acp::Acp::key_for);
        if self.acp.as_ref().map(|a| (&a.command, a.alive())) == key.as_ref().map(|k| (k, true)) {
            return;
        }
        self.acp = self.set.provider().and_then(|p| crate::acp::Acp::for_provider(RT.handle(), p, &self.set.mcp_servers));
        self.acp_state = Default::default();
        let Some(mut rx) = self.acp.as_ref().map(|a| a.state.clone()) else { return cx.notify() };
        cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let s = rx.borrow().clone();
                if this.update(cx, |v, cx| { v.acp_state = s; cx.notify() }).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Dev hook: `KOJIRO_OPEN=<title substring>` opens that chat at launch and previews its first
    /// HTML/SVG/Mermaid block (used for screenshot checks without driving the mouse).
    fn dev_open(&mut self, cx: &mut Context<Self>) {
        let Ok(q) = std::env::var("KOJIRO_OPEN") else { return };
        let Some(c) = self.chats.iter().find(|c| c.title.contains(&q)).cloned() else { return };
        self.open(Some(c.id), cx);
        let block = c.thread().iter().rev().find_map(|m| {
            let mut parts = m.text.split("```").skip(1).step_by(2);
            parts.find_map(|b| {
                let (lang, code) = b.split_once('\n')?;
                preview::Kind::of(lang.trim()).map(|k| (k, code.to_string()))
            })
        });
        if let Some((k, code)) = block {
            self.open_preview(k, &code, cx);
        }
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.touch() {
            self.settings_view = Some(settings::embedded(cx.entity(), window, cx));
            self.screen = form::Screen::Settings;
            cx.notify();
        } else {
            settings::open(cx.entity(), cx);
        }
    }

    pub(super) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_view = None;
        self.screen = if self.cur.is_some() { form::Screen::Chat } else { form::Screen::List };
        cx.notify();
    }

    /// Phone back navigation: side/settings → chat → list.
    pub(super) fn back(&mut self, cx: &mut Context<Self>) {
        self.screen = match self.screen {
            form::Screen::Side | form::Screen::Settings => form::Screen::Chat,
            _ => form::Screen::List,
        };
        self.settings_view = None;
        cx.notify();
    }

    fn chat(&self) -> Option<&Chat> {
        let id = self.cur?;
        self.chats.iter().find(|c| c.id == id)
    }

    /// Mutate a chat, persist it, keep recents sorted.
    fn update<R>(&mut self, id: Uuid, f: impl FnOnce(&mut Chat) -> R) -> Option<R> {
        let c = self.chats.iter_mut().find(|c| c.id == id)?;
        let r = f(c);
        persist(c);
        self.chats.sort_by_key(|c| std::cmp::Reverse(c.updated));
        Some(r)
    }

    fn current(&mut self) -> Uuid {
        if let Some(id) = self.cur {
            return id;
        }
        let c = Chat::new();
        let id = c.id;
        self.chats.insert(0, c);
        self.cur = Some(id);
        // The draft tab becomes this chat's tab.
        match self.tabs.get_mut(self.tab) {
            Some(t @ Tab::Draft) => *t = Tab::Chat(id),
            _ => self.tabs.push(Tab::Chat(id)),
        }
        id
    }

    fn open(&mut self, id: Option<Uuid>, cx: &mut Context<Self>) {
        self.activate(id.map_or(Tab::Draft, Tab::Chat), cx);
        self.screen = form::Screen::Chat;
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(Tab::Search, cx);
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.refresh_context(cx);
        let thread = self.chat().map(Chat::thread).unwrap_or_default();
        self.rows = thread
            .into_iter()
            .map(|msg| Row { text: cx.new(|cx| TextViewState::markdown(&tex(&msg.text), cx)), msg })
            .collect();
        let n = self.rows.len() + self.live.as_ref().is_some_and(|l| Some(l.chat) == self.cur) as usize;
        self.scroller.update(cx, |s, cx| { s.reset(n, cx); s.scroll_to_end(cx); });
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if (text.is_empty() && self.files.is_empty()) || self.live.is_some() {
            return;
        }
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        // Agent slash commands are control messages: their output goes to the side pane.
        if text.starts_with('/') && self.files.is_empty() && self.acp.is_some() {
            return self.run_command(text, cx);
        }
        let (files, reply) = (std::mem::take(&mut self.files), self.reply.take());
        self.branch = None; // the new message makes the branch real
        let id = self.current();
        self.update(id, |c| {
            if c.msgs.is_empty() {
                c.title = text.lines().next().unwrap_or_default().chars().take(60).collect();
            }
            c.push(c.head, Role::User, text, files, reply);
        });
        self.rebuild(cx);
        self.generate(cx);
    }

    fn generate(&mut self, cx: &mut Context<Self>) {
        if self.live.is_some() {
            return;
        }
        self.set = Settings::load(); // `kojiro mcp` may have edited it
        let id = self.current();
        let Some(chat) = self.chat().cloned() else { return };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.ensure_acp(cx);
        let job = match &self.acp {
            Some(acp) => {
                if let Some(turn) = crate::acp::Turn::for_chat(&chat, tx.clone()) {
                    acp.prompt(turn);
                }
                RT.spawn(async {}).abort_handle() // nothing to abort locally; Stop sends session/cancel
            }
            None => RT.spawn(llm::run(self.set.clone(), chat, self.image, self.effort, tx.clone())).abort_handle(),
        };
        self.stop_tx = Some(tx);
        self.live = Some(Live { job, chat: id, text: cx.new(|cx| TextViewState::markdown("", cx)), buf: String::new(), files: vec![], thought: String::new(), tools: vec![], started: std::time::Instant::now() });
        self.scroller.update(cx, |s, cx| { s.append(1, cx); });
        cx.spawn(async move |this, cx| {
            // Re-render once a second so the "Thinking · Ns" timer advances during silent phases.
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let alive = this.update(cx, |v, cx| { cx.notify(); v.live.is_some() }).unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some(ev) = rx.recv().await {
                let done = matches!(ev, Ev::Done(_));
                if this.update(cx, |v, cx| v.on_event(ev, cx)).is_err() || done {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn on_event(&mut self, ev: Ev, cx: &mut Context<Self>) {
        let Some(live) = self.live.as_mut() else { return };
        match ev {
            Ev::Delta(t) => {
                // Backslash delimiters can straddle chunks: re-normalise the buffer only when one may be involved.
                let full = t.contains('\\') || live.buf.ends_with('\\');
                live.buf.push_str(&t);
                let buf = live.buf.clone();
                live.text.update(cx, |s, cx| if full { s.set_text(&tex(&buf), cx) } else { s.push_str(&t, cx) });
                let n = self.rows.len();
                self.scroller.update(cx, |s, cx| { s.remeasure_items(n..n + 1, cx); });
            }
            Ev::File(f) => live.files.push(f),
            Ev::Thought(t) => live.thought.push_str(&t),
            Ev::Tool(t) => live.tools.push(t),
            Ev::Done(r) => {
                let Live { chat, mut buf, files, .. } = self.live.take().expect("live");
                if let Err(e) = r {
                    buf += &format!("\n\n> **Error:** {e:#}");
                }
                let first = self.update(chat, |c| {
                    c.push(c.head, Role::Assistant, buf, files, None);
                    c.msgs.len() == 2
                });
                if first == Some(true) && self.set.auto_sort {
                    self.classify(chat, cx);
                }
                self.rebuild(cx);
            }
        }
        cx.notify();
    }

    fn run_command(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(acp) = self.acp.clone() else { return };
        let chat = self.chat().cloned().unwrap_or_else(Chat::new);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        acp.prompt(crate::acp::Turn::command(&chat, text.clone(), tx));
        let view = cx.new(|cx| TextViewState::markdown("", cx));
        self.cmd_out = Some(CmdOut { cmd: text, text: view.clone(), running: true });
        self.preview.html = None; // the command panel takes the side pane
        self.open_side(SideTab::Output);
        if self.form == form::Form::Phone {
            self.screen = form::Screen::Side;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            while let Some(ev) = rx.recv().await {
                let done = matches!(ev, Ev::Done(_));
                let ok = this.update(cx, |v, cx| {
                    match ev {
                        Ev::Delta(d) => view.update(cx, |s, cx| s.push_str(&d, cx)),
                        Ev::Tool(t) => view.update(cx, |s, cx| s.push_str(&format!("\n`⚙ {t}`\n"), cx)),
                        Ev::Done(Err(e)) => view.update(cx, |s, cx| s.push_str(&format!("\n\n**Error:** {e:#}"), cx)),
                        _ => {}
                    }
                    if done && let Some(c) = &mut v.cmd_out {
                        c.running = false;
                    }
                    cx.notify();
                });
                if ok.is_err() || done {
                    break;
                }
            }
        })
        .detach();
    }

    /// Views the right panel can show right now, in switcher order.
    fn side_views(&self) -> Vec<SideTab> {
        let mut v = vec![SideTab::Tree];
        if self.preview.html.is_some() { v.push(SideTab::Preview) }
        if self.cmd_out.is_some() { v.push(SideTab::Output) }
        if self.reviewing && self.found.is_some() { v.push(SideTab::Found) }
        v
    }

    /// A transient pane is taking the right panel: remember whether it was open.
    pub(super) fn open_side(&mut self, tab: SideTab) {
        self.side_tab = Some(tab); // show the view that just opened
        if self.side_restore.is_none() {
            self.side_restore = Some(self.tree);
        }
        self.tree = true;
    }

    /// The transient pane closed: put the panel back the way it was (if no other pane is up).
    pub(super) fn close_side(&mut self, cx: &mut Context<Self>) {
        if self.preview.html.is_none() && self.cmd_out.is_none() && !self.reviewing && let Some(was) = self.side_restore.take() {
            self.tree = was;
        }
        cx.notify();
    }

    fn command_pane(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.cmd_out.as_ref()?;
        let t = cx.theme().clone();
        Some(
            v_flex()
                .size_full()
                .child(
                    titlebar(h_flex().id("cmd-strip").h(px(38.)).px_3().gap_2().items_center().text_size(px(11.)).text_color(t.colors.muted_foreground))
                        .child(div().font_family(t.mono_font_family.clone()).text_color(t.colors.primary).child(c.cmd.clone()))
                        .child(div().flex_1())
                        .when(c.running, |d| d.child(ShimmerText::new("running…").id("cmd-run").highlight_color(t.colors.primary)))
                        .child(Button::new("cmd-close").ghost().with_size(px(22.)).icon(sf("xmark")).on_click(cx.listener(|v, _, _, cx| { v.cmd_out = None; v.close_side(cx) }))),
                )
                .child(div().id("cmd-body").flex_1().min_h_0().overflow_y_scroll().p_3().border_t_1().border_color(t.colors.border)
                    .text_size(px(13.)).child(TextView::new(&c.text).selectable(true)))
                .into_any_element(),
        )
    }

    /// Abort the running request and keep what has streamed so far.
    fn stop(&mut self) {
        if let (Some(l), Some(tx)) = (&self.live, self.stop_tx.take()) {
            l.job.abort();
            if let Some(acp) = &self.acp {
                acp.cancel(l.chat);
            }
            tx.send(Ev::Done(Ok(()))).ok();
        }
    }

    fn classify(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let (set, Some(chat)) = (self.set.clone(), self.chats.iter().find(|c| c.id == id).cloned()) else { return };
        let job = RT.spawn(async move { llm::classify(&set, &chat).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Some((title, folder))) = job.await {
                this.update(cx, |v, cx| { v.update(id, |c| { c.title = title; c.folder = folder; }); cx.notify(); }).ok();
            }
        })
        .detach();
    }

    /// Continue the conversation from `at` as a new branch of the same chat (siblings show up in
    /// the tree; the agent resumes that branch's session or is primed with its transcript).
    fn branch_here(&mut self, at: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.chat() else { return };
        let (id, old) = (c.id, c.head);
        if self.branch.is_none() {
            self.branch = Some((id, old));
        }
        self.update(id, |c| c.head = Some(at));
        self.rebuild(cx);
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    fn abandon_branch(&mut self, cx: &mut Context<Self>) {
        if let Some((id, old)) = self.branch.take() {
            self.update(id, |c| c.head = old);
            self.rebuild(cx);
        }
    }

    fn fork(&mut self, at: Uuid, cx: &mut Context<Self>) {
        let Some(f) = self.chat().map(|c| c.fork(at)) else { return };
        persist(&f);
        let id = f.id;
        self.chats.insert(0, f);
        self.open(Some(id), cx);
    }

    pub(super) fn delete(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.chats.retain(|c| c.id != id);
        RT.spawn(db::delete(id));
        if let Some(ix) = self.tabs.iter().position(|t| *t == Tab::Chat(id)) {
            self.close_tab(ix, cx);
        }
        cx.notify();
    }

    fn run(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.cur;
        let last = self.chat().and_then(|c| c.thread().last().cloned());
        match cmd {
            Cmd::New => self.open(None, cx),
            Cmd::Settings => self.open_settings(window, cx),
            Cmd::Sidebar => self.sidebar = !self.sidebar,
            Cmd::Tree if self.form == form::Form::Phone => self.screen = form::Screen::Side,
            Cmd::Tree => {
                self.tree = !self.tree;
                if !self.tree {
                    self.side_restore = None;
                    self.preview.html = None;
                    self.cmd_out = None;
                    self.reviewing = false;
                }
            }
            Cmd::Search => return self.open_search(window, cx),
            Cmd::Image => self.image = !self.image,
            Cmd::Attach => self.attach(cx),
            Cmd::Screenshot => self.screenshot(cx),
            Cmd::Import => self.import_chats(cx),
            Cmd::ExportAll => self.export_markdown(true, cx),
            Cmd::ExportChat => self.export_markdown(false, cx),
            Cmd::ExportJson => self.export_json(cx),
            Cmd::FullWidth => self.toggle_full_width(cx),
            Cmd::Context => self.toggle_context(cx),
            Cmd::Pin => {
                if let Some(id) = cur {
                    self.toggle_pin(id, cx)
                }
            }
            Cmd::PasteFile => self.paste_as_file(cx),
            Cmd::Retry => {
                if let (Some(id), Some(m)) = (cur, last.filter(|m| m.role == Role::Assistant)) {
                    self.update(id, |c| c.head = m.parent);
                    self.rebuild(cx);
                    self.generate(cx);
                }
            }
            Cmd::Fork => {
                if let Some(m) = last {
                    self.fork(m.id, cx)
                }
            }
            Cmd::CopyLast => {
                if let Some(m) = last {
                    cx.write_to_clipboard(ClipboardItem::new_string(m.text))
                }
            }
            Cmd::Delete => {
                if let Some(id) = cur {
                    self.delete(id, cx)
                }
            }
            Cmd::Folder(f) => {
                if let Some(id) = cur {
                    self.update(id, |c| c.folder = f);
                }
            }
            Cmd::Provider(i) => {
                let mut s = self.set.clone();
                s.active = i;
                self.settings_changed(s, cx);
            }
            Cmd::Open(id) => self.open(Some(id), cx),
            Cmd::FoundReview => self.review_found(cx),
            Cmd::FoundImport => self.import_found(cx),
            Cmd::FoundBanner => {
                let mut s = self.set.clone();
                s.hide_found = !s.hide_found;
                self.settings_changed(s, cx);
            }
        }
        // Keep keyboard focus inside the window so shortcuts keep dispatching after dialogs close.
        self.input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// ⇧⌘L: one fuzzy list over actions, chat operations, providers, folders and every chat.
    fn palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        type Entry = (SharedString, Icon, &'static str, Cmd);
        let i = |n: Icon| n;
        let x = |n: Icon| n;
        let mut entries: Vec<Entry> = vec![
            ("New chat".into(), i(sf("plus")), "⌘N", Cmd::New),
            ("Toggle left panel".into(), i(sf("sidebar.left")), "⌘L", Cmd::Sidebar),
            ("Toggle right panel".into(), x(sf("sidebar.right")), "⇧⌘T", Cmd::Tree),
            ("Search chats".into(), i(sf("magnifyingglass")), "⇧⌘F", Cmd::Search),
            ("Attach files".into(), x(sf("paperclip")), "⌘O", Cmd::Attach),
            ("Attach screenshot".into(), x(sf("photo")), "", Cmd::Screenshot),
            ("Paste clipboard as attachment".into(), i(sf("doc.on.doc")), "⇧⌘V", Cmd::PasteFile),
            (format!("Image generation: {}", if self.image { "on → off" } else { "off → on" }).into(), x(sf("photo")), "⇧⌘I", Cmd::Image),
            ("Settings".into(), i(sf("gearshape")), "⌘,", Cmd::Settings),
            ("Toggle full-width chat".into(), i(sf("sidebar.left")), "⌥⌘C", Cmd::FullWidth),
            ("Context breakdown".into(), i(sf("info.circle")), "⌥⌘K", Cmd::Context),
            ("Import chats (Markdown / JSON / folder)…".into(), i(sf("folder.badge.plus")), "", Cmd::Import),
            ("Export all chats as Markdown…".into(), i(sf("folder")), "", Cmd::ExportAll),
            ("Export all chats as JSON (lossless)…".into(), i(sf("folder")), "", Cmd::ExportJson),
            (format!("Found conversations banner: {}", if self.set.hide_found { "hidden → show" } else { "shown → hide" }).into(), i(sf("tray.and.arrow.down")), "", Cmd::FoundBanner),
        ];
        if let Some((list, _)) = &self.found {
            entries.extend([
                (format!("Review found conversations ({})", list.len()).into(), i(sf("tray.and.arrow.down")), "", Cmd::FoundReview),
                (format!("Import all found conversations ({})", list.len()).into(), i(sf("tray.and.arrow.down")), "", Cmd::FoundImport),
            ]);
        }
        if self.chat().is_some() {
            entries.extend([
                ("Retry last reply".into(), i(sf("arrow.clockwise")), "⌘R", Cmd::Retry),
                ("Fork chat at last message".into(), x(sf("arrow.triangle.branch")), "", Cmd::Fork),
                ("Copy last message".into(), i(sf("doc.on.doc")), "⇧⌘C", Cmd::CopyLast),
                ("Pin / unpin chat".into(), i(sf("pin")), "⇧⌘P", Cmd::Pin),
                ("Export chat as Markdown…".into(), i(sf("folder")), "", Cmd::ExportChat),
                ("Delete chat".into(), i(sf("xmark")), "⌘⌫", Cmd::Delete),
            ]);
            entries.extend(self.set.folders.iter().map(|f| (format!("Move to folder: {f}").into(), i(sf("folder")), "", Cmd::Folder(Some(f.clone())))));
        }
        entries.extend(self.set.providers.iter().enumerate().map(|(n, p)| {
            let mark = if n == self.set.active { " ✓" } else { "" };
            (format!("Use provider: {}{mark}", p.name).into(), i(sf("arrow.up")), "", Cmd::Provider(n))
        }));
        entries.extend(self.chats.iter().map(|c| (SharedString::from(c.title.clone()), x(sf("bubble.left")), "", Cmd::Open(c.id))));
        let entries = std::rc::Rc::new(entries);
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |s, cx| s.focus(window, cx));
        let e = cx.entity();
        window.open_dialog(cx, move |d, _, _| {
            let (e, list) = (e.clone(), entries.clone());
            d.w(px(600.)).p_0().child(
                Command::new(&state)
                    .placeholder("Type a command or search chats…")
                    .max_h(px(440.))
                    .items(entries.iter().map(|(label, icon, key, _)| {
                        let (l, ic, k) = (label.clone(), icon.clone(), *key);
                        CommandItem::new().label(label.clone()).child(move |_, cx| {
                            h_flex().w_full().gap_2().items_center()
                                .child(ic.clone().small().text_color(cx.theme().colors.muted_foreground))
                                .child(div().flex_1().truncate().child(l.clone()))
                                .child(div().text_xs().text_color(cx.theme().colors.muted_foreground).child(k))
                        })
                    }))
                    .on_confirm(move |ix, window, cx| {
                        let cmd = list[ix.row].3.clone();
                        window.close_dialog(cx);
                        e.update(cx, |v, cx| v.run(cmd, window, cx));
                    }),
            )
        });
    }

    pub fn settings_changed(&mut self, set: Settings, cx: &mut Context<Self>) {
        set.save().ok();
        apply_theme(&set, cx);
        self.set = set;
        self.ensure_acp(cx);
        cx.notify();
    }

    // ── rendering ──────────────────────────────────────────────────────────────

    /// Bottom status bar: provider, mode, chat stats, palette hint.
    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let provider = self.set.provider().map_or("no provider".to_string(), |p| p.name.clone());
        let stats = self.chat().map(|c| {
            let branches = c.msgs.iter().filter(|m| c.siblings(m).len() > 1).count();
            format!("{} msgs · {} branches", c.msgs.len(), branches)
        });
        h_flex()
            .h(px(24.))
            .px_3()
            .gap_4()
            .items_center()
            .text_size(px(11.))
            .text_color(t.colors.muted_foreground)
            .bg(t.colors.sidebar)
            .border_t_1()
            .border_color(t.colors.sidebar_border)
            // Zed-style panel toggles at the ends of the status bar.
            .child(Button::new("toggle-left").ghost().with_size(px(20.)).icon(sf("sidebar.left")).tooltip("Toggle left panel (⌘L)")
                .when(self.sidebar, |b| b.text_color(t.colors.foreground))
                .on_click(cx.listener(|v, _, w, cx| v.run(Cmd::Sidebar, w, cx))))
            .child(h_flex().gap_1().items_center().child(div().size(px(6.)).rounded_full().bg(if self.live.is_some() { t.colors.primary } else { t.colors.muted_foreground })).child(provider))
            .when(self.image, |d| d.child("image mode"))
            .child(div().flex_1())
            .children(self.flash.clone())
            .children(stats)
            .child(Button::new("toggle-right").ghost().with_size(px(20.)).icon(sf("sidebar.right")).tooltip("Toggle right panel (⇧⌘T)")
                .when(self.tree, |b| b.text_color(t.colors.foreground))
                .on_click(cx.listener(|v, _, w, cx| v.run(Cmd::Tree, w, cx))))
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let f = &self.set.fonts;
        let me = cx.entity().downgrade();
        let prose = |tv: TextView| {
            let me = me.clone();
            div().font_family(f.prose.clone()).text_size(px(f.size)).line_height(relative(f.line_height)).font_weight(FontWeight(f.weight))
                .child(tv.selectable(true).plugin(math::Inline).plugin(math::Block).code_block_actions(move |block, _, _| {
                    // HTML / SVG / Mermaid blocks get a Preview button that opens the webview pane.
                    let kind = block.lang().and_then(|l| preview::Kind::of(&l));
                    let (me, code) = (me.clone(), block.code());
                    div().children(kind.map(|k| {
                        Button::new(SharedString::from(format!("pv-{}", code.len()))).ghost().with_size(px(22.)).icon(sf("play.rectangle")).tooltip("Preview")
                            .on_click(move |_, _, cx| { me.update(cx, |v, cx| v.open_preview(k, &code, cx)).ok(); })
                    }))
                }))
        };
        let Some(row) = self.rows.get(ix) else {
            // streaming row
            let Some(l) = self.live.as_ref() else { return div().into_any_element() };
            let secs = l.started.elapsed().as_secs();
            let label = if l.buf.is_empty() { format!("Thinking · {secs}s") } else { format!("Thought for {secs}s") };
            let open = self.show_thought;
            // Tail of the reasoning so the block stays cheap to lay out while it grows.
            let tail: String = { let n = l.thought.chars().count(); l.thought.chars().skip(n.saturating_sub(1200)).collect() };
            let tools = l.tools.iter().enumerate().map(|(i, t)| {
                h_flex().id(("tool", i)).gap_1().px_2().py_0p5().rounded_md().text_size(px(11.)).bg(theme.colors.muted).text_color(theme.colors.muted_foreground)
                    .child(Icon::new(sf("gearshape")).with_size(px(15.))).child(t.clone())
            });
            return v_flex()
                .py_3()
                .gap_2()
                .child(
                    h_flex().id("thought-toggle").gap_1().items_center().cursor_pointer().text_size(px(12.)).text_color(theme.colors.muted_foreground)
                        .child(Icon::new(if open { sf("chevron.down") } else { sf("chevron.right") }).with_size(px(15.)))
                        .child(if l.buf.is_empty() {
                            ShimmerText::new(label).id("thinking").highlight_color(theme.colors.primary).into_any_element()
                        } else {
                            div().child(label).into_any_element()
                        })
                        .on_click(cx.listener(|v, _, _, cx| { v.show_thought = !v.show_thought; cx.notify() })),
                )
                .when(open && !tail.is_empty(), |d| d.child(
                    div().pl_3().ml(px(5.)).border_l_1().border_color(theme.colors.border).text_size(px(12.)).line_height(relative(1.45))
                        .text_color(theme.colors.muted_foreground).max_h(px(180.)).overflow_hidden().child(tail),
                ))
                .when(!l.tools.is_empty(), |d| d.child(h_flex().gap_1().flex_wrap().children(tools)))
                .when(!l.buf.is_empty(), |d| d.child(prose(TextView::new(&l.text).stream_fade(true))))
                .into_any_element();
        };
        let m = &row.msg;
        let (id, parent, user, e) = (m.id, m.parent, m.role == Role::User, cx.entity());
        let quote = m.reply_to.and_then(|r| self.chat()?.get(r)).map(|q| plain(&q.text));
        let sib = self.chat().map(|c| c.siblings(m)).unwrap_or_default();
        let pos = sib.iter().position(|s| *s == id).unwrap_or(0);
        let btn = |key: &'static str, icon: Icon, tip: &'static str| {
            Button::new(SharedString::from(format!("{key}-{id}"))).ghost().with_size(px(18.)).icon(icon).tooltip(tip)
        };
        let text = m.text.clone();
        let mut actions = h_flex().gap_0p5().items_center().text_xs().text_color(theme.colors.muted_foreground);
        if sib.len() > 1 {
            actions = actions
                .child(btn("prev", sf("chevron.left").into(), "Previous branch").on_click(cx.listener(move |v, _, _, cx| { v.update(v.cur.unwrap_or_default(), |c| c.switch(id, -1)); v.rebuild(cx) })))
                .child(format!("{}/{}", pos + 1, sib.len()))
                .child(btn("next", sf("chevron.right").into(), "Next branch").on_click(cx.listener(move |v, _, _, cx| { v.update(v.cur.unwrap_or_default(), |c| c.switch(id, 1)); v.rebuild(cx) })));
        }
        actions = actions
            .child(btn("copy", sf("doc.on.doc").into(), "Copy").on_click({ let t = text.clone(); move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(t.clone())) }))
            .child(btn("reply", sf("arrowshape.turn.up.left").into(), "Reply").on_click(cx.listener(move |v, _, _, cx| { v.reply = Some(id); cx.notify() })))
            .child(if user {
                btn("edit", sf("pencil").into(), "Edit").on_click(cx.listener(move |v, _, window, cx| {
                    let t = text.clone();
                    v.input.update(cx, |s, cx| s.set_value(t, window, cx));
                    v.update(v.cur.unwrap_or_default(), |c| c.head = parent);
                    v.rebuild(cx);
                }))
            } else {
                btn("retry", sf("arrow.clockwise").into(), "Retry").on_click(cx.listener(move |v, _, _, cx| {
                    v.update(v.cur.unwrap_or_default(), |c| c.head = parent);
                    v.rebuild(cx);
                    v.generate(cx);
                }))
            })
            .child(btn("fork", sf("arrow.triangle.branch").into(), "Branch").dropdown_menu(move |m, _, _| {
                let (a, b) = (e.clone(), e.clone());
                m.item(PopupMenuItem::new("Branch from here").icon(sf("arrow.triangle.branch")).on_click(move |_, w, cx| a.update(cx, |v, cx| v.branch_here(id, w, cx))))
                    .item(PopupMenuItem::new("Fork into new chat").icon(sf("plus.square.on.square")).on_click(move |_, _, cx| b.update(cx, |v, cx| v.fork(id, cx))))
            }))
            .when(self.set.layout.timestamps, |d| d.child(div().pl_1().child(ago(m.created))));
        let files = (!m.files.is_empty()).then(|| files_view(SharedString::from(format!("files-{id}")), &m.files, None, cx));
        let body = if user {
            div().max_w(relative(0.85)).line_height(relative(f.line_height)).when(self.set.layout.bubbles, |d| d.px_4().py_2p5().rounded_2xl().bg(theme.colors.muted)).text_size(px(f.size))
                .child(TextView::new(&row.text).selectable(true).plugin(math::Inline).plugin(math::Block))
                .into_any_element()
        } else {
            prose(TextView::new(&row.text)).into_any_element()
        };
        let el = v_flex()
            .id(SharedString::from(format!("msg-{id}")))
            .group("msg")
            .w_full()
            .pt_2()
            .gap_0p5()
            .when(user, |d| d.items_end())
            .children(quote.map(|q| {
                h_flex().gap_1().max_w(relative(0.85)).text_xs().text_color(theme.colors.muted_foreground)
                    .child(Icon::from(sf("arrowshape.turn.up.left")).with_size(px(15.))).child(div().truncate().child(q))
            }))
            .child(body)
            .children(files)
            .child(div().opacity(0.55).group_hover("msg", |s| s.opacity(1.)).child(actions));
        // Messages that just arrived rise and fade in (layout-neutral: relative offset only, so
        // the scroller's measured heights don't change mid-animation).
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if now.saturating_sub(row.msg.created) < 3 {
            el.relative().with_animation(SharedString::from(format!("in-{id}")), Animation::new(std::time::Duration::from_millis(320)).with_easing(ease_out_quint()), |d, t| {
                d.opacity(t).top(px(14. * (1. - t)))
            }).into_any_element()
        } else {
            el.into_any_element()
        }
    }

    /// claude.ai / Osaurus-style prompt card.
    /// Narrow claude.ai-style prompt: a slim box, then a bare tool row underneath.
    fn composer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let accent = t.colors.primary;
        let focused = self.input.focus_handle(cx).is_focused(window);
        let busy = self.live.is_some();
        let empty = self.input.read(cx).value().trim().is_empty() && self.files.is_empty();
        let quoted = self.reply.and_then(|r| self.chat()?.get(r)).map(|m| plain(&m.text));
        let model = self.set.provider().map_or("Add a provider".to_string(), |p| p.name.clone());
        let names: Vec<String> = self.set.providers.iter().map(|p| p.name.clone()).collect();
        let openai = matches!(self.set.provider().map(|p| &p.backend), Some(crate::store::Backend::Openai { .. }));
        let (e, e2, e3) = (cx.entity(), cx.entity(), cx.entity());
        let muted = t.colors.muted_foreground;
        // Bare icon button for the row under the box.
        let bare = |id: &'static str, icon: Icon| Button::new(id).ghost().with_size(px(24.)).icon(icon).text_color(muted);
        let pad = if self.form.touch() { 0.03 } else { self.set.layout.composer_padding.unwrap_or(self.set.layout.padding) };
        let phone = self.form == form::Form::Phone;
        let white = hsla(0., 0., 1., 1.);
        v_flex()
            .w_full()
            .px(relative(pad))
            // Phones: clear the home indicator / bottom inset.
            .pb(px(if self.form.touch() { 22. } else { 8. }))
            .pt_1()
            .gap_1()
            .children(quoted.map(|q| {
                h_flex().mx_1().gap_2().pl_2().pr_1().py_1().rounded_lg().bg(t.colors.muted.opacity(0.6)).text_xs().text_color(muted)
                    .child(Icon::from(sf("arrowshape.turn.up.left")).with_size(px(15.)).text_color(accent))
                    .child(div().flex_1().truncate().child(q))
                    .child(Button::new("unreply").ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(|v, _, _, cx| { v.reply = None; cx.notify() })))
                    .with_animation("chip-reply", Animation::new(std::time::Duration::from_millis(260)).with_easing(ease_out_quint()), |d, t| d.opacity(t).relative().top(px(-8. * (1. - t))))
            }))
            .children(self.branch.filter(|(c, _)| Some(*c) == self.cur).map(|_| {
                h_flex().mx_1().gap_2().pl_2().pr_1().py_1().rounded_lg().bg(accent.opacity(0.10)).text_xs().text_color(muted)
                    .child(Icon::from(sf("arrow.triangle.branch")).with_size(px(15.)).text_color(accent))
                    .child(div().flex_1().child("New branch: your next message continues from here; the other branch stays in the tree"))
                    .child(Button::new("unbranch").ghost().with_size(px(24.)).icon(sf("xmark")).tooltip("Back to where you were").on_click(cx.listener(|v, _, _, cx| v.abandon_branch(cx))))
                    .with_animation("chip-branch", Animation::new(std::time::Duration::from_millis(260)).with_easing(ease_out_quint()), |d, t| d.opacity(t).relative().top(px(-8. * (1. - t))))
            }))
            .children((!self.files.is_empty()).then(|| div().mx_1().child(files_view("pending".into(), &self.files, Some(cx.entity()), cx))))
            .child(h_flex().w_full().gap_2().items_end()
            .when(phone, |d| d.child(
                glass(Button::new("attach-phone").mb(px(3.)).with_size(px(36.)).rounded(px(18.)), &t, false).icon(sf("plus")).dropdown_menu({
                    let e = cx.entity();
                    move |m, _, _| {
                        let (a, b) = (e.clone(), e.clone());
                        m.item(PopupMenuItem::new("Files…").icon(sf("paperclip")).on_click(move |_, _, cx| a.update(cx, |v, cx| v.attach(cx))))
                            .item(PopupMenuItem::new("Paste clipboard as file").icon(sf("doc.on.doc")).on_click(move |_, _, cx| b.update(cx, |v, cx| v.paste_as_file(cx))))
                    }
                }),
            ))
            .child(
                // The box: one line tall, grows with content; ↵ hint / send / stop on the right.
                h_flex()
                    .relative()
                    // The text area turns ↑ ↓ ⇥ ⎋ into editor actions; claim them while the popup is open.
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::MoveUp, w, cx| if !v.slash_key("up", w, cx) { cx.propagate() }))
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::MoveDown, w, cx| if !v.slash_key("down", w, cx) { cx.propagate() }))
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::IndentInline, w, cx| if !v.slash_key("tab", w, cx) { cx.propagate() }))
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::Escape, w, cx| if !v.slash_key("escape", w, cx) { cx.propagate() }))
                    .children(self.slash_popup(cx))
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::Paste, _, cx| {
                        if !v.paste_attachment(cx) {
                            cx.propagate();
                        }
                    }))
                    .w_full()
                    .gap_2()
                    .items_center()
                    .map(|d| if phone {
                        // Cupertino / iMessage: borderless pill, system-gray fill, send inside.
                        glass(d.min_h(px(40.)).pl(px(14.)).pr(px(5.)).py(px(4.)).rounded(px(20.)), &t, focused)
                    } else {
                        // Liquid glass, cheaply: translucent fill + top light gradient + hairline
                        // highlight + soft shadow. No live blur (gpui can't blur per element without
                        // an offscreen pass), so it costs nothing per frame.
                        d.min_h(px(42.)).pl_3().pr(px(5.)).py(px(4.)).rounded(px(16.))
                            .border_1().border_color(if focused { accent.opacity(0.40) } else { white.opacity(0.09) })
                            .bg(linear_gradient(180., linear_color_stop(white.opacity(0.07), 0.), linear_color_stop(t.colors.muted.opacity(0.55), 1.)))
                            .shadow(vec![
                                BoxShadow { color: hsla(0., 0., 0., 0.20), offset: point(px(0.), px(3.)), blur_radius: px(10.), spread_radius: px(-3.), inset: false },
                                BoxShadow { color: white.opacity(0.06), offset: point(px(0.), px(1.)), blur_radius: px(0.), spread_radius: px(0.), inset: true },
                                BoxShadow { color: if focused { accent.opacity(0.06) } else { hsla(0., 0., 0., 0.) }, offset: point(px(0.), px(0.)), blur_radius: px(10.), spread_radius: px(0.), inset: false },
                            ])
                    })
                    .child(div().flex_1().min_w_0().child(Textarea::new(&self.input).appearance(false).text_size(px(self.set.fonts.size))))
                    .child(
                        h_flex().id("send").size(px(if phone { 30. } else { 28. })).flex_none().justify_center().items_center().cursor_pointer()
                            .map(|d| if phone { d.rounded_full() } else { d.rounded_lg() })
                            .when(busy, |d| d.text_color(accent).hover(|s| s.bg(accent.opacity(0.12))))
                            .when(!busy && !empty, |d| d.bg(accent).text_color(t.colors.background).hover(|s| s.opacity(0.85)))
                            .when(!busy && empty, |d| d.text_color(muted))
                            .child(if busy {
                                div().size(px(9.)).rounded(px(2.)).bg(accent).into_any_element()
                            } else if empty {
                                Icon::new(sf("return")).into_any_element()
                            } else {
                                Icon::new(sf("arrow.up")).into_any_element()
                            })
                            .on_click(cx.listener(move |v, _, window, cx| if busy { v.stop() } else { v.send(window, cx) }))
                            // Pops in when there is something to send (and when it turns into Stop).
                            .with_animation(SharedString::from(format!("send-{}", if busy { "stop" } else if empty { "idle" } else { "ready" })),
                                Animation::new(std::time::Duration::from_millis(240)).with_easing(bounce(ease_out_quint())), |d, t| d.opacity(0.4 + 0.6 * t)),
                    ),
            ))
            .child(
                // Bare row under the box: tools · context · model / effort.
                h_flex().id("tools").px_1().gap_0p5().items_center().text_size(px(12.)).text_color(muted)
                    .when(phone, |d| d.overflow_x_scroll().flex_none().w_full())
                    .when(!phone, |d| d.child(bare("attach", sf("plus").into()).tooltip("Attach").dropdown_menu(move |m, _, _| {
                        let (a, b, c) = (e.clone(), e.clone(), e.clone());
                        m.item(PopupMenuItem::new("Files…").icon(sf("paperclip")).on_click(move |_, _, cx| a.update(cx, |v, cx| v.attach(cx))))
                            .item(PopupMenuItem::new("Screenshot…").icon(sf("photo")).on_click(move |_, _, cx| b.update(cx, |v, cx| v.screenshot(cx))))
                            .item(PopupMenuItem::new("Paste clipboard as file").icon(sf("doc.on.doc")).on_click(move |_, _, cx| c.update(cx, |v, cx| v.paste_as_file(cx))))
                    })))
                    .child(bare("image", sf("photo").into()).tooltip("Image generation (⇧⌘I)").selected(self.image)
                        .when(self.image, |b| b.text_color(accent))
                        .on_click(cx.listener(|v, _, _, cx| { v.image = !v.image; cx.notify() })))
                    .children(self.agent_controls(cx))
                    .child(div().flex_1().flex().justify_center().when(busy, |d| d.child(ShimmerText::new("Generating…").id("gen").highlight_color(accent))))
                    .child(
                        Button::new("model").ghost().small().text_color(t.colors.foreground)
                            .child(div().text_size(px(12.)).child(model))
                            .dropdown_menu(move |mut m, _, _| {
                                for (i, n) in names.iter().enumerate() {
                                    let e = e2.clone();
                                    m = m.item(PopupMenuItem::new(n.clone()).on_click(move |_, _, cx| e.update(cx, |v, cx| {
                                        let mut s = v.set.clone();
                                        s.active = i;
                                        v.settings_changed(s, cx);
                                    })));
                                }
                                m
                            }),
                    )
                    .when(openai, |d| {
                        d.child(
                            Button::new("effort").ghost().with_size(px(26.)).text_color(muted)
                                .child(div().text_size(px(12.)).child(match self.effort { None => "Auto", Some("low") => "Low", Some("medium") => "Medium", _ => "High" }))
                                .dropdown_menu(move |mut m, _, _| {
                                    for (label, val) in [("Auto (provider default)", None), ("Low", Some("low")), ("Medium", Some("medium")), ("High", Some("high"))] {
                                        let e = e3.clone();
                                        m = m.item(PopupMenuItem::new(label).on_click(move |_, _, cx| e.update(cx, |v, cx| { v.effort = val; cx.notify() })));
                                    }
                                    m
                                }),
                        )
                    }),
            )
    }
}

fn files_view(id: SharedString, files: &[Attachment], removable: Option<Entity<Kojiro>>, _cx: &mut Context<Kojiro>) -> impl IntoElement {
    AttachmentGroup::new(id).children(files.iter().enumerate().map(|(i, f)| {
        let mut a = AttachmentView::new().id(SharedString::from(format!("att-{i}-{}", f.name)));
        let path = f.path.clone();
        a = a.tooltip(SharedString::from(format!("{} — {}", f.name, f.describe()))).on_click(move |_, _, cx| cx.open_with_system(&path));
        a = if f.is_image() {
            a.media(AttachmentMedia::new().src(f.path.clone()))
        } else {
            a.content(AttachmentContent::new().title(AttachmentTitle::new(f.name.clone())).description(AttachmentDescription::new(f.describe())))
        };
        match removable.clone() {
            Some(e) => a.on_remove(move |_, _, cx| e.update(cx, |v, cx| { v.files.remove(i); cx.notify() })),
            None => a,
        }
    }))
}

impl Render for Kojiro {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.preview_begin_frame();
        self.form = self.form.for_width(f32::from(window.viewport_size().width));
        let phone = self.form == form::Form::Phone;
        let theme = cx.theme().clone();
        let title = self.chat().map(|c| c.title.clone()).unwrap_or_default();
        let empty = self.rows.is_empty() && self.live.is_none();
        let this = cx.entity().downgrade();
        v_flex()
            .size_full()
            .relative()
            .key_context("Kojiro")
            .track_focus(&self.focus)
            .on_action(cx.listener(|v, _: &NewChat, w, cx| v.run(Cmd::New, w, cx)))
            .on_action(cx.listener(|v, _: &ToggleSidebar, w, cx| v.run(Cmd::Sidebar, w, cx)))
            .on_action(cx.listener(|v, _: &ToggleTree, w, cx| v.run(Cmd::Tree, w, cx)))
            .on_action(cx.listener(|v, _: &OpenSettings, w, cx| v.run(Cmd::Settings, w, cx)))
            .on_action(cx.listener(|v, _: &CommandPalette, w, cx| v.palette(w, cx)))
            .on_action(cx.listener(|v, _: &Attach, w, cx| v.run(Cmd::Attach, w, cx)))
            .on_action(cx.listener(|v, _: &Retry, w, cx| v.run(Cmd::Retry, w, cx)))
            .on_action(cx.listener(|v, _: &CopyLast, w, cx| v.run(Cmd::CopyLast, w, cx)))
            .on_action(cx.listener(|v, _: &Search, w, cx| v.open_search(w, cx)))
            .on_action(cx.listener(|v, _: &Screenshot, _, cx| v.screenshot(cx)))
            .on_action(cx.listener(|v, _: &ImportChats, _, cx| v.import_chats(cx)))
            .on_action(cx.listener(|v, _: &ExportAll, _, cx| v.export_markdown(true, cx)))
            .on_action(cx.listener(|v, _: &ExportChat, _, cx| v.export_markdown(false, cx)))
            .on_action(cx.listener(|v, _: &ExportJson, _, cx| v.export_json(cx)))
            .on_action(cx.listener(|v, _: &TogglePin, _, cx| if let Some(id) = v.cur { v.toggle_pin(id, cx) }))
            .on_action(cx.listener(|v, _: &ToggleFullWidth, _, cx| v.toggle_full_width(cx)))
            .on_action(cx.listener(|v, _: &StopGeneration, _, _| v.stop()))
            .on_action(cx.listener(|v, _: &ToggleContext, _, cx| v.toggle_context(cx)))
            .on_action(cx.listener(|v, _: &PasteAsFile, _, cx| v.paste_as_file(cx)))
            .on_drop(cx.listener(|v, paths: &ExternalPaths, _, cx| v.attach_paths(paths.paths(), cx)))
            .on_action(cx.listener(|v, _: &CloseTab, _, cx| v.close_tab(v.tab, cx)))
            .on_action(cx.listener(|v, _: &NextTab, _, cx| v.cycle_tab(1, cx)))
            .on_action(cx.listener(|v, _: &PrevTab, _, cx| v.cycle_tab(-1, cx)))
            .on_action(cx.listener(|v, _: &ForkChat, w, cx| v.run(Cmd::Fork, w, cx)))
            .on_action(cx.listener(|v, _: &DeleteChat, w, cx| v.run(Cmd::Delete, w, cx)))
            .on_action(cx.listener(|v, _: &ToggleImage, w, cx| v.run(Cmd::Image, w, cx)))
            .bg(theme.colors.background)
            .text_color(theme.colors.foreground)
            .child({
                // Unified title area: each column owns its strip of the (transparent) title bar.
                let strip = titlebar(h_flex()
                    .id("title-strip")
                    .h(px(38.))
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .window_control_area(WindowControlArea::Drag))
                    .when(!self.sidebar || phone, |d| d.pl(px(if cfg!(target_os = "macos") { 78. } else { 8. })))
                    .text_size(px(self.set.layout.ui_size))
                    .text_color(theme.colors.muted_foreground);
                // With 2+ tabs the tab bar takes the title's place in the strip (Safari / Zed style).
                let strip = match if phone { None } else { self.tab_bar(cx) } {
                    Some(tabs) => strip.justify_start().items_end().child(tabs),
                    None => strip.child(div().truncate().child(title.clone())),
                };
                // Phone: iOS navigation bar — tinted "‹ Chats" back, centered semibold title,
                // branch/context actions on the right, hairline bottom separator.
                let strip = if !phone { strip } else {
                    let tint = theme.colors.primary;
                    titlebar(h_flex().id("nav").relative().h(px(44.)).w_full().items_center().justify_center()
                        .border_b_1().border_color(hsla(0., 0., 1., 0.07))
                        .bg(linear_gradient(180., linear_color_stop(theme.colors.muted.opacity(0.55), 0.), linear_color_stop(theme.colors.background.opacity(0.9), 1.))))
                        .px(px(if cfg!(target_os = "macos") { 150. } else { 96. })) // symmetric: centered title clears both sides
                        .child(div().min_w_0().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.colors.foreground).child(title))
                        .child(h_flex().id("nav-back").absolute().left(px(if cfg!(target_os = "macos") { 70. } else { 4. })).top_0().bottom_0().pr_2().items_center().gap_0p5().cursor_pointer()
                            .text_color(tint).text_size(px(16.))
                            .child(Icon::from(sf("chevron.left")).with_size(px(20.)))
                            .child("Chats")
                            .active(|s| s.opacity(0.5))
                            .on_click(cx.listener(|v, _, _, cx| v.back(cx))))
                        .child(div().absolute().right(px(64.)).top(px(8.))
                            .child(Button::new("tree-btn").ghost().with_size(px(28.)).icon(sf("arrow.triangle.branch")).text_color(tint).on_click(cx.listener(|v, _, _, cx| { v.screen = form::Screen::Side; cx.notify() }))))
                };
                // Context chip, top-right of the title strip.
                let strip = strip.relative().when(self.cur.is_some(), |d| {
                    d.child(
                        h_flex().id("ctx-chip").absolute().right_2().top(px(8.)).h(px(22.)).px_2().gap_1().items_center().rounded_md().cursor_pointer()
                            .text_size(px(11.)).font_family(theme.mono_font_family.clone())
                            .text_color(if self.ctx.is_some() { theme.colors.foreground } else { theme.colors.muted_foreground })
                            .when(self.ctx.is_some(), |d| d.bg(theme.colors.muted))
                            .hover(|s| s.bg(theme.colors.muted).text_color(theme.colors.foreground))
                            .child(format!("≈{}", context::fmt(self.ctx_total)))
                            .on_click(cx.listener(|v, _, _, cx| v.toggle_context(cx))),
                    )
                });
                let main = v_flex().size_full().bg(theme.colors.background).child(strip);
                let main = if self.tabs.get(self.tab) == Some(&Tab::Search) {
                    main.child(self.search_view(cx))
                } else { main
                    .child(if empty {
                        div().flex_1().flex().items_center().justify_center()
                            .font_family(self.set.fonts.prose.clone()).text_size(px(30.)).text_color(theme.colors.muted_foreground)
                            .child("What are we working on?")
                            .into_any_element()
                    } else {
                        div().flex_1().min_h_0().child(
                            MessageScroller::new("thread", self.scroller.clone(), move |ix, _, cx| {
                                this.upgrade().map_or_else(|| div().into_any_element(), |e| e.update(cx, |v, cx| v.row(ix, cx)))
                            })
                            .with_row_style(StyleRefinement::default().px(if self.form.touch() { relative(0.04) } else { relative(self.set.layout.padding) }))
                            .jump_button(true)
                            // Phone: the composer floats over the thread; keep the tail clear of it.
                            .when(phone, |m| m.with_content_style(StyleRefinement::default().pb(px(130.))))
                            .size_full(),
                        )
                        .into_any_element()
                    })
                    .map(|d| if phone {
                        // Floating glass bar: content scrolls under it, a scrim keeps text readable.
                        d.relative().child(div().absolute().left_0().right_0().bottom_0().pt(px(28.))
                            .bg(linear_gradient(180., linear_color_stop(theme.colors.background.opacity(0.), 0.), linear_color_stop(theme.colors.background.opacity(0.92), 0.45)))
                            .child(self.composer(window, cx)))
                    } else {
                        d.child(self.composer(window, cx))
                    })
                };
                // Right panel: the picked view, else preview › command output › found › tree. A
                // segmented switcher appears when more than one view is available.
                let side = |this: &Self, cx: &mut Context<Self>| {
                    let avail = this.side_views();
                    let cur = this.side_tab.filter(|t| avail.contains(t)).or_else(|| avail.iter().rev().find(|t| **t != SideTab::Tree).copied()).unwrap_or(SideTab::Tree);
                    let body = match cur {
                        SideTab::Preview => this.preview_pane(cx),
                        SideTab::Output => this.command_pane(cx),
                        SideTab::Found => this.found_pane(cx),
                        SideTab::Tree => None,
                    }
                    .unwrap_or_else(|| tree::panel(this, cx).into_any_element());
                    if avail.len() < 2 {
                        return body;
                    }
                    let t = cx.theme().clone();
                    v_flex().size_full()
                        .child(h_flex().flex_none().p_1().gap_0p5().border_b_1().border_color(t.colors.border).children(avail.into_iter().map(|v| {
                            let (label, icon) = v.label();
                            h_flex().id(SharedString::from(format!("sv-{label}"))).flex_1().justify_center().gap_1().py(px(3.)).rounded_md().cursor_pointer()
                                .text_size(px(11.5)).text_color(if v == cur { t.colors.foreground } else { t.colors.muted_foreground })
                                .when(v == cur, |d| d.bg(t.colors.muted))
                                .hover(|s| s.bg(t.colors.muted.opacity(0.6)))
                                .child(Icon::from(sf(icon)).with_size(px(13.))).child(label)
                                .on_click(cx.listener(move |v2, _, _, cx| { v2.side_tab = Some(v); cx.notify() }))
                        })))
                        .child(div().flex_1().min_h_0().child(body))
                        .into_any_element()
                };
                if phone {
                    // Navigation stack: one screen at a time, same views as the desktop panes.
                    let screen = match self.screen {
                        form::Screen::List => v_flex().size_full().child(self.sidebar(cx)).into_any_element(),
                        form::Screen::Chat => main.into_any_element(),
                        form::Screen::Side => v_flex().size_full().bg(theme.colors.sidebar)
                            .child(h_flex().h(px(44.)).px_2().items_center().border_b_1().border_color(theme.colors.border)
                                .child(Button::new("side-back").ghost().with_size(px(28.)).icon(sf("chevron.left")).on_click(cx.listener(|v, _, _, cx| v.back(cx)))))
                            .child(div().flex_1().min_h_0().child(side(self, cx)))
                            .into_any_element(),
                        form::Screen::Settings => match &self.settings_view {
                            Some(v) => v.clone().into_any_element(),
                            None => main.into_any_element(),
                        },
                    };
                    // iOS-style push: forward screens slide in from the right, List from the left;
                    // keyed per screen so each navigation restarts the animation.
                    // Settings rises as a sheet instead.
                    let dir = if self.screen == form::Screen::List { -1. } else { 1. };
                    let sheet = self.screen == form::Screen::Settings;
                    let key = SharedString::from(format!("screen-{:?}", self.screen));
                    div().flex_1().min_h_0().relative().overflow_hidden().child(
                        div().size_full().relative().child(screen)
                            .with_animation(key, Animation::new(std::time::Duration::from_millis(if sheet { 380 } else { 280 })).with_easing(ease_out_quint()), move |d, t| {
                                if sheet { d.top(px(260. * (1. - t))).opacity(0.2 + 0.8 * t) } else { d.left(px(dir * 90. * (1. - t))).opacity(0.35 + 0.65 * t) }
                            }),
                    ).into_any_element()
                } else {
                // Always three panels, toggled with `visible`: adding/removing panels resets the split.
                let group = h_resizable("layout")
                    .child(resizable_panel().visible(self.sidebar).size(px(272.)).size_range(px(200.)..px(440.)).child(self.sidebar(cx)))
                    .child(resizable_panel().child(main))
                    .child(
                        resizable_panel().visible(self.tree).size(px(300.)).size_range(px(220.)..px(520.))
                            .child(div().size_full().bg(theme.colors.sidebar).child(side(self, cx))),
                    );
                div().flex_1().min_h_0().child(group).into_any_element()
                }
            })
            .when(self.form == form::Form::Desktop, |d| d.child(self.status_bar(cx)))
            .children(self.ctx.clone())
            .child(self.preview_end_frame())

    }
}

/// Native macOS menu bar. Every item is an action, so menus, shortcuts and the palette stay in sync.
fn menus() -> Vec<Menu> {
    use gpui_kit::base::input as edit;
    vec![
        Menu::new("Kojiro").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit Kojiro", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Chat", NewChat),
            MenuItem::action("Attach Files…", Attach),
            MenuItem::action("Attach Screenshot…", Screenshot),
            MenuItem::action("Paste as Attachment", PasteAsFile),
            MenuItem::separator(),
            MenuItem::action("Import Chats…", ImportChats),
            MenuItem::action("Export Chat as Markdown…", ExportChat),
            MenuItem::action("Export All as Markdown…", ExportAll),
            MenuItem::action("Export All as JSON (lossless)…", ExportJson),
            MenuItem::separator(),
            MenuItem::action("Delete Chat", DeleteChat),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", edit::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", edit::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", edit::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", edit::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", edit::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", edit::SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Command Palette", CommandPalette),
            MenuItem::separator(),
            MenuItem::action("Toggle Left Panel", ToggleSidebar),
            MenuItem::action("Toggle Right Panel", ToggleTree),
            MenuItem::action("Search", Search),
            MenuItem::action("Full-Width Chat", ToggleFullWidth),
            MenuItem::action("Context Breakdown", ToggleContext),
            MenuItem::separator(),
            MenuItem::action("Next Tab", NextTab),
            MenuItem::action("Previous Tab", PrevTab),
            MenuItem::action("Close Tab", CloseTab),
        ]),
        Menu::new("Chat").items([
            MenuItem::action("Retry Last Reply", Retry),
            MenuItem::action("Copy Last Message", CopyLast),
            MenuItem::action("Fork Chat", ForkChat),
            MenuItem::action("Pin / Unpin Chat", TogglePin),
            MenuItem::action("Stop Generating", StopGeneration),
            MenuItem::separator(),
            MenuItem::action("Image Generation", ToggleImage),
        ]),
        Menu::new("Window").items([]),
    ]
}

/// Desktop entry: the platform gpui picks for this OS.
pub fn run() {
    launch(gpui_kit::application());
}

/// Shared startup for every platform: keymap, menus, theme, main window. Mobile entry points
/// (`crate::mobile`) build the `Application` on their own platform and call this.
pub fn launch(app: Application) {
    app.with_assets(AppAssets).run(|cx| {
        gpui_kit::init(cx);
        cx.bind_keys([
            KeyBinding::new("cmd-shift-l", CommandPalette, None),
            KeyBinding::new("cmd-l", ToggleSidebar, None),
            KeyBinding::new("cmd-n", NewChat, None),
            KeyBinding::new("cmd-shift-t", ToggleTree, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-o", Attach, None),
            KeyBinding::new("cmd-r", Retry, None),
            KeyBinding::new("cmd-shift-c", CopyLast, None),
            KeyBinding::new("cmd-shift-f", Search, None),
            KeyBinding::new("cmd-f", Search, None),
            KeyBinding::new("cmd-f", FilterSidebar, Some("Sidebar")),
            KeyBinding::new("cmd-shift-4", Screenshot, Some("Kojiro")),
            KeyBinding::new("cmd-shift-v", PasteAsFile, None),
            KeyBinding::new("alt-cmd-c", ToggleFullWidth, None),
            KeyBinding::new("cmd-.", StopGeneration, None),
            KeyBinding::new("alt-cmd-k", ToggleContext, None),
            KeyBinding::new("cmd-shift-p", TogglePin, None),
            KeyBinding::new("cmd-w", CloseTab, None),
            KeyBinding::new("cmd-shift-]", NextTab, None),
            KeyBinding::new("cmd-shift-[", PrevTab, None),
            KeyBinding::new("cmd-backspace", DeleteChat, None),
            KeyBinding::new("cmd-shift-i", ToggleImage, None),
            KeyBinding::new("cmd-q", Quit, None),
        ]);
        apply_theme(&Settings::load(), cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(menus());
        let opts = WindowOptions {
            window_bounds: Some({
                let (w, h) = form::Form::detect().window_size();
                WindowBounds::centered(None, size(px(w), px(h)), cx)
            }),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(opts, cx, |window, cx| cx.new(|cx| {
            let mut k = Kojiro::new(window, cx);
            k.ensure_acp(cx);
            k.dev_open(cx);
            k.scan_others(cx);
            k.sync_loop(cx);
            k
        })).detach_and_log_err(cx);
        cx.activate(true);
    });
}
