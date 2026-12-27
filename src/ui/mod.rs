//! Main window: sidebar (search, folders, recents) · thread (virtualized, streaming markdown) · composer.

mod math;
mod archive;
mod artifact;
mod form;
mod found;
mod attach;
mod doc;
mod context;
mod preview;
mod settings;
mod sf;
mod sidebar;
mod mention;
mod slash;
mod tabs;
mod tree;
mod files;
mod dictate;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use dictate::transcribe;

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
use gpui_kit::{base::{ElementExt as _, InteractiveElementExt, Selectable}, prelude::FluentBuilder};
use uuid::Uuid;

use crate::{
    llm::Ev,
    store::{Attachment, Chat, Msg, Palette, Role, Settings, hex, now},
};
use kojiro_commons::{
    client::Link,
    proto::{Event, Hit, Meta, Partial, Req, Resp},
};

gpui_kit::assets::icon_assets!(ExtraIcons, [Reply, Pencil, GitBranch, Paperclip, Image, X, MessageSquare, CornerDownLeft]);
// Lucide stand-ins for SF Symbols off Apple platforms (see `sf::lucide`).
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
gpui_kit::assets::icon_assets!(SfStandIns, [
    X, Plus, Folder, FolderPlus, Copy, Search, Inbox, ChevronRight, ChevronLeft, ChevronDown, GitBranch, Image, Settings,
    PanelLeft, PanelRight, Paperclip, MessageSquare, Reply, Pin, Ellipsis, ArrowUp, RotateCw, Trash, SquarePen, CornerDownLeft,
    CopyPlus, SquarePlay, Pencil, Info, TriangleAlert, Check, Maximize2, Share, Circle, TextCursor, Terminal, FileText, Globe,
    Users, Brain, ArrowRight, LibraryBig, Mic, CircleStop, Menu, ListIndentIncrease, TextSearch,
]);

/// Component icons + the few extra Lucide glyphs we use.
struct AppAssets;
impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(svg) = sf::load(path) {
            return Ok(Some(svg));
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        if let Some(b) = SfStandIns.load(path)? {
            return Ok(Some(b));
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

// ⌘1…⌘8 jump to that tab, ⌘9 to the last one (Safari / Zed).
gpui_kit::actions!(kojiro, [GoBack, GoForward]);

/// A message's menu entry (phone long press), as an action: native menus dispatch actions.
#[derive(gpui_kit::Action, Clone, PartialEq, Eq, serde::Deserialize)]
#[action(namespace = kojiro, no_json)]
pub struct MsgMenu {
    pub msg: SharedString,
    /// `copy`, `reply`, `edit`, `retry`, `branch`, `fork`.
    pub op: SharedString,
}
gpui_kit::actions!(kojiro, [GoTab1, GoTab2, GoTab3, GoTab4, GoTab5, GoTab6, GoTab7, GoTab8, GoTabLast]);
gpui_kit::actions!(kojiro, [NewChat, ToggleSidebar, ToggleTree, OpenSettings, CommandPalette, Attach, Retry, CopyLast, ForkChat, DeleteChat, ToggleImage, Quit, Search, CloseTab, NextTab, PrevTab, FilterSidebar, Screenshot, PasteAsFile, ImportChats, ExportAll, ExportChat, ExportJson, TogglePin, ToggleFullWidth, StopGeneration, ToggleContext, Dictate, ToggleComposer]);

pub static RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| tokio::runtime::Runtime::new().expect("tokio"));

struct Row {
    msg: Msg,
    text: Entity<TextViewState>,
    /// A reply whose tool calls came mid-text: its text in pieces, cut where they were issued
    /// (`cuts`, byte offsets), so each group shows where it happened. Empty: one piece.
    segs: Vec<Entity<TextViewState>>,
    cuts: Vec<usize>,
}

/// Where a reply's text is cut for its steps: the offsets steps were issued at, inside the text
/// (on character boundaries), in order.
fn cuts_of(text: &str, steps: &[crate::store::Step]) -> Vec<usize> {
    let mut v: Vec<usize> = steps.iter().map(|s| s.at).filter(|a| *a > 0 && *a < text.len()).map(|a| boundary(text, a)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// `a`, or the character boundary just before it.
fn boundary(text: &str, mut a: usize) -> usize {
    while a > 0 && !text.is_char_boundary(a) {
        a -= 1;
    }
    a
}

/// `text` cut at `cuts`: the pieces between them.
fn pieces<'a>(text: &'a str, cuts: &[usize]) -> Vec<&'a str> {
    let mut out = vec![];
    let mut from = 0;
    for &c in cuts {
        out.push(&text[from..c]);
        from = c;
    }
    out.push(&text[from..]);
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SideTab {
    Tree,
    Outline,
    Preview,
    Output,
    Found,
    Doc,
    Files,
}

impl SideTab {
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Tree => ("Tree", "arrow.triangle.branch"),
            Self::Outline => ("Outline", "list.bullet.indent"),
            Self::Preview => ("Preview", "play.rectangle"),
            Self::Output => ("Output", "terminal"),
            Self::Found => ("Found", "tray.and.arrow.down"),
            Self::Doc => ("Document", "doc.on.doc"),
            Self::Files => ("Files", "books.vertical"),
        }
    }
}

struct CmdOut {
    cmd: String,
    text: Entity<TextViewState>,
    running: bool,
    /// The output as it came, and its structure (`report::parse`) once it's done.
    raw: String,
    blocks: Vec<kojiro_commons::report::Block>,
    /// Show the Markdown instead of the structured view.
    show_raw: bool,
}

/// A step's highlighted input and output.
type StepTexts = (Entity<TextViewState>, Entity<TextViewState>);

struct Live {
    chat: Uuid,
    text: Entity<TextViewState>,
    buf: String,
    files: Vec<Attachment>,
    /// Reasoning stream, and what the agent does (steps) and plans, shown live above the answer.
    thought: String,
    steps: Vec<crate::store::Step>,
    plan: Vec<crate::store::PlanItem>,
    refs: Vec<crate::store::Ref>,
    /// The text before the latest step, in finished pieces (cut where steps were issued), and
    /// where the piece streaming into `text` starts.
    frozen: Vec<Entity<TextViewState>>,
    cuts: Vec<usize>,
    seg_start: usize,
    started: std::time::Instant,
}

pub struct Kojiro {
    set: Settings,
    /// Every chat without its messages, newest first (the kernel's index).
    chats: Vec<Meta>,
    /// Chats with their messages: the ones open in tabs or touched this session.
    loaded: std::collections::HashMap<Uuid, Chat>,
    /// Saves sent per chat whose `Changed` echo hasn't come back: an echo of our own save is
    /// not refetched, so a quick second edit can't be overwritten by a stale copy.
    pending: std::collections::HashMap<Uuid, usize>,
    /// The knowledge folders' files (side pane › Files).
    files_view: files::FilesView,
    /// Give the model passages from the knowledge folders (and cite them).
    cite: bool,
    /// A cited document page open in the side pane.
    doc_view: Option<doc::DocView>,
    /// Last search of the Search tab: (query, hits).
    hits: (String, Vec<Hit>),
    /// A sync the user asked for: its outcome is shown (the kernel's minute syncs are not).
    sync_report: bool,
    cur: Option<Uuid>,
    rows: Vec<Row>,
    live: Option<Live>,
    scroller: Entity<MessageScrollerState>,
    input: Entity<TextareaState>,
    search: Entity<InputState>,
    files: Vec<Attachment>,
    reply: Option<Uuid>,
    /// The part of the replied-to message that was selected (its Markdown), quoted on send.
    quote: Option<String>,
    /// Branching in place: (chat, head before branching) so the branch can be abandoned.
    branch: Option<(Uuid, Option<Uuid>)>,
    image: bool,
    /// Dictation: the microphone while it records, and whether a clip is being transcribed.
    recording: Option<dictate::Recorder>,
    transcribing: bool,
    sidebar: bool,
    tree: bool,
    tabs: Vec<Tab>,
    tab: usize,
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
    /// Saved replies whose reasoning is expanded.
    open_thoughts: std::collections::HashSet<Uuid>,
    /// Saved replies whose steps are listed, and steps opened to their input and output.
    open_steps: std::collections::HashSet<Uuid>,
    open_step: std::collections::HashSet<String>,
    /// Highlighted input and output of the open steps, by step key.
    step_text: std::cell::RefCell<std::collections::HashMap<String, StepTexts>>,
    /// The active provider's agent (when it is one; the kernel holds the connection) and its state.
    acp: Option<Agent>,
    /// Slash-command popup state.
    slash_open: bool,
    slash_sel: usize,
    /// The `@` popup (chats and documents to reference).
    mention_open: bool,
    mention_sel: usize,
    /// What was selected when a message's menu opened (its Reply quotes it).
    menu_quote: Option<String>,
    /// The prompt as last decorated (text and tokens), and a guard against re-entry.
    composer_prev: (String, Vec<gpui_kit::base::input::InlineTokenSpan>),
    decorating: bool,
    acp_state: crate::acp::AgentState,
    /// Form factor (desktop / tablet / phone) and, on phones, the screen on top of the stack.
    form: form::Form,
    screen: form::Screen,
    /// Phone: the chat list drawer, 0 closed … 1 open (between while a swipe drags it); where it
    /// was last drawn; and the settle toward `drawer` in progress (from where, since when).
    drawer: f32,
    drawer_shown: f32,
    drawer_settle: Option<Settle>,
    /// A finger pan is in progress (from its `Started` until it lifts), and the drawer's position
    /// when it took hold.
    swipe_armed: bool,
    swipe_base: f32,
    /// The finger's speed (drawer widths per second, smoothed) and when it last moved.
    swipe_vel: f32,
    swipe_at: Option<std::time::Instant>,
    /// The horizontal swipe in progress, in pixels.
    swipe: Option<f32>,
    /// Phone: a press held on a message (its menu opens after a moment): message, where, press.
    msg_hold: Option<(Uuid, Point<Pixels>, u64)>,
    msg_presses: u64,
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
    /// Agent-reported context use per chat (ACP `usage_update`); preferred over the estimate.
    usage: std::collections::HashMap<Uuid, context::Usage>,
    /// Image shown full-window.
    lightbox: Option<std::path::PathBuf>,
    /// Chat navigation history (back / forward stacks); `nav_replay` while walking it.
    back: Vec<Uuid>,
    fwd: Vec<Uuid>,
    nav_replay: bool,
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
    Files,
    Dictate,
    ToggleComposer,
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
    math::WEIGHT.store(f.weight as u32, std::sync::atomic::Ordering::Relaxed);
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
    // Frosted panel, cheaply: the panel colour at ~85% (text behind shows through faintly), a
    // slightly lighter top edge, a hairline rim and a one-pixel inner highlight. gpui has no
    // per-element backdrop blur, and faking one would need an offscreen pass every frame.
    let white = hsla(0., 0., 1., 1.);
    let m = t.colors.muted;
    let (a0, a1) = if lit { (0.98, 0.96) } else { (0.9, 0.86) };
    let top = Hsla { l: (m.l + 0.035).min(1.), a: a0, ..m };
    e.bg(linear_gradient(180., linear_color_stop(top, 0.), linear_color_stop(Hsla { a: a1, ..m }, 1.)))
        .border_1()
        .border_color(if lit { t.colors.primary.opacity(0.42) } else { white.opacity(0.09) })
        .shadow(vec![
            BoxShadow { color: white.opacity(0.07), offset: point(px(0.), px(1.)), blur_radius: px(0.), spread_radius: px(0.), inset: true },
            BoxShadow { color: hsla(0., 0., 0., 0.22), offset: point(px(0.), px(2.)), blur_radius: px(8.), spread_radius: px(-2.), inset: false },
        ])
}

/// Liquid glass, as iOS 26 draws its floating controls, approximated: gpui has no backdrop blur,
/// so no refraction either. What carries the look is a thin, translucent body with a diagonal
/// sheen, a bright rim, a specular line along the top edge, a darker one along the bottom (the
/// glass's thickness) and a soft shadow lifting it off the content.
pub(crate) fn liquid<E: Styled>(e: E, t: &gpui_kit::component::Theme) -> E {
    let (white, black) = (hsla(0., 0., 1., 1.), hsla(0., 0., 0., 1.));
    let m = t.colors.muted;
    // Nearly opaque: without a blur, text behind clear glass collides with text on it.
    e.bg(linear_gradient(160., linear_color_stop(Hsla { l: (m.l + 0.08).min(1.), a: 0.93, ..m }, 0.), linear_color_stop(Hsla { a: 0.88, ..m }, 1.)))
        .border_1()
        .border_color(white.opacity(0.18))
        .shadow(vec![
            BoxShadow { color: white.opacity(0.32), offset: point(px(0.), px(1.)), blur_radius: px(0.), spread_radius: px(0.), inset: true },
            BoxShadow { color: black.opacity(0.22), offset: point(px(0.), px(-1.)), blur_radius: px(1.), spread_radius: px(0.), inset: true },
            BoxShadow { color: white.opacity(0.05), offset: point(px(0.), px(0.)), blur_radius: px(14.), spread_radius: px(-3.), inset: true },
            BoxShadow { color: black.opacity(0.36), offset: point(px(0.), px(8.)), blur_radius: px(24.), spread_radius: px(-6.), inset: false },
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
    kojiro_commons::io::dollar_math(md)
}

/// One-line preview of a message: markup characters dropped, whitespace collapsed.
pub(crate) fn plain(md: &str) -> String {
    md.split_whitespace().collect::<Vec<_>>().join(" ").replace(['*', '`', '$', '#', '\\', '{', '}'], "").chars().take(160).collect()
}

/// The kernel, connected (or started) when the window opens.
static LINK: std::sync::OnceLock<Link> = std::sync::OnceLock::new();

fn link() -> &'static Link {
    LINK.get().expect("kernel link is set before the window opens")
}

/// A request whose answer the UI doesn't wait for. One queue, so the kernel sees them in order.
fn tell(req: Req) {
    static TX: LazyLock<tokio::sync::mpsc::UnboundedSender<Req>> = LazyLock::new(|| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Req>();
        RT.spawn(async move {
            while let Some(r) = rx.recv().await {
                if let Err(e) = link().ask(r).await {
                    eprintln!("kernel: {e:#}");
                }
            }
        });
        tx
    });
    TX.send(req).ok();
}

/// A request the UI waits for (reads: a chat, the index, search). Errors are logged.
fn ask(req: Req) -> Option<Resp> {
    RT.block_on(link().ask(req)).inspect_err(|e| eprintln!("kernel: {e:#}")).ok()
}

/// The kernel's connection to the active provider's agent, as the UI drives it.
#[derive(Clone)]
pub(crate) struct Agent {
    /// Identity of the agent configuration (`Acp::key_for`).
    pub command: String,
}

impl Agent {
    pub fn set_mode(&self, id: String) {
        tell(Req::SetMode(id));
    }
    pub fn set_config(&self, id: String, v: serde_json::Value) {
        tell(Req::SetConfig(id, v));
    }
}

impl Kojiro {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Inline artifacts' "open live" button → the preview pane.
        let me = cx.entity().downgrade();
        artifact::set_opener(move |kind, code, cx| { me.update(cx, |v, cx| v.open_preview(kind, code, cx)).ok(); });
        let me = cx.entity().downgrade();
        artifact::set_changed(move |cx| {
            me.update(cx, |v, cx| {
                for r in &v.rows { r.text.update(cx, |_, cx| cx.notify()); }
                if let Some(l) = &v.live { l.text.update(cx, |_, cx| cx.notify()); }
                let n = v.rows.len();
                v.scroller.update(cx, |s, cx| { s.remeasure_items(0..n, cx); });
                cx.notify();
            }).ok();
        });
        let enter = Settings::load().layout.send_on_enter;
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 12).placeholder("Reply…").submit_on_enter(enter));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats"));
        let subs = vec![
            cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.decorate(window, cx);
                    this.mention_changed(cx);
                    let slash = input.read(cx).value().starts_with('/');
                    if slash || this.slash_open {
                        this.slash_open = slash;
                        this.slash_sel = 0;
                        cx.notify();
                    }
                }
                // Enter (when enabled) or ⌘Enter sends; with a half-typed `/command`, Enter takes
                // the highlighted one instead.
                if let InputEvent::PressEnter { shift: false, secondary } = ev
                    && (*secondary || this.set.layout.send_on_enter)
                    && !this.mention_key("enter", window, cx)
                    && !this.slash_key("enter", window, cx) {
                        this.send(window, cx);
                    }
            }),
            cx.subscribe(&search, |this, _, _: &InputEvent, cx| this.run_search(cx)),
        ];
        input.update(cx, |s, cx| s.focus(window, cx));
        let (side, side_sub) = sidebar::SideState::new(window, cx);
        let (files_view, files_sub) = files::FilesView::new(cx);
        let mut subs = subs;
        subs.push(side_sub);
        subs.push(files_sub);
        let chats = match ask(Req::List) {
            Some(Resp::Index(c)) => c,
            _ => vec![],
        };
        Self {
            set: Settings::load(),
            chats,
            loaded: Default::default(),
            pending: Default::default(),
            files_view,
            cite: true,
            doc_view: None,
            hits: Default::default(),
            sync_report: false,
            cur: None,
            rows: vec![],
            live: None,
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            input,
            search,
            files: vec![],
            reply: None,
            quote: None,
            branch: None,
            image: false,
            recording: None,
            transcribing: false,
            sidebar: true,
            tree: false,
            flash: None,
            found: None,
            reviewing: false,
            found_preview: None,
            effort: None,
            show_thought: true,
            open_thoughts: Default::default(),
            open_steps: Default::default(),
            open_step: Default::default(),
            step_text: Default::default(),
            ctx: None,
            preview: Default::default(),
            cmd_out: None,
            side_restore: None,
            side_tab: None,
            form: form::Form::detect(),
            // Phones open on the conversation (the list is a drawer), like the Claude app.
            screen: form::Screen::Chat,
            drawer: 0.,
            drawer_shown: 0.,
            drawer_settle: None,
            swipe_armed: false,
            swipe_base: 0.,
            swipe_vel: 0.,
            swipe_at: None,
            swipe: None,
            msg_hold: None,
            msg_presses: 0,
            settings_view: None,
            acp: None,
            slash_open: false,
            slash_sel: 0,
            mention_open: false,
            mention_sel: 0,
            menu_quote: None,
            composer_prev: Default::default(),
            decorating: false,
            acp_state: Default::default(),
            ctx_total: 0,
            usage: Default::default(),
            lightbox: None,
            back: vec![],
            fwd: vec![],
            nav_replay: false,
            tabs: vec![Tab::Draft],
            tab: 0,
            side,
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// Mirror the active provider's agent: the kernel connects it on `Agent` and then streams
    /// its state as `Event::Agent`.
    pub(super) fn ensure_acp(&mut self, cx: &mut Context<Self>) {
        let key = self.set.provider().and_then(crate::acp::Acp::key_for);
        if self.acp.as_ref().map(|a| &a.command) == key.as_ref() {
            return;
        }
        self.acp = key.map(|command| Agent { command });
        self.acp_state = Default::default();
        if self.acp.is_some() {
            cx.spawn(async move |this, cx| {
                let r = RT.spawn(async { link().ask(Req::Agent).await }).await;
                if let Ok(Ok(Resp::Agent(s))) = r {
                    this.update(cx, |v, cx| { v.acp_state = s; cx.notify() }).ok();
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// Applies what the kernel broadcasts, for as long as the window lives.
    fn listen(&mut self, cx: &mut Context<Self>) {
        let Ok(mut rx) = link().events() else { return };
        cx.spawn(async move |this, cx| loop {
            let Ok((back, ev)) = RT.spawn(async move { let ev = rx.recv().await; (rx, ev) }).await else { return };
            rx = back;
            let alive = match ev {
                Ok(ev) => this.update(cx, |v, cx| v.on_kernel(ev, cx)),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => this.update(cx, |v, cx| v.reload(cx)),
                Err(_) => return,
            };
            if alive.is_err() {
                return;
            }
        })
        .detach();
    }

    fn on_kernel(&mut self, ev: Event, cx: &mut Context<Self>) {
        match ev {
            Event::Changed(id) => {
                if let Some(n) = self.pending.get_mut(&id).filter(|n| **n > 0) {
                    *n -= 1; // our own save coming back
                    return;
                }
                let Some(Resp::Chat(Some(c))) = ask(Req::Get(id)) else { return };
                self.index_upsert(Meta::of(&c));
                if let Some(slot) = self.loaded.get_mut(&id) {
                    *slot = c;
                    if self.cur == Some(id) && self.live.as_ref().is_none_or(|l| l.chat != id) {
                        self.rebuild(cx);
                    }
                }
            }
            Event::Deleted(id) => {
                self.chats.retain(|c| c.id != id);
                self.loaded.remove(&id);
                if let Some(ix) = self.tabs.iter().position(|t| *t == Tab::Chat(id)) {
                    self.close_tab(ix, cx);
                }
            }
            Event::Synced { pulled, error } => {
                if pulled {
                    self.reload(cx);
                }
                let report = std::mem::take(&mut self.sync_report);
                match error {
                    Some(e) => self.flash(format!("Sync failed: {e}"), cx),
                    None if report => self.flash(if pulled { "Synced: pulled changes" } else { "Synced: up to date" }.into(), cx),
                    None => {}
                }
            }
            Event::Live { chat, ev } => {
                // A turn started elsewhere (the TUI, `kojiro chat`) on the chat shown here.
                if self.live.is_none() && self.cur == Some(chat) && !matches!(ev, Ev::Done(_)) {
                    let p = match ask(Req::Live(chat)) {
                        Some(Resp::Live(Some(p))) => p,
                        _ => Partial::default(),
                    };
                    self.start_live(chat, p, cx);
                }
                if self.live.as_ref().is_some_and(|l| l.chat == chat) {
                    self.on_event(ev, cx);
                }
            }
            Event::Output { ev, .. } => self.on_output(ev, cx),
            Event::Agent(s) => self.acp_state = s,
            Event::Found(_) => self.load_found(cx),
            Event::Distilled { chat, memories, notes, error } => {
                let title = self.chats.iter().find(|c| c.id == chat).map_or(String::new(), |c| c.title.clone());
                let msg = match error {
                    Some(e) => format!("Distiller: “{title}”: {e}"),
                    None => format!("Distilled “{title}”: {memories} memories, {notes} notes"),
                };
                self.flash(msg, cx);
            }
        }
        cx.notify();
    }

    /// The Search tab's query, run by the kernel in the background; a result for a query that
    /// has changed since is dropped.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        let q = self.search.read(cx).value().trim().to_string();
        if q == self.hits.0 {
            return;
        }
        self.hits = (q.clone(), vec![]);
        cx.notify();
        if q.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let query = q.clone();
            let r = RT.spawn(async move { link().ask(Req::Search { query, limit: 300 }).await }).await;
            if let Ok(Ok(Resp::Hits(h))) = r {
                this.update(cx, |v, cx| {
                    if v.hits.0 == q {
                        v.hits.1 = h;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Re-reads the index and every loaded chat (after a sync pulled changes, or missed events).
    fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(Resp::Index(c)) = ask(Req::List) {
            self.chats = c;
        }
        let ids: Vec<Uuid> = self.loaded.keys().copied().collect();
        for id in ids {
            match ask(Req::Get(id)) {
                Some(Resp::Chat(Some(c))) => drop(self.loaded.insert(id, c)),
                Some(Resp::Chat(None)) => drop(self.loaded.remove(&id)),
                _ => {}
            }
        }
        self.rebuild(cx);
    }

    fn index_upsert(&mut self, m: Meta) {
        self.chats.retain(|c| c.id != m.id);
        self.chats.push(m);
        self.chats.sort_by_key(|c| std::cmp::Reverse(c.updated));
    }

    /// Makes sure `id`'s messages are here (fetched from the kernel the first time).
    pub(super) fn load(&mut self, id: Uuid) -> Option<&mut Chat> {
        if !self.loaded.contains_key(&id)
            && let Some(Resp::Chat(Some(c))) = ask(Req::Get(id))
        {
            self.loaded.insert(id, c);
        }
        self.loaded.get_mut(&id)
    }

    /// Saves a chat through the kernel and records it in the index.
    fn save(&mut self, c: Chat) {
        *self.pending.entry(c.id).or_default() += 1;
        self.index_upsert(Meta::of(&c));
        self.loaded.insert(c.id, c.clone());
        tell(Req::Save(c));
    }

    /// Dev hook: `KOJIRO_OPEN=<title substring>` opens that chat at launch and previews its first
    /// HTML/SVG/Mermaid block (used for screenshot checks without driving the mouse).
    fn dev_open(&mut self, cx: &mut Context<Self>) {
        // `KOJIRO_DOC=<doc id>/<page>`: open that document page in the side pane.
        if let Ok(d) = std::env::var("KOJIRO_DOC")
            && let Some((doc, page)) = d.split_once('/').and_then(|(d, p)| Some((d.parse().ok()?, p.parse().ok()?)))
        {
            self.open_doc(doc, page, cx);
        }
        let Ok(q) = std::env::var("KOJIRO_OPEN") else { return };
        let Some(id) = self.chats.iter().find(|c| c.title.contains(&q)).map(|c| c.id) else { return };
        self.open(Some(id), cx);
        let Some(c) = self.loaded.get(&id).cloned() else { return };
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
        // `KOJIRO_OUTPUT=<file>`: that text as a finished command's output in the side pane.
        if let Ok(path) = std::env::var("KOJIRO_OUTPUT")
            && let Ok(raw) = std::fs::read_to_string(&path)
        {
            let view = cx.new(|cx| TextViewState::markdown(&raw, cx));
            let blocks = kojiro_commons::report::parse(&raw);
            self.cmd_out = Some(CmdOut { cmd: "/usage".into(), text: view, running: false, raw, blocks, show_raw: false });
            self.open_side(SideTab::Output);
        }
        // `KOJIRO_SIDE=tree`: show the conversation tree instead.
        if std::env::var("KOJIRO_SIDE").as_deref() == Ok("tree") {
            self.side_tab = Some(SideTab::Tree);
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
        self.screen = form::Screen::Chat;
        (self.drawer, self.drawer_shown, self.drawer_settle) = (0., 0., None);
        cx.notify();
    }

    /// Opens (`true`) or closes the phone's chat drawer.
    pub(super) fn set_drawer(&mut self, open: bool, cx: &mut Context<Self>) {
        self.settle_drawer(if open { 1. } else { 0. });
        cx.notify();
    }

    /// Lets go of the drawer at `vel` (widths per second): it springs to where it was heading.
    fn release_drawer(&mut self, open: bool, vel: f32, cx: &mut Context<Self>) {
        self.set_drawer(open, cx);
        if let Some(s) = self.drawer_settle.as_mut() {
            s.vel = vel;
        }
    }

    /// The drawer glides to `to` from wherever it's drawn (mid-swipe included), both ways.
    fn settle_drawer(&mut self, to: f32) {
        self.drawer = to;
        self.swipe = None;
        self.drawer_settle = (self.drawer_shown != to).then(|| Settle { from: self.drawer_shown, vel: 0., at: std::time::Instant::now() });
    }

    /// Where the drawer is this frame: the settle eased over 300 ms, asking for the next frame
    /// until it lands.
    fn drawer_now(&mut self, window: &mut Window) -> f32 {
        let f = match self.drawer_settle {
            Some(s) => match s.at_time(self.drawer, s.at.elapsed().as_secs_f32()) {
                Some(x) => {
                    window.request_animation_frame();
                    x
                }
                None => {
                    self.drawer_settle = None;
                    self.drawer
                }
            },
            None => self.drawer,
        };
        self.drawer_shown = f;
        f
    }

    /// A horizontal swipe drags the drawer: right opens, left closes; it settles when the
    /// gesture ends (past a third: open).
    /// Only a finger drags it: a pan starts with `Started`, and the momentum scroll that follows a
    /// fling (no `Started` of its own) would otherwise reopen or re-close it after it settled.
    fn on_swipe(&mut self, e: &ScrollEvent, width: f32, cx: &mut Context<Self>) {
        let ScrollDelta::Pixels(d) = e.delta else { return };
        let (dx, dy) = (f32::from(d.x), f32::from(d.y));
        match e.touch_phase {
            TouchPhase::Started => (self.swipe_armed, self.swipe) = (true, None),
            _ if !self.swipe_armed => return,
            _ => {}
        }
        let ended = matches!(e.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
        if ended {
            self.swipe_armed = false;
        }
        if self.swipe.is_none() && (ended || dx.abs() < dy.abs() * 1.5 || dx.abs() < 2.) {
            return; // vertical: the thread's scroll
        }
        let panel = width * 0.86;
        let now = std::time::Instant::now();
        if self.swipe.is_none() {
            // Where the drawer was when the finger took it (mid-glide included).
            (self.swipe_base, self.drawer_settle, self.swipe_vel, self.swipe_at) = (self.drawer_shown, None, 0., Some(now));
        }
        if !ended && let Some(last) = self.swipe_at {
            let dt = now.duration_since(last).as_secs_f32().max(1. / 240.);
            self.swipe_vel = 0.6 * (dx / panel / dt) + 0.4 * self.swipe_vel;
            self.swipe_at = Some(now);
        }
        let acc = self.swipe.unwrap_or(0.) + dx;
        self.swipe = Some(acc);
        let frac = (self.swipe_base + acc / panel).clamp(0., 1.);
        if ended {
            // Where the throw would carry it (UIScrollView's projection, normal deceleration)
            // decides the side; the spring then starts at the finger's speed.
            let vel = self.swipe_vel;
            let open = frac + vel * 0.998 / (1. - 0.998) / 1000. > 0.5;
            self.drawer_shown = frac;
            self.release_drawer(open, vel, cx);
        } else {
            self.drawer = frac;
            self.drawer_settle = None;
            cx.notify();
        }
    }

    /// Phone back navigation: side/settings → chat → list.
    pub(super) fn back(&mut self, cx: &mut Context<Self>) {
        match self.screen {
            form::Screen::Side | form::Screen::Settings => self.screen = form::Screen::Chat,
            // From the conversation, back is the chat list.
            _ => return self.set_drawer(true, cx),
        }
        self.settings_view = None;
        cx.notify();
    }

    fn chat(&self) -> Option<&Chat> {
        self.loaded.get(&self.cur?)
    }

    /// Mutate a chat, save it through the kernel, keep recents sorted.
    fn update<R>(&mut self, id: Uuid, f: impl FnOnce(&mut Chat) -> R) -> Option<R> {
        let mut c = self.load(id)?.clone();
        let r = f(&mut c);
        self.save(c);
        Some(r)
    }

    fn current(&mut self) -> Uuid {
        if let Some(id) = self.cur {
            return id;
        }
        let c = Chat::new();
        let id = c.id;
        self.chats.insert(0, Meta::of(&c));
        self.loaded.insert(id, c);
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
        self.settle_drawer(0.); // picking a chat closes the list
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
            .map(|msg| {
                let cuts = if msg.role == Role::Assistant { cuts_of(&msg.text, &msg.steps) } else { vec![] };
                let segs = if cuts.is_empty() { vec![] } else { pieces(&msg.text, &cuts).into_iter().map(|p| cx.new(|cx| TextViewState::markdown(&tex(p), cx))).collect() };
                Row { text: cx.new(|cx| TextViewState::markdown(&tex(&msg.text), cx)), msg, segs, cuts }
            })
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
        // kojiro's own `/diff [path]`: the working folder's changes, highlighted, in the side pane.
        if let Some(arg) = text.strip_prefix("/diff").filter(|r| r.is_empty() || r.starts_with(' ')) {
            return self.show_diff(arg.trim(), cx);
        }
        // Agent slash commands are control messages: their output goes to the side pane.
        if text.starts_with('/') && self.files.is_empty() && self.acp.is_some() {
            return self.run_command(text, cx);
        }
        let (files, reply) = (std::mem::take(&mut self.files), self.reply.take());
        let text = match self.quote.take().filter(|_| reply.is_some()) {
            Some(q) => format!("{}\n\n{text}", q.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")),
            None => text,
        };
        self.branch = None; // the new message makes the branch real
        let id = self.current();
        self.update(id, |c| {
            if c.msgs.is_empty() {
                c.title = crate::store::Ref::plain(text.lines().next().unwrap_or_default()).chars().take(60).collect();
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
        if self.chat().is_none() {
            return;
        }
        self.ensure_acp(cx);
        // The kernel runs the turn (it finishes even if the window closes); `Event::Live` streams it.
        tell(Req::Turn { chat: id, image: self.image, effort: self.effort.map(Into::into), provider: None, cite: self.cite });
        self.start_live(id, Partial::default(), cx);
    }

    /// Shows a turn of `chat` streaming, starting from what it produced so far.
    fn start_live(&mut self, chat: Uuid, p: Partial, cx: &mut Context<Self>) {
        // Picked up mid-turn: the text so far in pieces where its steps were issued.
        let cuts = cuts_of(&p.text, &p.steps);
        let mut parts: Vec<String> = pieces(&p.text, &cuts).into_iter().map(String::from).collect();
        let tail = parts.pop().unwrap_or_default();
        let frozen = parts.iter().map(|x| cx.new(|cx| TextViewState::markdown(&tex(x), cx))).collect();
        let seg_start = cuts.last().copied().unwrap_or(0);
        let text = cx.new(|cx| TextViewState::markdown(&tex(&tail), cx));
        self.live = Some(Live { chat, text, buf: p.text, files: vec![], thought: p.thought, steps: p.steps, plan: p.plan, refs: p.refs, frozen, cuts, seg_start, started: std::time::Instant::now() });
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
        cx.notify();
    }

    fn on_event(&mut self, ev: Ev, cx: &mut Context<Self>) {
        if let Ev::Usage { used, size, cost } = ev {
            if let Some(chat) = self.live.as_ref().map(|l| l.chat) {
                let u = self.usage.entry(chat).or_insert(context::Usage { used, size, cost: None, turn: None, total: Default::default(), turns: 0 });
                (u.used, u.size, u.cost) = (used, size, cost);
                self.refresh_context(cx);
                cx.notify();
            }
            return;
        }
        if let Ev::Tokens(k) = ev {
            if let Some(chat) = self.live.as_ref().map(|l| l.chat) {
                let u = self.usage.entry(chat).or_insert(context::Usage { used: 0, size: 0, cost: None, turn: None, total: Default::default(), turns: 0 });
                u.turn = Some(k);
                u.total += k;
                u.turns += 1;
                self.refresh_context(cx);
                cx.notify();
            }
            return;
        }
        let Some(live) = self.live.as_mut() else { return };
        match ev {
            Ev::Usage { .. } | Ev::Tokens(_) => {}
            Ev::Delta(t) => {
                // Backslash delimiters can straddle chunks: re-normalise the buffer only when one may be involved.
                let full = t.contains('\\') || live.buf.ends_with('\\');
                live.buf.push_str(&t);
                let buf = live.buf[live.seg_start..].to_string();
                live.text.update(cx, |s, cx| if full { s.set_text(&tex(&buf), cx) } else { s.push_str(&t, cx) });
                let n = self.rows.len();
                self.scroller.update(cx, |s, cx| { s.remeasure_items(n..n + 1, cx); });
            }
            Ev::File(f) => live.files.push(f),
            Ev::Thought(t) => live.thought.push_str(&t),
            Ev::Step(s) => {
                // A new step after some text: that text is a finished piece; what follows streams
                // into a new one, below the step.
                let at = live.buf.len();
                if !live.steps.iter().any(|x| x.id == s.id) && at > live.seg_start {
                    let fresh = cx.new(|cx| TextViewState::markdown("", cx));
                    live.frozen.push(std::mem::replace(&mut live.text, fresh));
                    live.cuts.push(at);
                    live.seg_start = at;
                }
                crate::store::Step::upsert_at(&mut live.steps, s, at)
            }
            Ev::Plan(p) => live.plan = p,
            Ev::Refs(r) => live.refs = r,
            Ev::Done(r) => {
                // The kernel appends the reply (with any error) and saves it; its `Changed` follows.
                let Live { chat, mut buf, files, .. } = self.live.take().expect("live");
                if let Err(e) = r {
                    buf += &format!("\n\n> **Error:** {e:#}");
                }
                if let Some(Resp::Chat(Some(c))) = ask(Req::Get(chat)) {
                    self.index_upsert(Meta::of(&c));
                    self.loaded.insert(chat, c);
                } else if let Some(c) = self.loaded.get_mut(&chat) {
                    c.push(c.head, Role::Assistant, buf, files, None); // kernel unreachable: show it anyway
                }
                self.rebuild(cx);
            }
        }
        cx.notify();
    }

    /// The mic: starts recording; pressed again, sends the clip to be transcribed and puts the
    /// text in the box (after what is typed).
    /// Hides or shows the prompt bar (remembered); shown again, it takes the focus.
    fn toggle_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut s = self.set.clone();
        s.layout.hide_composer = !s.layout.hide_composer;
        let shown = !s.layout.hide_composer;
        self.settings_changed(s, cx);
        if shown {
            self.focus_composer(window, cx);
        }
    }

    /// Whether the mic records voice messages (the agent takes audio) rather than dictating.
    fn voice_messages(&self) -> bool {
        self.acp.is_some() && self.set.provider().is_some_and(|p| p.backend.is_acp()) && self.acp_state.audio
    }

    fn toggle_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.transcribing {
            return;
        }
        let Some(rec) = self.recording.take() else {
            match dictate::Recorder::start() {
                Ok(r) => {
                    self.recording = Some(r);
                    // Tick the elapsed time while it records.
                    cx.spawn(async move |this, cx| {
                        loop {
                            cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                            let going = this.update(cx, |v, cx| {
                                cx.notify();
                                v.recording.is_some()
                            });
                            if !going.unwrap_or(false) {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                Err(e) => self.flash(format!("{e:#}"), cx),
            }
            return cx.notify();
        };
        let Some(wav) = rec.finish() else {
            self.flash("Too short to transcribe".into(), cx);
            return cx.notify();
        };
        // An agent that takes audio (ACP `promptCapabilities.audio`) gets the recording itself, as a
        // voice message; its transcript still becomes the text (search and the distiller read it).
        if self.voice_messages() {
            match Attachment::from_bytes("Voice message.wav", "audio/wav", &wav) {
                Ok(a) => self.files.push(a),
                Err(e) => self.flash(format!("{e:#}"), cx),
            }
        }
        self.transcribing = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let r = dictate::transcribe(wav).await;
            this.update_in(cx, |v, window, cx| {
                v.transcribing = false;
                match r {
                    Ok(text) if !text.trim().is_empty() => v.input.update(cx, |s, cx| {
                        let cur = s.value().to_string();
                        let joined = if cur.trim().is_empty() { text.trim().to_string() } else { format!("{} {}", cur.trim_end(), text.trim()) };
                        s.set_value(joined, window, cx);
                        s.focus(window, cx);
                    }),
                    Ok(_) => v.flash("Heard nothing".into(), cx),
                    Err(e) => v.flash(format!("{e:#}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What an agent did for a reply: its plan, then its steps (an icon for the kind, the title,
    /// the status); a step opens to its input and output. Saved replies start folded to one line.
    /// `row`: the message it belongs to (re-measured when a step opens); `key`: the group's own id.
    fn steps_view(&self, row: Uuid, key: Uuid, steps: &[crate::store::Step], plan: &[crate::store::PlanItem], live: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let open = live || self.open_steps.contains(&key);
        let failed = steps.iter().filter(|s| s.status == "failed").count();
        let icon = |kind: &str| sf(match kind {
            "execute" => "terminal",
            "read" => "doc.text",
            "edit" => "pencil",
            "delete" => "trash",
            "move" => "arrow.right",
            "search" => "magnifyingglass",
            "think" => "brain",
            "fetch" => "globe",
            "agent" => "person.2",
            _ => "gearshape",
        });
        let remeasure = move |v: &mut Self, cx: &mut Context<Self>| {
            if let Some(ix) = v.rows.iter().position(|r| r.msg.id == row) {
                v.scroller.update(cx, |s, cx| s.remeasure_items(ix..ix + 1, cx));
            }
            cx.notify();
        };
        let header = (!live).then(|| {
            h_flex().id(SharedString::from(format!("steps-{key}"))).gap_1().items_center().cursor_pointer().text_size(px(12.)).text_color(t.colors.muted_foreground)
                .child(Icon::new(if open { sf("chevron.down") } else { sf("chevron.right") }).with_size(px(15.)))
                .child(format!("{} step{}{}", steps.len(), if steps.len() == 1 { "" } else { "s" }, if failed > 0 { format!(" · {failed} failed") } else { String::new() }))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if !v.open_steps.remove(&key) {
                        v.open_steps.insert(key);
                    }
                    remeasure(v, cx)
                }))
        });
        let plan_rows = plan.iter().map(|p| {
            let (mark, color) = match p.status.as_str() {
                "completed" => ("☑", t.colors.success),
                "in_progress" => ("◐", t.colors.primary),
                _ => ("☐", t.colors.muted_foreground),
            };
            h_flex().gap_2().text_size(px(12.)).child(div().text_color(color).child(mark)).child(div().text_color(t.colors.foreground.opacity(0.8)).child(p.text.clone()))
        });
        let step_rows = steps.iter().map(|s| {
            let k = format!("{key}:{}", s.id);
            let expanded = self.open_step.contains(&k);
            let (status_icon, color) = match s.status.as_str() {
                "completed" => ("checkmark", t.colors.success),
                "failed" => ("xmark", t.colors.danger),
                _ => ("ellipsis", t.colors.primary),
            };
            let block = |label: &'static str, text: &Entity<TextViewState>| {
                v_flex().gap_0p5().child(div().text_size(px(10.5)).text_color(t.colors.muted_foreground).child(label))
                    .child(div().text_size(px(11.5)).max_h(px(320.)).overflow_hidden().child(TextView::new(text).selectable(true)))
            };
            // Highlighted as fenced code, built when the step opens (and again as a live one grows).
            let texts = expanded.then(|| {
                let (input, output) = s.fenced();
                let mut cache = self.step_text.borrow_mut();
                let fresh = |md: &str, cx: &mut Context<Self>| cx.new(|cx| TextViewState::markdown(md, cx));
                let e = cache.entry(k.clone()).or_insert_with(|| (fresh(&input, cx), fresh(&output, cx)));
                if live {
                    e.0.update(cx, |st, cx| st.set_text(&input, cx));
                    e.1.update(cx, |st, cx| st.set_text(&output, cx));
                }
                e.clone()
            });
            let k2 = k.clone();
            v_flex()
                .child(
                    h_flex().id(SharedString::from(format!("step-{k}"))).gap_2().items_center().py(px(3.)).cursor_pointer().text_size(px(12.5))
                        .child(Icon::new(icon(&s.kind)).with_size(px(14.)).text_color(t.colors.muted_foreground))
                        .child(div().flex_1().min_w_0().truncate().text_color(t.colors.foreground.opacity(0.85)).child(s.title.clone()))
                        .child(Icon::new(sf(status_icon)).with_size(px(12.)).text_color(color))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if !v.open_step.remove(&k2) {
                                v.open_step.insert(k2.clone());
                            }
                            remeasure(v, cx)
                        })),
                )
                .when(expanded, |d| {
                    d.child(v_flex().pl(px(22.)).pb_1().gap_1()
                        .when(!s.path.is_empty(), |d| d.child(div().text_size(px(11.)).text_color(t.colors.muted_foreground).child(s.path.clone())))
                        .when_some(texts.clone().filter(|_| !s.input.trim().is_empty()), |d, (i, _)| d.child(block("Input", &i)))
                        .when_some(texts.clone().filter(|_| !s.output.trim().is_empty()), |d, (_, o)| d.child(block("Output", &o))))
                })
        });
        v_flex()
            .gap_0p5()
            .children(header)
            .when(open, |d| {
                d.child(v_flex().pl(px(if live { 0. } else { 8. })).ml(px(if live { 0. } else { 5. })).when(!live, |d| d.border_l_1().border_color(t.colors.border)).gap_0p5()
                    .children(plan_rows)
                    .children(step_rows))
            })
            .into_any_element()
    }

    /// Phone: a press held on a message opens its menu (a move first means a scroll).
    fn press_msg(&mut self, id: Uuid, user: bool, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.msg_presses += 1;
        let press = self.msg_presses;
        self.msg_hold = Some((id, at, press));
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(450)).await;
            this.update_in(cx, |v, window, cx| {
                if v.msg_hold.take_if(|h| h.2 == press).is_some() {
                    v.show_msg_menu(id, user, at, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The text selected in message `id` (its Markdown when the selection maps back to it).
    fn selection_in(&self, id: Uuid, window: &mut Window, cx: &mut App) -> Option<String> {
        let source = self.rows.iter().find(|r| r.msg.id == id).and_then(|r| {
            let range = r.text.read(cx).selected_source_range()?;
            Some(tex(&r.msg.text).get(range)?.trim().to_string())
        });
        Some(source.unwrap_or_else(|| gpui_kit::base::TextSelection::selected_text(window, cx).trim().to_string())).filter(|q| !q.is_empty())
    }

    /// A message's native menu (right click, or a long press on touch). Reply quotes what was
    /// selected when the menu opened.
    fn show_msg_menu(&mut self, id: Uuid, user: bool, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::native_menu::NativeMenu;
        self.menu_quote = self.selection_in(id, window, cx);
        let a = |op: &str| -> Box<dyn Action> { Box::new(MsgMenu { msg: id.to_string().into(), op: op.to_string().into() }) };
        window.focus(&self.focus, cx);
        let mut m = NativeMenu::new();
        if self.menu_quote.is_some() {
            m = m.menu("Reply to selection", a("reply")).menu("Copy selection", a("copy-sel")).separator();
        } else {
            m = m.menu("Reply", a("reply"));
        }
        m.menu("Copy message", a("copy"))
            .menu(if user { "Edit as a new branch" } else { "Retry as a new branch" }, a(if user { "edit" } else { "retry" }))
            .separator()
            .menu("Branch from here", a("branch"))
            .menu("Fork into a new chat", a("fork"))
            .show(at, window, cx);
    }

    fn on_msg_menu(&mut self, a: &MsgMenu, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(id) = a.msg.parse::<Uuid>() else { return };
        let Some(m) = self.chat().and_then(|c| c.get(id)).cloned() else { return };
        match a.op.as_ref() {
            "copy" => cx.write_to_clipboard(ClipboardItem::new_string(m.text.clone())),
            "copy-sel" => {
                if let Some(q) = self.menu_quote.clone() {
                    cx.write_to_clipboard(ClipboardItem::new_string(q));
                }
            }
            "reply" => {
                (self.reply, self.quote) = (Some(id), self.menu_quote.take());
                self.focus_composer(window, cx);
            }
            "edit" => {
                let t = m.text.clone();
                self.input.update(cx, |s, cx| s.set_value(t, window, cx));
                self.focus_composer(window, cx);
                self.update(self.cur.unwrap_or_default(), |c| c.head = m.parent);
                self.rebuild(cx);
            }
            "retry" => {
                self.update(self.cur.unwrap_or_default(), |c| c.head = m.parent);
                self.rebuild(cx);
                self.generate(cx);
            }
            "branch" => self.branch_here(id, window, cx),
            "fork" => self.fork(id, cx),
            _ => {}
        }
        cx.notify();
    }

    fn run_command(&mut self, text: String, cx: &mut Context<Self>) {
        if self.acp.is_none() {
            return;
        }
        let chat = self.cur.unwrap_or_else(Uuid::new_v4);
        tell(Req::Command { chat, text: text.clone() });
        let view = cx.new(|cx| TextViewState::markdown("", cx));
        self.cmd_out = Some(CmdOut { cmd: text, text: view, running: true, raw: String::new(), blocks: vec![], show_raw: false });
        self.preview.html = None; // the command panel takes the side pane
        self.open_side(SideTab::Output);
        if self.form == form::Form::Phone {
            self.screen = form::Screen::Side;
        }
        cx.notify();
    }

    /// `/diff`: git's view of the chat's working folder (else the agent's, else `arg`).
    fn show_diff(&mut self, arg: &str, cx: &mut Context<Self>) {
        let dir = if !arg.is_empty() {
            Some(std::path::PathBuf::from(arg))
        } else {
            self.chat().and_then(|c| c.cwd.clone()).map(std::path::PathBuf::from).or_else(|| {
                self.set.provider().and_then(|p| match &p.backend {
                    crate::store::Backend::Acp { cwd, sandbox, .. } => Some(crate::acp::work_dir(&p.name, cwd.as_deref(), *sandbox)),
                    _ => None,
                })
            })
        };
        let md = match dir.map(|d| kojiro_commons::git::diff(&d)) {
            Some(Ok(md)) => md,
            Some(Err(e)) => format!("**Error:** {e:#}"),
            None => "No working folder: set one from the chat menu (Working folder…), or `/diff <path>`.".into(),
        };
        let view = cx.new(|cx| TextViewState::markdown(&md, cx));
        // Not parsed into blocks: a diff reads best as the highlighted code it is.
        self.cmd_out = Some(CmdOut { cmd: "/diff".into(), text: view, running: false, raw: md, blocks: vec![], show_raw: false });
        self.preview.html = None;
        self.open_side(SideTab::Output);
        if self.form == form::Form::Phone {
            self.screen = form::Screen::Side;
        }
        cx.notify();
    }

    /// A slash command's output (`Event::Output`) into the side pane.
    fn on_output(&mut self, ev: Ev, cx: &mut Context<Self>) {
        let Some(c) = &mut self.cmd_out else { return };
        match ev {
            Ev::Delta(d) => {
                c.raw.push_str(&d);
                c.text.update(cx, |s, cx| s.push_str(&d, cx));
            }
            Ev::Step(s) if matches!(s.status.as_str(), "completed" | "failed") => c.text.update(cx, |t, cx| t.push_str(&format!("\n`{} {}`\n", if s.status == "failed" { "✗" } else { "✓" }, s.title), cx)),
            Ev::Done(r) => {
                if let Err(e) = r {
                    c.text.update(cx, |s, cx| s.push_str(&format!("\n\n**Error:** {e:#}"), cx));
                }
                c.running = false;
                c.blocks = kojiro_commons::report::parse(&c.raw);
                cx.notify();
            }
            _ => {}
        }
    }

    /// Title strip: `Folder › Title` (SiYuan-style breadcrumb).
    fn breadcrumb(&self, title: String, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let folder = self.chat().and_then(|c| c.folder.clone());
        h_flex().min_w_0().gap_1().items_center()
            .children(folder.map(|f| {
                let f2 = f.clone();
                h_flex().id("crumb-folder").gap_1().items_center().flex_none().cursor_pointer().hover(|s| s.text_color(t.colors.foreground))
                    .child(sf("folder").with_size(px(13.)))
                    .child(f)
                    .child(div().text_color(t.colors.border).child("›"))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        // Reveal: show the sidebar with the folder unfolded.
                        v.sidebar = true;
                        if v.side.collapsed.remove(&f2) {
                            let mut s = v.set.clone();
                            s.collapsed = v.side.collapsed.iter().cloned().collect();
                            v.settings_changed(s, cx);
                        }
                        cx.notify();
                    }))
            }))
            .child({
                let title = div().id("crumb-title").min_w_0().truncate().text_color(t.colors.foreground.opacity(0.85)).child(title);
                // A harness conversation: its session file on hover.
                match self.chat().and_then(|c| c.source.clone()) {
                    Some(src) => {
                        let src = SharedString::from(src);
                        title.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(src.clone()).build(w, cx)).into_any_element()
                    }
                    None => title.into_any_element(),
                }
            })
            .into_any_element()
    }

    /// Outline of the current branch: your prompts, with the headings of each reply under them.
    fn outline(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let mut items: Vec<(usize, bool, String)> = vec![];
        for (i, r) in self.rows.iter().enumerate() {
            if r.msg.role == Role::User {
                items.push((i, false, plain(&r.msg.text).lines().next().unwrap_or_default().chars().take(90).collect()));
            } else {
                let mut fence = false;
                for l in r.msg.text.lines() {
                    if l.trim_start().starts_with("```") { fence = !fence; }
                    if !fence && let Some(h) = l.strip_prefix('#') {
                        items.push((i, true, h.trim_start_matches('#').trim().to_string()));
                    }
                }
            }
        }
        div().id("outline").size_full().overflow_y_scroll().py_1().text_size(px(12.5)).children(items.into_iter().enumerate().map(|(n, (i, sub, label))| {
            h_flex().id(("ol", n)).mx_1().px_2().py(px(3.)).gap_1p5().rounded_md().cursor_pointer()
                .when(sub, |d| d.pl(px(22.)).text_color(t.colors.muted_foreground))
                .hover(|s| s.bg(t.colors.sidebar_accent))
                .child(sf(if sub { "number" } else { "text.bubble" }).with_size(px(12.)).text_color(t.colors.muted_foreground))
                .child(div().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |v, _, _, cx| { v.scroller.update(cx, |s, cx| { s.scroll_to_item(i, cx); }); }))
        })).into_any_element()
    }

    /// Views the right panel can show right now, in switcher order.
    fn side_views(&self) -> Vec<SideTab> {
        let mut v = vec![SideTab::Tree];
        if !self.rows.is_empty() { v.push(SideTab::Outline) }
        if self.preview.html.is_some() { v.push(SideTab::Preview) }
        if self.cmd_out.is_some() { v.push(SideTab::Output) }
        if self.reviewing && self.found.is_some() { v.push(SideTab::Found) }
        if self.doc_view.is_some() { v.push(SideTab::Doc) }
        v.push(SideTab::Files);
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
                        .when(!c.running && !c.blocks.is_empty(), |d| d.child(Button::new("cmd-raw").ghost().small().label(if c.show_raw { "Structured" } else { "Raw" })
                            .on_click(cx.listener(|v, _, _, cx| { if let Some(c) = v.cmd_out.as_mut() { c.show_raw = !c.show_raw; } cx.notify() }))))
                        .child(Button::new("cmd-close").ghost().with_size(px(22.)).icon(sf("xmark")).on_click(cx.listener(|v, _, _, cx| { v.cmd_out = None; v.close_side(cx) }))),
                )
                .child(div().id("cmd-body").flex_1().min_h_0().overflow_y_scroll().p_3().border_t_1().border_color(t.colors.border)
                    .text_size(px(13.)).child(if c.running || c.blocks.is_empty() || c.show_raw {
                        TextView::new(&c.text).selectable(true).into_any_element()
                    } else {
                        report_view(&c.blocks, cx)
                    }))
                .into_any_element(),
        )
    }

    /// Stop the running turn; the kernel keeps what has streamed so far.
    fn stop(&mut self) {
        if let Some(l) = &self.live {
            tell(Req::Cancel(l.chat));
        }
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
        self.focus_composer(window, cx);
    }

    /// Focuses the composer once the current event is over: a native menu hands focus back to
    /// what had it when it closes, after its action ran, which would take it from the composer.
    fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(60)).await;
            this.update_in(cx, |v, window, cx| v.input.update(cx, |s, cx| s.focus(window, cx))).ok();
        })
        .detach();
    }

    fn abandon_branch(&mut self, cx: &mut Context<Self>) {
        if let Some((id, old)) = self.branch.take() {
            self.update(id, |c| c.head = old);
            self.rebuild(cx);
        }
    }

    fn fork(&mut self, at: Uuid, cx: &mut Context<Self>) {
        let Some(f) = self.chat().map(|c| c.fork(at)) else { return };
        let id = f.id;
        self.save(f);
        self.open(Some(id), cx);
    }

    /// Asks before deleting, naming the chat (or how many). Deleting is the dialog's Delete button.
    pub(super) fn confirm_delete(&mut self, ids: Vec<Uuid>, window: &mut Window, cx: &mut Context<Self>) {
        let title = match ids.as_slice() {
            [] => return,
            [id] => format!("Delete “{}”?", self.chats.iter().find(|c| c.id == *id).map_or("this chat", |c| c.title.as_str())),
            _ => format!("Delete {} chats?", ids.len()),
        };
        let e = cx.entity();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (e, ids) = (e.clone(), ids.clone());
            a.title(title.clone())
                .description("This can't be undone. A Claude Code or octomind session stays on disk and isn't imported again.")
                .confirm()
                .ok_text("Delete")
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    e.update(cx, |v, cx| {
                        if ids.len() > 1 {
                            v.side.selected = ids.clone();
                            v.batch(sidebar::Batch::Delete, cx);
                        } else {
                            ids.iter().for_each(|id| v.delete(*id, cx));
                        }
                    });
                    true
                })
        });
    }

    pub(super) fn delete(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.chats.retain(|c| c.id != id);
        self.loaded.remove(&id);
        tell(Req::Delete(id));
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
            Cmd::Files => {
                self.files_view.refresh(true, cx);
                self.side_tab = Some(SideTab::Files);
                if self.form == form::Form::Phone {
                    self.screen = form::Screen::Side;
                } else {
                    self.tree = true;
                }
            }
            Cmd::Dictate => return self.toggle_dictation(window, cx),
            Cmd::ToggleComposer => return self.toggle_composer(window, cx),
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
                    self.confirm_delete(vec![id], window, cx)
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
            ("Files: knowledge folders, and what gets read".into(), x(sf("books.vertical")), "", Cmd::Files),
            ("Dictate".into(), x(sf("mic")), "⌥⌘D", Cmd::Dictate),
            (if self.set.layout.hide_composer { "Show prompt bar" } else { "Hide prompt bar" }.into(), x(sf("text.cursor")), "⌥⌘P", Cmd::ToggleComposer),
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
                .child(tv.selectable(true).plugin(math::Inline).plugin(math::Block).plugin(artifact::Artifacts).on_link_click(doc::on_link(me.clone())).code_block_actions(move |block, _, _| {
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
            // Steps where they were issued: before any text, then after each finished piece.
            let group = |at: usize| -> Vec<crate::store::Step> { l.steps.iter().filter(|s| s.at == at).cloned().collect() };
            let pre = group(0);
            let steps = (!pre.is_empty() || !l.plan.is_empty()).then(|| self.steps_view(l.chat, l.chat, &pre, &l.plan, true, cx));
            let mid: Vec<AnyElement> = l.frozen.iter().zip(&l.cuts).enumerate().flat_map(|(k, (seg, &cut))| {
                let g = group(cut);
                let mut v = vec![prose(TextView::new(seg)).into_any_element()];
                if !g.is_empty() {
                    v.push(self.steps_view(l.chat, Uuid::new_v5(&l.chat, &k.to_le_bytes()), &g, &[], true, cx));
                }
                v
            }).collect();
            let tail_empty = l.buf.len() <= l.seg_start;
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
                .children((!l.refs.is_empty()).then(|| refs_view(l.chat, &l.refs, cx)))
                .children(steps)
                .children(mid)
                .when(!tail_empty, |d| d.child(prose(TextView::new(&l.text).stream_fade(true))))
                .into_any_element();
        };
        let m = &row.msg;
        let (id, parent, user, e) = (m.id, m.parent, m.role == Role::User, cx.entity());
        let quote = m.reply_to.and_then(|r| self.chat()?.get(r)).map(|q| plain(&q.text));
        let sib = self.chat().map(|c| c.siblings(m)).unwrap_or_default();
        let pos = sib.iter().position(|s| *s == id).unwrap_or(0);
        let btn = |key: &'static str, icon: Icon, tip: &'static str| {
            Button::new(SharedString::from(format!("{key}-{id}"))).ghost().with_size(px(24.)).icon(icon).tooltip(tip)
        };
        let text = m.text.clone();
        let touch = self.form.touch();
        let phone_ui = self.form == form::Form::Phone;
        // Branch switcher: inline under the message, only when there are siblings.
        let switcher = (sib.len() > 1).then(|| {
            h_flex().gap_0p5().items_center().text_xs().text_color(theme.colors.muted_foreground)
                .child(btn("prev", sf("chevron.left"), "Previous branch").on_click(cx.listener(move |v, _, _, cx| { v.update(v.cur.unwrap_or_default(), |c| c.switch(id, -1)); v.rebuild(cx) })))
                .child(div().font_family(theme.mono_font_family.clone()).child(format!("{}/{}", pos + 1, sib.len())))
                .child(btn("next", sf("chevron.right"), "Next branch").on_click(cx.listener(move |v, _, _, cx| { v.update(v.cur.unwrap_or_default(), |c| c.switch(id, 1)); v.rebuild(cx) })))
        });
        // Actions: a compact glass toolbar at the top-right, shown on hover (always on touch).
        let plain_text = plain(&text);
        let toolbar = h_flex().gap_0p5().items_center().px_1().py(px(2.)).text_xs().text_color(theme.colors.muted_foreground)
            .keep_text_selection("keep-selection")
            .when(self.set.layout.timestamps, |d| d.child(div().px_1().child(ago(m.created))))
            .child(btn("copy", sf("doc.on.doc"), "Copy Markdown").on_click({ let t = text.clone(); move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(t.clone())) }))
            // Select to reply: the toolbar keeps the window's text selection when pressed (any
            // other press clears it), so Reply finds it: the message's Markdown when the selection
            // maps back to it, else the selected text.
            .child(btn("reply", sf("arrowshape.turn.up.left"), "Reply (quotes the selection, if any)").on_click(cx.listener(move |v, _, window, cx| {
                v.quote = v.selection_in(id, window, cx);
                v.reply = Some(id);
                v.input.update(cx, |s, cx| s.focus(window, cx));
                cx.notify()
            })))
            .child(if user {
                btn("edit", sf("pencil"), "Edit (new branch)").on_click(cx.listener(move |v, _, window, cx| {
                    let t = text.clone();
                    v.input.update(cx, |s, cx| s.set_value(t, window, cx));
                    v.update(v.cur.unwrap_or_default(), |c| c.head = parent);
                    v.rebuild(cx);
                }))
            } else {
                btn("retry", sf("arrow.clockwise"), "Retry (new branch)").on_click(cx.listener(move |v, _, _, cx| {
                    v.update(v.cur.unwrap_or_default(), |c| c.head = parent);
                    v.rebuild(cx);
                    v.generate(cx);
                }))
            })
            .child(btn("branch", sf("arrow.triangle.branch"), "Branch from here").on_click(cx.listener(move |v, _, w, cx| v.branch_here(id, w, cx))))
            .child(btn("more", sf("ellipsis"), "More").dropdown_menu(move |m, _, _| {
                let (a, p) = (e.clone(), plain_text.clone());
                m.item(PopupMenuItem::new("Fork into new chat").icon(sf("plus.square.on.square")).on_click(move |_, _, cx| a.update(cx, |v, cx| v.fork(id, cx))))
                    .item(PopupMenuItem::new("Copy as plain text").icon(sf("doc.on.doc")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(p.clone()))))
            }));
        // Its own row under the message (always laid out, shown on hover): it never covers the
        // text, and showing it doesn't change the row's measured height.
        let toolbar = if phone_ui {
            // Phone: no toolbar under each message; a long press opens its menu.
            div().into_any_element()
        } else if touch {
            div().opacity(0.6).child(toolbar).into_any_element()
        } else {
            div().h(px(28.)).invisible().group_hover("msg", |s| s.visible()).child(toolbar).into_any_element()
        };
        // A saved reply's reasoning: collapsed, a click opens it (and re-measures this row).
        let thought = (!user && !m.thought.trim().is_empty()).then(|| {
            let open = self.open_thoughts.contains(&id);
            v_flex().gap_1().pb_1()
                .child(
                    h_flex().id(SharedString::from(format!("thought-{id}"))).gap_1().items_center().cursor_pointer().text_size(px(12.)).text_color(theme.colors.muted_foreground)
                        .child(Icon::new(if open { sf("chevron.down") } else { sf("chevron.right") }).with_size(px(15.)))
                        .child("Thought")
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if !v.open_thoughts.remove(&id) {
                                v.open_thoughts.insert(id);
                            }
                            if let Some(ix) = v.rows.iter().position(|r| r.msg.id == id) {
                                v.scroller.update(cx, |s, cx| s.remeasure_items(ix..ix + 1, cx));
                            }
                            cx.notify()
                        })),
                )
                .when(open, |d| d.child(
                    div().pl_3().ml(px(5.)).border_l_1().border_color(theme.colors.border).text_size(px(12.)).line_height(relative(1.45))
                        .text_color(theme.colors.muted_foreground).child(m.thought.clone()),
                ))
        });
        // Steps where they were issued: those before the text (and the plan) on top, the others
        // between the pieces of text they came between, the last ones after it.
        let len = m.text.len();
        let placed = !user && m.steps.iter().any(|s| s.at > 0);
        let pre: Vec<crate::store::Step> = if placed { m.steps.iter().filter(|s| s.at == 0).cloned().collect() } else { m.steps.clone() };
        let steps = (!user && (!pre.is_empty() || !m.plan.is_empty())).then(|| self.steps_view(id, id, &pre, &m.plan, false, cx));
        let after: Vec<crate::store::Step> = if placed { m.steps.iter().filter(|s| s.at >= len).cloned().collect() } else { vec![] };
        let after = (!after.is_empty()).then(|| self.steps_view(id, Uuid::new_v5(&id, b"after"), &after, &[], false, cx));
        let refs = (!user && !m.refs.is_empty()).then(|| refs_view(id, &m.refs, cx));
        let body = if user {
            div().max_w(relative(0.85)).line_height(relative(f.line_height)).when(self.set.layout.bubbles, |d| d.px_4().py_2p5().rounded_2xl().bg(theme.colors.muted)).text_size(px(f.size))
                .child(TextView::new(&row.text).selectable(true).plugin(math::Inline).plugin(math::Block).on_link_click(doc::on_link(me.clone())))
                .into_any_element()
        } else if row.segs.is_empty() {
            prose(TextView::new(&row.text)).into_any_element()
        } else {
            let mut parts = vec![];
            for (k, seg) in row.segs.iter().enumerate() {
                parts.push(prose(TextView::new(seg)).into_any_element());
                if let Some(&cut) = row.cuts.get(k) {
                    let g: Vec<crate::store::Step> = m.steps.iter().filter(|s| s.at > 0 && s.at < len && boundary(&m.text, s.at) == cut).cloned().collect();
                    if !g.is_empty() {
                        parts.push(self.steps_view(id, Uuid::new_v5(&id, &k.to_le_bytes()), &g, &[], false, cx));
                    }
                }
            }
            v_flex().gap_1().children(parts).into_any_element()
        };
        let files = (!m.files.is_empty()).then(|| files_view(SharedString::from(format!("files-{id}")), &m.files, None, cx));
        let el = v_flex()
            .id(SharedString::from(format!("msg-{id}")))
            .group("msg")
            .relative()
            .w_full()
            .pt_2()
            .gap_0p5()
            .when(user, |d| d.items_end())
            .children(quote.map(|q| {
                h_flex().gap_1().max_w(relative(0.85)).text_xs().text_color(theme.colors.muted_foreground)
                    .child(sf("arrowshape.turn.up.left").with_size(px(15.))).child(div().truncate().child(q))
            }))
            .children(thought)
            .children(refs)
            .children(steps)
            .child(body)
            .children(after)
            .children(files)
            .children(switcher)
            .child(toolbar)
            // Right click: the message's menu, with Reply quoting the selection. Captured before
            // the text sees the press, so the selection is still there.
            .when(!phone_ui, |d| d.capture_any_mouse_down(cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                if e.button == MouseButton::Right {
                    v.show_msg_menu(id, user, e.position, w, cx);
                    cx.stop_propagation();
                }
            })))
            .when(phone_ui, |d| {
                d.on_mouse_down(MouseButton::Left, cx.listener(move |v, e: &MouseDownEvent, w, cx| v.press_msg(id, user, e.position, w, cx)))
                    .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, _| {
                        if v.msg_hold.is_some_and(|(_, at, _)| (e.position.x - at.x).abs() > px(8.) || (e.position.y - at.y).abs() > px(8.)) {
                            v.msg_hold = None;
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.msg_hold = None))
            });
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
        let quoted = self.reply.and_then(|r| self.chat()?.get(r)).map(|m| self.quote.as_deref().map_or_else(|| plain(&m.text), |q| format!("“{}”", plain(q))));
        let model = self.set.provider().map_or("Add a provider".to_string(), |p| p.name.clone());
        let names: Vec<String> = self.set.providers.iter().map(|p| p.name.clone()).collect();
        let openai = matches!(self.set.provider().map(|p| &p.backend), Some(crate::store::Backend::Openai { .. }));
        let (e, e2, e3) = (cx.entity(), cx.entity(), cx.entity());
        let muted = t.colors.muted_foreground;
        // Bare icon button for the row under the box.
        let bare = |id: &'static str, icon: Icon| Button::new(id).ghost().with_size(px(24.)).icon(icon).text_color(muted);
        let pad = if self.form.touch() { 0.03 } else { self.set.layout.composer_padding.unwrap_or(self.set.layout.padding) };
        let phone = self.form == form::Form::Phone;
        // One frosted card (chips, attachments, input, tools) floating over the thread; the outer
        // padding sets its width. Phones: clear the home indicator / bottom inset.
        let card = v_flex().w_full().p(px(6.)).gap_1().rounded(px(if phone { 24. } else { 18. }));
        let card = if phone { liquid(card, &t).when(focused, |d| d.border_color(t.colors.primary.opacity(0.45))) } else { glass(card, &t, focused) };
        div().w_full().px(relative(pad)).pb(px(if self.form.touch() && form::safe_area().1 == 0. { 22. } else { 10. })).child(card
            .children(quoted.map(|q| {
                h_flex().mx_1().gap_2().pl_2().pr_1().py_1().rounded_lg().bg(t.colors.muted.opacity(0.6)).text_xs().text_color(muted)
                    .child(sf("arrowshape.turn.up.left").with_size(px(15.)).text_color(accent))
                    .child(div().flex_1().truncate().child(q))
                    .child(Button::new("unreply").ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(|v, _, _, cx| { (v.reply, v.quote) = (None, None); cx.notify() })))
                    .with_animation("chip-reply", Animation::new(std::time::Duration::from_millis(260)).with_easing(ease_out_quint()), |d, t| d.opacity(t).relative().top(px(-8. * (1. - t))))
            }))
            .children(self.branch.filter(|(c, _)| Some(*c) == self.cur).map(|_| {
                h_flex().mx_1().gap_2().pl_2().pr_1().py_1().rounded_lg().bg(accent.opacity(0.10)).text_xs().text_color(muted)
                    .child(sf("arrow.triangle.branch").with_size(px(15.)).text_color(accent))
                    .child(div().flex_1().child("New branch: your next message continues from here; the other branch stays in the tree"))
                    .child(Button::new("unbranch").ghost().with_size(px(24.)).icon(sf("xmark")).tooltip("Back to where you were").on_click(cx.listener(|v, _, _, cx| v.abandon_branch(cx))))
                    .with_animation("chip-branch", Animation::new(std::time::Duration::from_millis(260)).with_easing(ease_out_quint()), |d, t| d.opacity(t).relative().top(px(-8. * (1. - t))))
            }))
            .children((!self.files.is_empty()).then(|| div().mx_1().child(files_view("pending".into(), &self.files, Some(cx.entity()), cx))))
            .when(self.files.iter().any(|f| f.is_image()) && self.acp.is_some() && self.acp_state.connected && !self.acp_state.images, |d| {
                d.child(h_flex().mx_1().gap_1p5().text_xs().text_color(t.colors.warning)
                    .child(sf("exclamationmark.triangle").with_size(px(13.)))
                    .child(format!("{} doesn't accept images; they'll be described by name only.", self.acp_state.name)))
            })
            .child(h_flex().w_full().gap_2().items_end()
            .when(phone, |d| d.child(
                Button::new("attach-phone").ghost().mb(px(1.)).with_size(px(34.)).rounded(px(17.)).icon(sf("plus")).dropdown_menu({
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
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::MoveUp, w, cx| if !v.mention_key("up", w, cx) && !v.slash_key("up", w, cx) { cx.propagate() }))
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::MoveDown, w, cx| if !v.mention_key("down", w, cx) && !v.slash_key("down", w, cx) { cx.propagate() }))
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::IndentInline, w, cx| if !v.mention_key("tab", w, cx) && !v.slash_key("tab", w, cx) { cx.propagate() }))
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::Escape, w, cx| if !v.mention_key("escape", w, cx) && !v.slash_key("escape", w, cx) { cx.propagate() }))
                    .children(self.slash_popup(cx))
                    .children(self.mention_popup(cx))
                    .capture_action(cx.listener(|v, _: &gpui_kit::base::input::Paste, _, cx| {
                        if !v.paste_attachment(cx) {
                            cx.propagate();
                        }
                    }))
                    .w_full()
                    .gap_2()
                    .items_center()
                    // Bare inside the card: the card is the surface.
                    .min_h(px(36.)).pl(px(if phone { 4. } else { 8. })).pr(px(2.)).py(px(2.))
                    .child(div().flex_1().min_w_0().child(Textarea::new(&self.input).appearance(false).text_size(px(self.set.fonts.size))
                        .token(|ctx, _, cx| mention::render_token(ctx, cx)).on_token_click(mention::on_token_click(cx.entity().downgrade()))))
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
                // Clips and scrolls sideways when the column is narrow (never spills out of the card).
                h_flex().id("tools").px_1().gap_0p5().items_center().text_size(px(12.)).text_color(muted)
                    .overflow_x_scroll().flex_none().w_full()
                    .when(!phone, |d| d.child(bare("attach", sf("plus")).tooltip("Attach").dropdown_menu(move |m, _, _| {
                        let (a, b, c) = (e.clone(), e.clone(), e.clone());
                        m.item(PopupMenuItem::new("Files…").icon(sf("paperclip")).on_click(move |_, _, cx| a.update(cx, |v, cx| v.attach(cx))))
                            .item(PopupMenuItem::new("Screenshot…").icon(sf("photo")).on_click(move |_, _, cx| b.update(cx, |v, cx| v.screenshot(cx))))
                            .item(PopupMenuItem::new("Paste clipboard as file").icon(sf("doc.on.doc")).on_click(move |_, _, cx| c.update(cx, |v, cx| v.paste_as_file(cx))))
                    })))
                    .child({
                        // Dictation: the mic records; pressed again, the clip becomes text in the box.
                        let secs = self.recording.as_ref().map(|r| r.started.elapsed().as_secs());
                        h_flex().items_center()
                            .child(bare("mic", sf(if secs.is_some() { "stop.circle.fill" } else { "mic" }))
                                .tooltip(match (secs.is_some(), self.voice_messages()) {
                                    (true, true) => "Stop: the recording goes as a voice message (⌥⌘D)",
                                    (true, false) => "Stop and transcribe (⌥⌘D)",
                                    (false, true) => "Voice message: this agent takes audio (⌥⌘D)",
                                    (false, false) => "Dictate (⌥⌘D)",
                                })
                                .when(secs.is_some(), |b| b.text_color(t.colors.danger))
                                .on_click(cx.listener(|v, _, w, cx| v.toggle_dictation(w, cx))))
                            .children(secs.map(|s| div().text_color(t.colors.danger).font_family(t.mono_font_family.clone()).child(format!("{}:{:02}", s / 60, s % 60))))
                            .when(self.transcribing, |d| d.child(ShimmerText::new("Transcribing…").id("dictating").highlight_color(accent)))
                    })
                    .child(bare("image", sf("photo")).tooltip("Image generation (⇧⌘I)").selected(self.image)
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
            ))
    }
}

fn files_view(id: SharedString, files: &[Attachment], removable: Option<Entity<Kojiro>>, cx: &mut Context<Kojiro>) -> impl IntoElement {
    let me = cx.entity();
    // Sent messages: images inline at a readable size (click → lightbox), documents as cards.
    // Pending (composer): compact cards with remove buttons.
    let inline = removable.is_none();
    let images: Vec<&Attachment> = if inline { files.iter().filter(|f| f.is_image()).collect() } else { vec![] };
    let single = images.len() == 1;
    let theme = cx.theme().clone();
    let gallery = (!images.is_empty()).then(|| {
        h_flex().flex_wrap().gap_1p5().children(images.iter().enumerate().map(|(i, f)| {
            let (path, me) = (f.path.clone(), me.clone());
            div().id(SharedString::from(format!("{id}-img-{i}"))).rounded_lg().overflow_hidden().cursor_pointer()
                .border_1().border_color(theme.colors.border)
                .hover(|s| s.border_color(theme.colors.primary.opacity(0.6)))
                .child(if single {
                    img(f.path.clone()).max_w(px(420.)).max_h(px(320.)).object_fit(ObjectFit::Contain).into_any_element()
                } else {
                    img(f.path.clone()).size(px(148.)).object_fit(ObjectFit::Cover).into_any_element()
                })
                .tooltip({ let n = SharedString::from(format!("{} — {}", f.name, f.describe())); move |w, cx| gpui_kit::component::tooltip::Tooltip::new(n.clone()).build(w, cx) })
                .on_click(move |_, _, cx| me.update(cx, |v, cx| { v.lightbox = Some(path.clone()); cx.notify() }))
        }))
    });
    let cards: Vec<(usize, &Attachment)> = files.iter().enumerate().filter(|(_, f)| !(inline && f.is_image())).collect();
    let group = (!cards.is_empty()).then(|| AttachmentGroup::new(id.clone()).children(cards.into_iter().map(|(i, f)| {
        let mut a = AttachmentView::new().id(SharedString::from(format!("att-{i}-{}", f.name)));
        let (path, me) = (f.path.clone(), me.clone());
        let image = f.is_image();
        a = a.tooltip(SharedString::from(format!("{} — {}", f.name, f.describe())))
            .on_click(move |_, _, cx| if image { me.update(cx, |v, cx| { v.lightbox = Some(path.clone()); cx.notify() }) } else { cx.open_with_system(&path) });
        a = if image {
            a.media(AttachmentMedia::new().src(f.path.clone()))
        } else {
            a.content(AttachmentContent::new().title(AttachmentTitle::new(f.name.clone())).description(AttachmentDescription::new(f.describe())))
        };
        match removable.clone() {
            Some(e) => a.on_remove(move |_, _, cx| e.update(cx, |v, cx| { v.files.remove(i); cx.notify() })),
            None => a,
        }
    })));
    v_flex().gap_1p5().children(gallery).children(group)
}

impl Kojiro {
    /// Full-window image viewer: click or Esc closes; open in the default app / reveal in Finder.
    fn lightbox_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let path = self.lightbox.clone()?;
        let (p1, p2) = (path.clone(), path.clone());
        let name = path.file_name().map(|n| n.to_string_lossy().splitn(2, '-').last().unwrap_or_default().to_string()).unwrap_or_default();
        Some(deferred(
            v_flex().id("lightbox").occlude().absolute().inset_0().bg(hsla(0., 0., 0., 0.86)).p_6().gap_3().items_center()
                .on_click(cx.listener(|v, _, _, cx| { v.lightbox = None; cx.notify() }))
                .child(h_flex().w_full().gap_2().items_center().text_size(px(12.)).text_color(hsla(0., 0., 1., 0.75))
                    .child(div().flex_1().truncate().child(name))
                    .child(Button::new("lb-open").ghost().small().label("Open").on_click(move |_, _, cx| { cx.stop_propagation(); cx.open_with_system(&p1) }))
                    .child(Button::new("lb-reveal").ghost().small().label("Show in Finder").on_click(move |_, _, cx| { cx.stop_propagation(); cx.reveal_path(&p2) }))
                    .child(Button::new("lb-close").ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(|v, _, _, cx| { v.lightbox = None; cx.notify() }))))
                .child(div().flex_1().min_h_0().w_full().child(img(path).size_full().object_fit(ObjectFit::Contain)))
                .with_animation("lightbox-in", Animation::new(std::time::Duration::from_millis(180)).with_easing(ease_out_quint()), |d, t| d.opacity(t)),
        ).with_priority(3))
    }
}

/// The drawer gliding to its target: a critically damped spring (UIKit's feel) from where it was
/// let go, at the speed it was thrown.
#[derive(Clone, Copy)]
struct Settle {
    from: f32,
    /// Drawer widths per second.
    vel: f32,
    at: std::time::Instant,
}

impl Settle {
    /// Natural frequency: lands in about 0.3 s.
    const OMEGA: f32 = 22.;

    /// The position `t` seconds in, or `None` once it has landed.
    fn at_time(&self, to: f32, t: f32) -> Option<f32> {
        let d = self.from - to;
        let decay = (-Self::OMEGA * t).exp();
        let x = to + (d + (self.vel + Self::OMEGA * d) * t) * decay;
        let v = (self.vel - Self::OMEGA * (self.vel + Self::OMEGA * d) * t) * decay;
        // Landed: under a point from the target (0.002 of the drawer) and barely moving.
        ((x - to).abs() > 0.002 || v.abs() > 0.05).then_some(x.clamp(0., 1.))
    }
}

impl Render for Kojiro {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.preview_begin_frame();
        artifact::begin_frame();
        self.form = self.form.for_width(f32::from(window.viewport_size().width));
        let phone = self.form == form::Form::Phone;
        let theme = cx.theme().clone();
        let title = self.chat().map(|c| c.title.clone()).unwrap_or_default();
        let empty = self.rows.is_empty() && self.live.is_none();
        let this = cx.entity().downgrade();
        if self.side_tab == Some(SideTab::Files) && (self.tree || self.screen == form::Screen::Side) {
            self.files_view.refresh(false, cx);
        }
        // Content stays clear of the status bar, notch and home indicator; the background fills them.
        let (safe_top, safe_bottom, safe_left, safe_right) = form::safe_area();
        v_flex()
            .size_full()
            .relative()
            .pt(px(safe_top))
            .pb(px(safe_bottom))
            .pl(px(safe_left))
            .pr(px(safe_right))
            .key_context("Kojiro")
            .track_focus(&self.focus)
            // GNOME (client-side decorations): window buttons in the desktop's order, drag and
            // double-click to maximize. KDE and COSMIC draw their own frame, so nothing is added.
            .when(cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Client { .. }), |d| d.child(TitleBar::new()))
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
            .on_action(cx.listener(|v, _: &GoBack, _, cx| v.go(false, cx)))
            .on_action(cx.listener(|v, _: &GoForward, _, cx| v.go(true, cx)))
            .on_action(cx.listener(|v, _: &GoTab1, _, cx| v.activate_ix(0, cx)))
            .on_action(cx.listener(|v, _: &GoTab2, _, cx| v.activate_ix(1, cx)))
            .on_action(cx.listener(|v, _: &GoTab3, _, cx| v.activate_ix(2, cx)))
            .on_action(cx.listener(|v, _: &GoTab4, _, cx| v.activate_ix(3, cx)))
            .on_action(cx.listener(|v, _: &GoTab5, _, cx| v.activate_ix(4, cx)))
            .on_action(cx.listener(|v, _: &GoTab6, _, cx| v.activate_ix(5, cx)))
            .on_action(cx.listener(|v, _: &GoTab7, _, cx| v.activate_ix(6, cx)))
            .on_action(cx.listener(|v, _: &GoTab8, _, cx| v.activate_ix(7, cx)))
            .on_action(cx.listener(|v, _: &GoTabLast, _, cx| v.activate_ix(v.tabs.len().saturating_sub(1), cx)))
            .on_action(cx.listener(|v, _: &PrevTab, _, cx| v.cycle_tab(-1, cx)))
            .on_action(cx.listener(|v, _: &ForkChat, w, cx| v.run(Cmd::Fork, w, cx)))
            .on_action(cx.listener(|v, _: &DeleteChat, w, cx| v.run(Cmd::Delete, w, cx)))
            .on_action(cx.listener(|v, _: &ToggleImage, w, cx| v.run(Cmd::Image, w, cx)))
            .on_action(cx.listener(|v, a: &sidebar::ChatMenu, w, cx| v.on_chat_menu(a, w, cx)))
            .on_action(cx.listener(|v, a: &files::FileMenu, w, cx| v.on_file_menu(a, w, cx)))
            .on_action(cx.listener(|v, _: &Dictate, w, cx| v.toggle_dictation(w, cx)))
            .on_action(cx.listener(|v, _: &ToggleComposer, w, cx| v.toggle_composer(w, cx)))
            .on_action(cx.listener(|v, a: &MsgMenu, w, cx| v.on_msg_menu(a, w, cx)))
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
                let tabs = if phone { None } else { self.tab_bar(cx).map(|t| t.into_any_element()) };
                let strip = match tabs {
                    Some(tabs) => strip.justify_start().items_end().child(tabs),
                    None => strip.child(self.breadcrumb(title.clone(), cx)),
                };
                // Phone: iOS navigation bar — tinted "‹ Chats" back, centered semibold title,
                // branch/context actions on the right, hairline bottom separator.
                let strip = if !phone { strip } else {
                    let tint = theme.colors.primary;
                    // iOS 26: no bar, just round glass buttons floating over the content.
                    let round = |id: &'static str| liquid(div().id(id).size(px(36.)).rounded_full().flex().items_center().justify_center().cursor_pointer().text_color(tint).active(|s| s.opacity(0.6)), &theme);
                    titlebar(h_flex().id("nav").relative().h(px(52.)).w_full().items_center().justify_center()
                        .bg(linear_gradient(180., linear_color_stop(theme.colors.background, 0.4), linear_color_stop(theme.colors.background.opacity(0.), 1.))))
                        .px(px(if cfg!(target_os = "macos") { 150. } else { 96. })) // symmetric: centered title clears both sides
                        .child(div().min_w_0().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.colors.foreground).child(title))
                        // ☰ opens the chat list (a drawer); branches and a new chat on the right.
                        .child(div().absolute().left(px(if cfg!(target_os = "macos") { 72. } else { 10. })).top(px(8.))
                            .child(round("nav-menu").child(sf("line.3.horizontal").with_size(px(17.))).on_click(cx.listener(|v, _, _, cx| v.set_drawer(true, cx)))))
                        .child(div().absolute().right(px(56.)).top(px(8.))
                            .child(round("tree-btn").child(sf("arrow.triangle.branch").with_size(px(17.))).on_click(cx.listener(|v, _, _, cx| { v.screen = form::Screen::Side; cx.notify() }))))
                        .child(div().absolute().right(px(12.)).top(px(8.))
                            .child(round("nav-new").child(sf("square.and.pencil").with_size(px(17.))).on_click(cx.listener(|v, _, _, cx| v.open(None, cx)))))
                };
                // Context chip, top-right of the title strip.
                let strip = strip.relative().when(self.cur.is_some() && !phone, |d| {
                    d.child(
                        h_flex().id("ctx-chip").absolute().right_2().top(px(8.)).h(px(if phone { 36. } else { 22. })).px(px(if phone { 12. } else { 8. })).gap_1().items_center().cursor_pointer()
                            .when(phone, |d| liquid(d.rounded_full(), &theme))
                            .when(!phone, |d| d.rounded_md())
                            .text_size(px(11.)).font_family(theme.mono_font_family.clone())
                            .text_color(if self.ctx.is_some() { theme.colors.foreground } else { theme.colors.muted_foreground })
                            .when(self.ctx.is_some() && !phone, |d| d.bg(theme.colors.muted))
                            .when(!phone, |d| d.hover(|s| s.bg(theme.colors.muted).text_color(theme.colors.foreground)))
                            .child(match self.cur.and_then(|c| self.usage.get(&c)) {
                                // Exact, from the agent: used / window, warm colours as it fills.
                                Some(u) => {
                                    let pct = u.used as f32 / u.size.max(1) as f32;
                                    div().when(pct > 0.6, |d| d.text_color(if pct > 0.8 { theme.colors.danger } else { theme.colors.warning }))
                                        .child(format!("{} / {}", context::fmt(u.used as usize), context::fmt(u.size as usize)))
                                }
                                None => div().child(format!("≈{}", context::fmt(self.ctx_total))),
                            })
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
                            .jump_button(false)
                            // Phone: the composer floats over the thread; keep the tail clear of it.
                            // The composer floats over the thread; keep the tail clear of it.
                            .with_list_style(StyleRefinement::default().pb(px(if self.set.layout.hide_composer { 24. } else if phone { 150. } else { 140. })))
                            .size_full(),
                        )
                        .into_any_element()
                    })
                    // Floating card: the thread scrolls underneath it (no scrim).
                    .relative()
                    .child(artifact::viewport())
                    .when(!self.set.layout.hide_composer, |d| d.child(div().absolute().left_0().right_0().bottom_0().child(artifact::floor()).child(self.composer(window, cx))))
                    // Hidden prompt bar: a quiet way back.
                    .when(self.set.layout.hide_composer, |d| d.child(
                        div().absolute().right(px(14.)).bottom(px(10.)).child(
                            Button::new("show-composer").ghost().small().icon(sf("text.cursor")).label("Prompt ⌥⌘P")
                                .on_click(cx.listener(|v, _, w, cx| v.toggle_composer(w, cx))),
                        ),
                    ))
                };
                // Right panel: the picked view, else preview › command output › found › tree. A
                // segmented switcher appears when more than one view is available.
                let side = |this: &Self, cx: &mut Context<Self>| {
                    let avail = this.side_views();
                    let cur = this.side_tab.filter(|t| avail.contains(t)).or_else(|| avail.iter().rev().find(|t| !matches!(t, SideTab::Tree | SideTab::Outline | SideTab::Files)).copied()).unwrap_or(SideTab::Tree);
                    let body = match cur {
                        SideTab::Preview => this.preview_pane(cx),
                        SideTab::Output => this.command_pane(cx),
                        SideTab::Found => this.found_pane(cx),
                        SideTab::Doc => this.doc_pane(cx),
                        SideTab::Outline => Some(this.outline(cx)),
                        SideTab::Files => Some(files::panel(this, cx)),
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
                                .child(sf(icon).with_size(px(13.))).child(label)
                                .on_click(cx.listener(move |v2, _, _, cx| { v2.side_tab = Some(v); cx.notify() }))
                        })))
                        .child(div().flex_1().min_h_0().child(body))
                        .into_any_element()
                };
                if phone {
                    // Navigation stack: one screen at a time, same views as the desktop panes.
                    let width = f32::from(window.viewport_size().width);
                    let screen = match self.screen {
                        // The conversation, the chat list sliding over it from the left.
                        form::Screen::Chat => {
                            let (f, panel_w) = (self.drawer_now(window), width * 0.86);
                            // The open list takes the screen: the prompt lets go (and the keyboard goes).
                            if f > 0. && self.input.focus_handle(cx).is_focused(window) {
                                window.focus(&self.focus, cx);
                            }
                            let drawer = (f > 0.).then(|| {
                                let panel = div().absolute().top_0().bottom_0().left(px(-panel_w * (1. - f))).w(px(panel_w)).bg(theme.colors.background)
                                    .border_r_1().border_color(hsla(0., 0., 1., 0.06))
                                    .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.45), offset: point(px(8.), px(0.)), blur_radius: px(30.), spread_radius: px(0.), inset: false }])
                                    .child(self.sidebar(cx));
                                div().absolute().inset_0()
                                    .child(div().id("drawer-scrim").absolute().inset_0().bg(hsla(0., 0., 0., 0.45 * f)).on_click(cx.listener(|v, _, _, cx| v.set_drawer(false, cx))))
                                    .child(panel)
                            });
                            // The swipe sees every pan first (capture), so the chat list inside the open
                            // drawer doesn't swallow the one that closes it; a horizontal drag, once it
                            // has the drawer, doesn't scroll what's under it.
                            let me = cx.entity().downgrade();
                            let swipes = canvas(|_, _, _| (), move |_, _, window, _| {
                                window.on_mouse_event(move |e: &ScrollEvent, phase, _, cx| {
                                    if phase == DispatchPhase::Capture
                                        && me.update(cx, |v, cx| { v.on_swipe(e, width, cx); v.swipe.is_some() }).unwrap_or(false)
                                    {
                                        cx.stop_propagation();
                                    }
                                });
                            }).absolute().size_0();
                            div().id("phone-chat").size_full().relative()
                                .child(main)
                                .children(drawer)
                                .child(swipes)
                                .into_any_element()
                        }
                        form::Screen::Side => v_flex().size_full().bg(theme.colors.sidebar)
                            // A round glass back button, clear of the traffic lights on a Mac.
                            .child(titlebar(h_flex().id("side-top").h(px(52.)).pl(px(if cfg!(target_os = "macos") { 72. } else { 10. })).items_center())
                                .child(liquid(div().id("side-back").size(px(36.)).rounded_full().flex().items_center().justify_center().cursor_pointer().text_color(theme.colors.primary).active(|s| s.opacity(0.6)), &theme)
                                    .child(sf("chevron.left").with_size(px(18.)))
                                    .on_click(cx.listener(|v, _, _, cx| v.back(cx)))))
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
                    let dir = 1.;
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
                let (lw, rw) = self.set.panes;
                let (lv, rv) = (self.sidebar, self.tree);
                let me = cx.entity().downgrade();
                let group = h_resizable("layout")
                    .on_resize(move |st, _, cx| {
                        let sz = st.read(cx).sizes().clone();
                        let Some(me) = me.upgrade() else { return };
                        me.update(cx, |v, cx| {
                            let mut s = v.set.clone();
                            if lv && let Some(w) = sz.first() { s.panes.0 = f32::from(*w); }
                            if rv && let Some(w) = sz.get(2) { s.panes.1 = f32::from(*w); }
                            if s.panes != v.set.panes { s.save().ok(); v.set = s; }
                            let _ = cx;
                        });
                    })
                    .child(resizable_panel().visible(self.sidebar).flex_none().size(px(if lw > 0. { lw } else { 272. })).size_range(px(200.)..px(440.)).child(self.sidebar(cx)))
                    .child(resizable_panel().child(main))
                    .child(
                        resizable_panel().visible(self.tree).flex_none().size(px(if rw > 0. { rw } else { 300. })).size_range(px(220.)..px(520.))
                            .child(div().size_full().bg(theme.colors.sidebar).child(side(self, cx))),
                    );
                div().flex_1().min_h_0().child(group).into_any_element()
                }
            })
            .when(self.form == form::Form::Desktop, |d| d.child(self.status_bar(cx)))
            .children(self.lightbox_view(cx))
            .when(self.lightbox.is_some(), |d| d.on_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| if e.keystroke.key == "escape" { v.lightbox = None; cx.notify() })))
            .children(self.ctx.clone())
            .child(self.preview_end_frame())
            .child(artifact::end_frame())

    }
}

/// A binding written with `cmd`: ⌘ on macOS, Ctrl elsewhere (Super belongs to the desktop there).
/// Leaks the rewritten string once per binding: `KeyBinding::new` wants `'static` keystrokes.
fn key(k: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { k } else { Box::leak(k.replace("cmd", "ctrl").into_boxed_str()) }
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
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn run() -> anyhow::Result<()> {
    connect()?;
    launch(gpui_kit::application());
    Ok(())
}

/// Reaches the kernel (starting it when none runs; in-process on mobile) before any window.
pub use form::set_safe_area;

pub fn connect() -> anyhow::Result<()> {
    let l = RT.block_on(Link::connect())?;
    LINK.set(l).ok();
    Ok(())
}

/// Shared startup for every platform: keymap, menus, theme, main window. Mobile entry points
/// (`crate::mobile`) build the `Application` on their own platform and call this.
pub fn launch(app: Application) {
    let start = |cx: &mut App| {
        gpui_kit::init(cx);
        cx.bind_keys([
            KeyBinding::new(key("cmd-shift-l"), CommandPalette, None),
            KeyBinding::new(key("cmd-alt-d"), Dictate, None),
            KeyBinding::new(key("cmd-alt-p"), ToggleComposer, None),
            KeyBinding::new(key("cmd-l"), ToggleSidebar, None),
            KeyBinding::new(key("cmd-n"), NewChat, None),
            KeyBinding::new(key("cmd-shift-t"), ToggleTree, None),
            KeyBinding::new(key("cmd-,"), OpenSettings, None),
            KeyBinding::new(key("cmd-o"), Attach, None),
            KeyBinding::new(key("cmd-r"), Retry, None),
            KeyBinding::new(key("cmd-shift-c"), CopyLast, None),
            KeyBinding::new(key("cmd-shift-f"), Search, None),
            KeyBinding::new(key("cmd-f"), Search, None),
            KeyBinding::new(key("cmd-f"), FilterSidebar, Some("Sidebar")),
            KeyBinding::new(key("cmd-shift-4"), Screenshot, Some("Kojiro")),
            KeyBinding::new(key("cmd-shift-v"), PasteAsFile, None),
            KeyBinding::new(key("alt-cmd-c"), ToggleFullWidth, None),
            KeyBinding::new(key("cmd-."), StopGeneration, None),
            KeyBinding::new(key("alt-cmd-k"), ToggleContext, None),
            KeyBinding::new(key("cmd-shift-p"), TogglePin, None),
            KeyBinding::new(key("cmd-w"), CloseTab, None),
            KeyBinding::new(key("cmd-shift-]"), NextTab, None),
            KeyBinding::new(key("cmd-["), GoBack, None),
            KeyBinding::new(key("cmd-]"), GoForward, None),
            KeyBinding::new(key("cmd-1"), GoTab1, None),
            KeyBinding::new(key("cmd-2"), GoTab2, None),
            KeyBinding::new(key("cmd-3"), GoTab3, None),
            KeyBinding::new(key("cmd-4"), GoTab4, None),
            KeyBinding::new(key("cmd-5"), GoTab5, None),
            KeyBinding::new(key("cmd-6"), GoTab6, None),
            KeyBinding::new(key("cmd-7"), GoTab7, None),
            KeyBinding::new(key("cmd-8"), GoTab8, None),
            KeyBinding::new(key("cmd-9"), GoTabLast, None),
            KeyBinding::new(key("cmd-shift-["), PrevTab, None),
            KeyBinding::new(key("cmd-backspace"), DeleteChat, None),
            KeyBinding::new(key("cmd-shift-i"), ToggleImage, None),
            KeyBinding::new(key("cmd-q"), Quit, None),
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
            k.listen(cx);
            k.ensure_acp(cx);
            k.load_found(cx);
            k.dev_open(cx);
            // Dev hook: `KOJIRO_PROMPT=<text>` types it into the composer (rendering checks).
            if let Ok(p) = std::env::var("KOJIRO_PROMPT") {
                k.input.update(cx, |s, cx| s.set_value(p, window, cx));
                k.decorate(window, cx);
            }
            k
        })).detach_and_log_err(cx);
        cx.activate(true);
    };
    let app = app.with_assets(AppAssets);
    // On iOS and Android the platform's run loop belongs to UIKit / the activity: `Platform::run`
    // only registers the launch callback and returns, so `Application::run` would drop the app as
    // soon as it launched (and the first async task would find it gone). The embedded handle keeps
    // it for the life of the process.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    std::mem::forget(app.run_embedded(start));
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    app.run(start);
}

/// What went into a reply besides the conversation: referenced chats and documents, and the
/// passages found by meaning, as small chips (a click opens the chat or the page).
fn refs_view(key: Uuid, refs: &[crate::store::Ref], cx: &mut Context<Kojiro>) -> AnyElement {
    let theme = cx.theme().clone();
    let mut seen = std::collections::HashSet::new();
    h_flex()
        .flex_wrap()
        .gap_1()
        .items_center()
        .text_size(px(11.5))
        .text_color(theme.colors.muted_foreground)
        .child(div().mr_0p5().child("Context"))
        .children(refs.iter().filter(|r| seen.insert((r.kind.clone(), r.id, r.page))).enumerate().map(|(i, r)| {
            let (icon, label) = match r.kind.as_str() {
                "chat" => ("bubble.left", r.label.clone()),
                "doc" => ("doc.text", if r.page > 0 { format!("{} p.{}", r.label, r.page) } else { r.label.clone() }),
                _ => ("text.magnifyingglass", format!("{} p.{}", r.label, r.page)),
            };
            let r = r.clone();
            h_flex()
                .id(SharedString::from(format!("ref-{key}-{i}")))
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_md()
                .border_1()
                .border_color(theme.colors.border)
                .cursor_pointer()
                .hover(|d| d.bg(theme.colors.muted))
                .child(sf(icon).with_size(px(12.)))
                .child(div().max_w(px(220.)).truncate().child(label))
                .on_click(cx.listener(move |v, _, _, cx| match r.kind.as_str() {
                    "chat" => {
                        v.open(Some(r.id), cx);
                        cx.notify()
                    }
                    _ => v.open_doc(r.id, r.page.max(1), cx),
                }))
        }))
        .into_any_element()
}

/// A command's output, structured (`report::parse`): titles, key/value rows, real bars for shares
/// and ratios, compact tables. Dense and high-contrast, like an IDE's panels.
fn report_view(blocks: &[kojiro_commons::report::Block], cx: &mut Context<Kojiro>) -> AnyElement {
    use kojiro_commons::report::Block;
    let t = cx.theme().clone();
    let mono = t.mono_font_family.clone();
    let bar = |pct: f64| {
        let hot = if pct >= 80. { t.colors.danger } else if pct >= 60. { t.colors.warning } else { t.colors.primary };
        div().h(px(5.)).w_full().rounded_full().bg(t.colors.muted).overflow_hidden().child(div().h_full().w(relative((pct / 100.).clamp(0., 1.) as f32)).bg(hot))
    };
    v_flex()
        .gap_1()
        .children(blocks.iter().map(|b| match b {
            Block::Title { level, text, detail } => h_flex()
                .pt(px(if *level <= 2 { 6. } else { 4. }))
                .gap_2()
                .items_baseline()
                .child(div().text_size(px(match level { 1 | 2 => 14.5, 3 => 13., _ => 12.5 })).font_weight(if *level <= 3 { FontWeight::BOLD } else { FontWeight::SEMIBOLD }).text_color(t.colors.foreground).child(text.clone()))
                .when(!detail.is_empty(), |d| d.child(div().text_size(px(11.5)).text_color(t.colors.muted_foreground).child(detail.clone())))
                .into_any_element(),
            Block::Note(n) => div().text_size(px(11.5)).italic().text_color(t.colors.muted_foreground).child(n.clone()).into_any_element(),
            Block::Rule => div().my_1().h(px(1.)).w_full().bg(t.colors.border).into_any_element(),
            Block::Field { key, value, pct } => v_flex()
                .gap_0p5()
                .child(h_flex().gap_2().text_size(px(12.5))
                    .child(div().w(px(120.)).flex_none().text_color(t.colors.muted_foreground).truncate().child(key.clone()))
                    .child(div().flex_1().min_w_0().font_family(mono.clone()).text_color(t.colors.foreground).child(value.clone())))
                .when_some(*pct, |d, p| d.child(div().pl(px(128.)).child(bar(p))))
                .into_any_element(),
            Block::Bar { label, pct, detail } => v_flex()
                .gap_0p5()
                .child(h_flex().gap_2().text_size(px(12.))
                    .child(div().flex_1().min_w_0().truncate().text_color(t.colors.foreground).child(label.clone()))
                    .when(!detail.is_empty(), |d| d.child(div().flex_none().font_family(mono.clone()).text_color(t.colors.muted_foreground).child(detail.clone())))
                    .child(div().w(px(48.)).flex_none().text_right().font_family(mono.clone()).text_color(t.colors.foreground).child(format!("{pct:.1}%").replace(".0%", "%"))))
                .child(bar(*pct))
                .into_any_element(),
            Block::Table { head, rows } => v_flex()
                .my_0p5()
                .rounded_md()
                .border_1()
                .border_color(t.colors.border)
                .overflow_hidden()
                .text_size(px(12.))
                .child(h_flex().px_2().py_1().gap_2().bg(t.colors.muted).text_color(t.colors.muted_foreground)
                    .children(head.iter().map(|h| div().flex_1().min_w_0().truncate().child(h.clone()))))
                .children(rows.iter().map(|r| h_flex().px_2().py(px(3.)).gap_2().border_t_1().border_color(t.colors.border)
                    .children(r.iter().map(|c| div().flex_1().min_w_0().truncate().font_family(mono.clone()).child(c.clone())))))
                .into_any_element(),
            Block::Text(s) => div().text_size(px(12.5)).text_color(t.colors.foreground.opacity(0.85)).child(s.clone()).into_any_element(),
        }))
        .into_any_element()
}

#[cfg(test)]
mod step_place_tests {
    use super::{cuts_of, pieces};
    use crate::store::Step;

    #[test]
    fn replies_cut_where_steps_were_issued() {
        let text = "Let me look. Found it: the bug is here. Fixed.";
        let step = |id: &str, at: usize| Step { id: id.into(), at, ..Default::default() };
        let steps = [step("a", 0), step("b", 12), step("c", 12), step("d", 39), step("e", text.len())];
        let cuts = cuts_of(text, &steps);
        assert_eq!(cuts, vec![12, 39]);
        assert_eq!(pieces(text, &cuts), vec!["Let me look.", " Found it: the bug is here.", " Fixed."]);
        // An offset inside a character moves back to its start.
        assert_eq!(cuts_of("aé b", &[step("x", 2)]), vec![1]);
    }
}

#[cfg(test)]
mod settle_tests {
    #[test]
    fn spring_starts_at_the_finger_and_lands() {
        let s = super::Settle { from: 0.4, vel: 3., at: std::time::Instant::now() };
        // At release: the release point, moving at the throw's speed.
        assert!((s.at_time(1., 0.).unwrap() - 0.4).abs() < 1e-6);
        let dt = 1e-4;
        assert!(((s.at_time(1., dt).unwrap() - 0.4) / dt - 3.).abs() < 0.05);
        // Lands within half a second, and stays inside the track meanwhile.
        assert!((0..50).filter_map(|i| s.at_time(1., i as f32 / 100.)).all(|x| (0. ..=1.).contains(&x)));
        assert!(s.at_time(1., 0.6).is_none());
    }
}
