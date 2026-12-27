//! Settings: General · Providers · Distiller · Kernel · MCP · Appearance · Sync · Data, drawn with
//! gpui-kit's settings panel (sidebar, search, rows that stack in a narrow pane). Changes apply as
//! you make them, once they hold still (gpui_universal's `persist::Debounce`).

use crate::ui::sf::sf;
use gpui_kit::{
    component::{
        ActiveTheme, Icon, Sizable, TitleBar, h_flex, v_flex,
        button::{Button, ButtonVariants},
        input::{Input, InputState, Textarea, TextareaState},
        searchable_list::SearchableVec,
        select::{Select, SelectState},
        color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
        setting::{RenderOptions, SettingField, SettingGroup, SettingItem, SettingPage, Settings as Panel, SettingsState},
        theme::Colorize as _,
        slider::{Slider, SliderState},
        switch::Switch,
        text::TextView,
    },
    *,
};
use gpui_universal::persist::Debounce;

use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::prelude::FluentBuilder;

use super::Kojiro;
use crate::store::{Backend, Layout, Palette, Provider, Settings, dir};

type Field = Entity<InputState>;
type FontPick = Entity<SelectState<SearchableVec<String>>>;

struct ProviderForm {
    acp: bool,
    /// ACP over WebSocket: f[0] url, f[1] token.
    ws: bool,
    /// ACP only: run sandboxed (writes confined to the working dir).
    sandbox: bool,
    name: Field,
    /// OpenAI: base, key, model, image model, temperature, max tokens, extra JSON. ACP: command in [0].
    f: [Field; 7],
    /// Agents: the config options new sessions start with.
    defaults: std::collections::BTreeMap<String, serde_json::Value>,
}

/// The distiller's engine as the settings pick it.
#[derive(Clone, PartialEq)]
enum DistillEngine {
    None,
    Agent(String),
    Endpoint,
}

pub struct SettingsView {
    app: Entity<Kojiro>,
    /// Rendered inside the main window (phone/tablet) rather than in its own window.
    embedded: bool,
    /// The page shown in the touch layout (its chips pick it).
    tab: usize,
    /// The desktop panel's state (selected page, search).
    panel: Entity<SettingsState>,
    auto_sort: bool,
    /// The distiller: on, its engine (None, an agent by name, or the endpoint below), the
    /// endpoint's base / key / model, quiet minutes, chats per hour, the octobrain binary.
    distill_on: bool,
    distill_engine: DistillEngine,
    distill: [Field; 6],
    distill_docs: bool,
    distill_forget: bool,
    /// The memory store's kind (`octobrain`, `folder`, `command`, `none`); `distill[5]` holds its
    /// binary, folder or command line.
    distill_store: &'static str,
    /// What the distiller has done, fetched when the section opens (and on Refresh).
    distill_stats: Option<(std::time::Instant, kojiro_commons::db::DistillStats)>,
    /// The kernel's state, for its section (fetched every few seconds while it shows), and the
    /// last report of a compact run from here.
    kernel_status: Option<(std::time::Instant, kojiro_commons::proto::Status)>,
    compact_report: Option<String>,
    folders: Vec<String>,
    prompt: Entity<TextareaState>,
    providers: Vec<ProviderForm>,
    mcp: Vec<(Field, Field)>,
    new_folder: Field,
    fonts: [FontPick; 3],
    /// base, accent, editor, panel, text (as `#rrggbb`), and their colour pickers, which write
    /// into them.
    palette: [Field; 5],
    pickers: [Entity<ColorPickerState>; 5],
    size: Entity<SliderState>,
    ui_size: Entity<SliderState>,
    line_height: Entity<SliderState>,
    weight: Entity<SliderState>,
    mono_size: Entity<SliderState>,
    padding: Entity<SliderState>,
    composer_pad: Entity<SliderState>,
    layout: Layout,
    /// System-prompt file, prompts folder, skills folder.
    prompt_file: Field,
    prompts_dir: Field,
    skills_dir: Field,
    /// Turso Cloud replica: url, token.
    sync: [Field; 2],
    /// Dictation endpoint: base URL, key, model; and the language.
    dictation: [Field; 4],
    /// Dictation through an OpenAI-compatible provider's account (by name).
    dictation_provider: Option<String>,
    /// Peer sync: where this kernel serves, its secret, how often to sync; and the peers (name,
    /// URL, secret) with the environment variable their secret may come from.
    peer_listen: Field,
    peer_token: Field,
    peer_every: Field,
    peer_token_env: Option<String>,
    peers: Vec<([Field; 3], Option<String>)>,
    /// Settings applied once they hold still.
    debounce: Debounce,
}

/// Built-in palettes: (name, [base, accent, editor, panel, text]).
const PRESETS: [(&str, [&str; 5]); 5] = [
    ("Default", ["#165418", "#8f8fff", "#07090d", "#1e2227", "#e1e4ec"]),
    ("OLED Black", ["#1b1b24", "#8f8fff", "#000000", "#0b0b0d", "#f2f2f5"]),
    ("GitHub Dark HC", ["#1f6feb", "#71b7ff", "#0a0c10", "#151b23", "#f0f3f6"]),
    ("Warm clay", ["#5a3a2e", "#d97757", "#1f1e1d", "#2a2927", "#ece9e3"]),
    ("Nord", ["#3b4252", "#88c0d0", "#2e3440", "#3b4252", "#eceff4"]),
];

fn field(v: &str, ph: &'static str, window: &mut Window, cx: &mut App) -> Field {
    let v = v.to_owned();
    cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder(ph);
        s.set_value(v, window, cx);
        s
    })
}

fn provider_form(p: &Provider, window: &mut Window, cx: &mut App) -> ProviderForm {
    let mut f = provider_fields(p, window, cx);
    f.defaults = p.defaults.clone();
    f
}

fn provider_fields(p: &Provider, window: &mut Window, cx: &mut App) -> ProviderForm {
    let name = field(&p.name, "Name", window, cx);
    match &p.backend {
        Backend::Openai { base, key, model, image_model, temperature, max_tokens, extra } => ProviderForm {
            acp: false,
            ws: false,
            sandbox: false,
            name,
            defaults: Default::default(),
            f: [
                field(base, "https://api.openai.com/v1", window, cx),
                cx.new(|cx| { let mut s = InputState::new(window, cx).placeholder("sk-…").masked(true); s.set_value(key.clone(), window, cx); s }),
                field(model, "Chat model", window, cx),
                field(image_model.as_deref().unwrap_or(""), "Image model (optional)", window, cx),
                field(&temperature.map(|t| t.to_string()).unwrap_or_default(), "default", window, cx),
                field(&max_tokens.map(|t| t.to_string()).unwrap_or_default(), "default", window, cx),
                field(extra.as_deref().unwrap_or(""), r#"{"reasoning_effort": "high"}"#, window, cx),
            ],
        },
        Backend::AcpWs { url, token } => ProviderForm {
            acp: true,
            ws: true,
            sandbox: false,
            name,
            defaults: Default::default(),
            f: std::array::from_fn(|i| match i {
                0 => field(url, "wss://mac.local:7777", window, cx),
                1 => cx.new(|cx| { let mut s = InputState::new(window, cx).placeholder("bridge token").masked(true); s.set_value(token.clone().unwrap_or_default(), window, cx); s }),
                _ => field("", "", window, cx),
            }),
        },
        Backend::Acp { command, cwd, sandbox } => {
            let cwd = cwd.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
            ProviderForm {
                acp: true,
                ws: false,
                sandbox: *sandbox,
                name,
                defaults: Default::default(),
                // [0] command, [1] working directory
                f: std::array::from_fn(|i| match i {
                    0 => field(command, "claude-agent-acp", window, cx),
                    1 => field(&cwd, "blank: a scratch folder of its own", window, cx),
                    _ => field("", "", window, cx),
                }),
            }
        }
    }
}

/// Settings live in their own window, like an IDE's preferences.
/// In-window settings for touch form factors (no second window on mobile).
pub fn embedded(app: Entity<Kojiro>, window: &mut Window, cx: &mut App) -> Entity<SettingsView> {
    cx.new(|cx| SettingsView { embedded: true, ..SettingsView::new(app, window, cx) })
}

pub fn open(app: Entity<Kojiro>, cx: &mut App) {
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(820.), px(620.)), cx)),
        ..TitleBar::window_options()
    };
    gpui_kit::open_window(opts, cx, move |window, cx| cx.new(|cx| SettingsView::new(app, window, cx))).detach_and_log_err(cx);
}

/// Shown under Data › Import; mirrors `io::from_markdown` / `io::to_markdown`.
const MD_FORMAT: &str = r#"```markdown
---
title: "Galois groups of cyclotomic fields"
id: 0b6f2c1e-8d3a-4f6e-9a51-2c7d0e4b9f10
created: 2026-12-01T10:00:00.000Z
updated: 2026-12-01T10:20:00.000Z
pinned: false
---

# Galois groups of cyclotomic fields

## User

Why is $[\mathbb{Q}(\zeta_n):\mathbb{Q}] = \varphi(n)$?

## Assistant

Because $\Phi_n$ is irreducible…

## User

> Attachment: notes.pdf

And the Galois group?
```

- **Front matter** (between `---` lines) is required. Every key is optional: `title`, `id` (UUID), `created` / `updated` (RFC 3339), `pinned` (`true`/`false`).
- **Turns** start with a line that is exactly `## User` or `## Assistant`. Everything until the next marker is that message, kept as Markdown (other `##` headings inside a message are fine). Text before the first marker, such as the `# Title` line, is ignored.
- **Same `id`** as an existing chat merges into it. Without an `id`, a chat with the same title and first message is merged instead of duplicated.
- **Timestamps:** messages are spread evenly between `created` and `updated`.
- **Not carried:** branches and attachment files (`> Attachment:` lines stay as text). Use JSON for a lossless copy."#;

const SECTIONS: [(&str, &str); 8] = [
    ("General", "gearshape.2"),
    ("Providers", "arrow.up"),
    ("Distiller", "brain"),
    ("Kernel", "cpu"),
    ("MCP servers", "folder"),
    ("Appearance", "paintpalette"),
    ("Sync", "arrow.clockwise"),
    ("Data", "folder.badge.plus"),
];

/// A settings page: its groups of rows.
type Groups = Vec<SettingGroup>;

/// A setting item's element. The panel is rebuilt every frame and draws each visible item once,
/// so the control built for this frame is handed over on the first call.
fn once(el: impl IntoElement) -> impl Fn(&RenderOptions, &mut Window, &mut App) -> AnyElement + 'static {
    let cell = std::cell::RefCell::new(Some(el.into_any_element()));
    move |_, _, _| cell.borrow_mut().take().unwrap_or_else(|| div().into_any_element())
}

impl SettingsView {
    fn new(app: Entity<Kojiro>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let s = Settings::load(); // fresh: `kojiro mcp` may have edited it
        let mut fonts = cx.text_system().all_font_names();
        fonts.retain(|f| !f.starts_with('.'));
        fonts.sort_unstable();
        fonts.dedup();
        fonts.insert(0, ".SystemUIFont".into()); // the platform UI font
        let pick = |cur: &str, window: &mut Window, cx: &mut Context<Self>| {
            let (fonts, cur) = (fonts.clone(), cur.to_owned());
            cx.new(|cx| {
                let mut st = SelectState::new(SearchableVec::new(fonts), None, window, cx).searchable(true);
                st.set_selected_value(&cur, window, cx);
                st
            })
        };
        let prompt = cx.new(|cx| {
            let mut t = TextareaState::new(window, cx).auto_grow(3, 10).placeholder("Instructions sent with every chat");
            t.set_value(s.system_prompt.clone(), window, cx);
            t
        });
        let palette = [&s.palette.base, &s.palette.accent, &s.palette.editor, &s.palette.panel, &s.palette.text].map(|v| field(v, "#rrggbb", window, cx));
        for f in &palette {
            cx.observe(f, |_, _, cx| cx.notify()).detach(); // live swatches
        }
        let pickers: [Entity<ColorPickerState>; 5] = std::array::from_fn(|i| {
            let v = palette[i].read(cx).value().to_string();
            let start = Hsla::parse_hex(&v).unwrap_or_else(|_| hsla(0., 0., 0., 1.));
            let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(start));
            // A colour picked becomes the field's `#rrggbb`, which is what's saved.
            cx.subscribe_in(&picker, window, move |v: &mut Self, _, ev: &ColorPickerEvent, window, cx| {
                if let ColorPickerEvent::Change(Some(c)) = ev {
                    let hex = c.to_hex();
                    v.palette[i].update(cx, |s, cx| s.set_value(hex, window, cx));
                    cx.notify();
                }
            })
            .detach();
            picker
        });
        let secret = |v: &str, ph: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let v = v.to_owned();
            cx.new(|cx| {
                let mut i = InputState::new(window, cx).placeholder(ph).masked(true);
                i.set_value(v, window, cx);
                i
            })
        };
        let peers = s
            .peers
            .list
            .iter()
            .map(|p| ([field(&p.name, "mac", window, cx), field(&p.url, "ws://mac.local:7790", window, cx), secret(&p.token, "its secret", window, cx)], p.token_env.clone()))
            .collect();
        let mut this = Self {
            panel: cx.new(|cx| SettingsState::new(window, cx)),
            peer_listen: field(s.peers.listen.as_deref().unwrap_or(""), "blank: don't serve (0.0.0.0:7790 to serve)", window, cx),
            peer_token: secret(&s.peers.token, "the secret peers present", window, cx),
            peer_every: field(&s.peers.every_minutes.to_string(), "5", window, cx),
            peer_token_env: s.peers.token_env.clone(),
            peers,
            fonts: [pick(&s.fonts.ui, window, cx), pick(&s.fonts.prose, window, cx), pick(&s.fonts.mono, window, cx)],
            palette,
            pickers,
            size: cx.new(|_| SliderState::new().min(12.).max(22.).step(1.).default_value(s.fonts.size)),
            providers: s.providers.iter().map(|p| provider_form(p, window, cx)).collect(),
            mcp: s.mcp_servers.iter().map(|(n, c)| (field(n, "name", window, cx), field(c, "command and args", window, cx))).collect(),
            new_folder: field("", "New folder", window, cx),
            folders: s.folders.clone(),
            auto_sort: s.auto_sort,
            distill_on: s.distill.enabled,
            distill_engine: match &s.distill.engine {
                Some(crate::store::Engine::Acp { provider }) => DistillEngine::Agent(provider.clone()),
                Some(crate::store::Engine::Openai { .. }) => DistillEngine::Endpoint,
                None => DistillEngine::None,
            },
            distill: {
                let (base, key, model) = match &s.distill.engine {
                    Some(crate::store::Engine::Openai { base, key, model }) => (base.clone(), key.clone(), model.clone()),
                    _ => Default::default(),
                };
                [
                    field(&base, "http://127.0.0.1:1234/v1", window, cx),
                    cx.new(|cx| { let mut i = InputState::new(window, cx).placeholder("API key, if it needs one").masked(true); i.set_value(key, window, cx); i }),
                    field(&model, "a small, cheap model", window, cx),
                    field(&s.distill.quiet_minutes.to_string(), "30", window, cx),
                    field(&s.distill.per_hour.to_string(), "12", window, cx),
                    field(&match s.distill.store() {
                        kojiro_commons::memory::Store::Octobrain { bin } => bin,
                        kojiro_commons::memory::Store::Folder { path } => path.display().to_string(),
                        kojiro_commons::memory::Store::Command { command } => command,
                        kojiro_commons::memory::Store::None => String::new(),
                    }, "octobrain", window, cx),
                ]
            },
            distill_docs: s.distill.documents,
            distill_forget: s.distill.forget_on_delete,
            distill_store: match s.distill.store() {
                kojiro_commons::memory::Store::Octobrain { .. } => "octobrain",
                kojiro_commons::memory::Store::Folder { .. } => "folder",
                kojiro_commons::memory::Store::Command { .. } => "command",
                kojiro_commons::memory::Store::None => "none",
            },
            distill_stats: None,
            kernel_status: None,
            compact_report: None,
            line_height: cx.new(|_| SliderState::new().min(1.1).max(2.0).step(0.05).default_value(s.fonts.line_height)),
            weight: cx.new(|_| SliderState::new().min(300.).max(600.).step(50.).default_value(s.fonts.weight)),
            mono_size: cx.new(|_| SliderState::new().min(10.).max(18.).step(0.5).default_value(s.fonts.mono_size)),
            ui_size: cx.new(|_| SliderState::new().min(10.).max(16.).step(0.5).default_value(s.layout.ui_size)),
            padding: cx.new(|_| SliderState::new().min(0.).max(0.3).step(0.01).default_value(s.layout.padding)),
            composer_pad: cx.new(|_| SliderState::new().min(0.).max(0.4).step(0.01).default_value(s.layout.composer_padding.unwrap_or(s.layout.padding))),
            layout: s.layout.clone(),
            prompt_file: field(&s.system_prompt_file.as_ref().map(|p| p.display().to_string()).unwrap_or_default(), "none", window, cx),
            prompts_dir: field(&s.prompts_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default(), "none", window, cx),
            skills_dir: field(&s.skills_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default(), "none", window, cx),
            dictation_provider: s.dictation.provider.clone(),
            dictation: {
                let (base, key, model) = match &s.dictation.engine {
                    Some(crate::store::Engine::Openai { base, key, model }) => (base.clone(), key.clone(), model.clone()),
                    _ => Default::default(),
                };
                [
                    field(&base, "blank: on this Mac (Apple speech recognition)", window, cx),
                    cx.new(|cx| { let mut i = InputState::new(window, cx).placeholder("API key, if it needs one").masked(true); i.set_value(key, window, cx); i }),
                    field(&model, "whisper-large-v3-turbo", window, cx),
                    field(s.dictation.language.as_deref().unwrap_or(""), "system language (es, en…)", window, cx),
                ]
            },
            sync: {
                let r = s.sync.clone().unwrap_or_default();
                [
                    field(&r.url, "libsql://<db>-<org>.turso.io", window, cx),
                    cx.new(|cx| { let mut i = InputState::new(window, cx).placeholder("database token").masked(true); i.set_value(r.token, window, cx); i }),
                ]
            },
            prompt,
            app,
            embedded: false,
            tab: 0,
            debounce: Debounce::default(),
        };
        this.debounce = Debounce::new(&this.collect(cx));
        // Live apply: poll the form (cheap: a few reads + one small JSON) and apply changes that
        // have settled, so typing a command doesn't respawn the agent per keystroke.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_millis(350)).await;
            if this.update(cx, |v, cx| v.tick(cx)).is_err() {
                break;
            }
        })
        .detach();
        this
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let now = self.collect(cx);
        if let Some(s) = self.debounce.tick(now) {
            self.app.update(cx, |a, cx| a.settings_changed(s, cx));
        }
    }

    fn collect(&self, cx: &App) -> Settings {
        let v = |f: &Field| f.read(cx).value().trim().to_string();
        let mut s = Settings::load();
        s.system_prompt = self.prompt.read(cx).value().to_string();
        s.auto_sort = self.auto_sort;
        s.layout = Layout {
            ui_size: self.ui_size.read(cx).value().start(),
            padding: self.padding.read(cx).value().start(),
            composer_padding: Some(self.composer_pad.read(cx).value().start()),
            ..self.layout.clone()
        };
        s.folders = self.folders.clone();
        let url = v(&self.sync[0]);
        s.sync = (!url.is_empty()).then(|| crate::store::Remote { url, token: v(&self.sync[1]) });
        s.distill = crate::store::Distill {
            enabled: self.distill_on,
            engine: match &self.distill_engine {
                DistillEngine::None => None,
                DistillEngine::Agent(p) => Some(crate::store::Engine::Acp { provider: p.clone() }),
                DistillEngine::Endpoint => Some(crate::store::Engine::Openai { base: v(&self.distill[0]), key: v(&self.distill[1]), model: v(&self.distill[2]) }),
            },
            quiet_minutes: v(&self.distill[3]).parse().unwrap_or(s.distill.quiet_minutes),
            per_hour: v(&self.distill[4]).parse().unwrap_or(s.distill.per_hour),
            documents: self.distill_docs,
            memory: Some({
                let x = v(&self.distill[5]);
                match self.distill_store {
                    "folder" => kojiro_commons::memory::Store::Folder { path: if x.is_empty() { crate::store::dir().join("memories") } else { x.into() } },
                    "command" if !x.is_empty() => kojiro_commons::memory::Store::Command { command: x },
                    "none" | "command" => kojiro_commons::memory::Store::None,
                    _ => kojiro_commons::memory::Store::Octobrain { bin: if x.is_empty() { "octobrain".into() } else { x } },
                }
            }),
            octobrain: s.distill.octobrain.clone(),
            forget_on_delete: self.distill_forget,
        };
        let base = v(&self.dictation[0]);
        s.dictation = crate::store::Dictation {
            engine: (!base.is_empty()).then(|| crate::store::Engine::Openai { base, key: v(&self.dictation[1]), model: Some(v(&self.dictation[2])).filter(|m| !m.is_empty()).unwrap_or_else(|| "whisper-1".into()) }),
            language: Some(v(&self.dictation[3])).filter(|l| !l.is_empty()),
            provider: self.dictation_provider.clone(),
        };
        s.peers = crate::store::Peers {
            listen: Some(v(&self.peer_listen)).filter(|l| !l.is_empty()),
            token: v(&self.peer_token),
            token_env: self.peer_token_env.clone(),
            list: self
                .peers
                .iter()
                .map(|([name, url, token], env)| crate::store::Peer { name: v(name), url: v(url), token: v(token), token_env: env.clone() })
                .filter(|p| !p.name.is_empty() && !p.url.is_empty())
                .collect(),
            every_minutes: v(&self.peer_every).parse().unwrap_or(s.peers.every_minutes),
        };
        let path = |f: &Field| Some(v(f)).filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
        (s.system_prompt_file, s.prompts_dir, s.skills_dir) = (path(&self.prompt_file), path(&self.prompts_dir), path(&self.skills_dir));
        s.providers = self
            .providers
            .iter()
            .map(|p| Provider {
                defaults: if p.acp { p.defaults.clone() } else { Default::default() },
                name: v(&p.name),
                backend: if p.ws {
                    Backend::AcpWs { url: v(&p.f[0]), token: Some(v(&p.f[1])).filter(|t| !t.is_empty()) }
                } else if p.acp {
                    Backend::Acp { command: v(&p.f[0]), cwd: Some(v(&p.f[1])).filter(|d| !d.is_empty()).map(std::path::PathBuf::from), sandbox: p.sandbox }
                } else {
                    Backend::Openai {
                        base: v(&p.f[0]),
                        key: v(&p.f[1]),
                        model: v(&p.f[2]),
                        image_model: Some(v(&p.f[3])).filter(|m| !m.is_empty()),
                        temperature: v(&p.f[4]).parse().ok(),
                        max_tokens: v(&p.f[5]).parse().ok(),
                        extra: Some(v(&p.f[6])).filter(|e| !e.is_empty()),
                    }
                },
            })
            .collect();
        s.active = s.active.min(s.providers.len().saturating_sub(1));
        s.mcp_servers = self.mcp.iter().map(|(n, c)| (v(n), v(c))).filter(|(n, c)| !n.is_empty() && !c.is_empty()).collect();
        let font = |i: usize, cur: &str| self.fonts[i].read(cx).selected_value().cloned().unwrap_or_else(|| cur.to_owned());
        s.fonts.ui = font(0, &s.fonts.ui);
        s.fonts.prose = font(1, &s.fonts.prose);
        s.fonts.mono = font(2, &s.fonts.mono);
        s.fonts.size = self.size.read(cx).value().start();
        s.fonts.line_height = self.line_height.read(cx).value().start();
        s.fonts.weight = self.weight.read(cx).value().start();
        s.fonts.mono_size = self.mono_size.read(cx).value().start();
        let [base, accent, editor, panel, text] = self.palette.each_ref().map(v);
        s.palette = Palette { base, accent, editor, panel, text };
        s
    }

    /// A group of rows, with its caption.
    fn card(title: Option<&'static str>, rows: Vec<SettingItem>, _cx: &App) -> SettingGroup {
        let g = SettingGroup::new().items(rows);
        match title {
            Some(t) => g.title(t),
            None => g,
        }
    }

    /// A row: label and hint, the control beside them (under them when the pane is narrow, which
    /// the panel decides from its width). The label and hint are what search matches.
    fn row(label: impl Into<SharedString>, hint: impl Into<SharedString>, control: impl IntoElement, _cx: &App) -> SettingItem {
        let hint: SharedString = hint.into();
        let item = SettingItem::new(label, SettingField::<SharedString>::render(once(control)));
        if hint.is_empty() { item } else { item.description(hint) }
    }

    /// A full-width row for tall controls (text areas, lists).
    fn block(label: &'static str, hint: &'static str, control: impl IntoElement, cx: &App) -> SettingItem {
        let muted = cx.theme().colors.muted_foreground;
        let el = v_flex()
            .w_full()
            .gap_2()
            .child(v_flex().gap_0p5().child(div().text_sm().child(label)).when(!hint.is_empty(), |d| d.child(div().text_xs().text_color(muted).child(hint))))
            .child(control);
        SettingItem::render(once(el)).keywords([label, hint])
    }

    /// A free-form row (a list entry, a header with its own controls).
    fn item(el: impl IntoElement) -> SettingItem {
        SettingItem::render(once(el))
    }

    /// Path input with a "Choose…" picker.
    fn path_row(&self, id: impl Into<ElementId>, label: &'static str, hint: String, field: &Field, dirs: bool, cx: &mut Context<Self>) -> SettingItem {
        let f = field.clone();
                    let pick = Button::new(id).small().label("Choose…").on_click(cx.listener(move |_, _, window, cx| {
            let rx = cx.prompt_for_paths(PathPromptOptions { files: !dirs, directories: dirs, multiple: false, prompt: None });
            let f = f.clone();
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(Ok(Some(mut paths))) = rx.await
                    && let Some(p) = paths.pop()
                {
                    cx.update(|window, cx| f.update(cx, |s, cx| s.set_value(p.display().to_string(), window, cx))).ok();
                    this.update(cx, |_, cx| cx.notify()).ok();
                }
            })
            .detach();
        }));
        Self::row(label, hint, h_flex().w_full().gap_2().child(div().flex_1().min_w_0().child(Input::new(field).small())).child(pick), cx)
    }

    fn general(&self, cx: &mut Context<Self>) -> Groups {
        let t = cx.theme().clone();
        let presets = crate::skills::presets(Some(std::path::Path::new(&*self.prompts_dir.read(cx).value())));
        let skills = crate::skills::skills(Some(std::path::Path::new(&*self.skills_dir.read(cx).value())));
        let folders: Vec<SettingItem> = self.folders.iter().cloned().enumerate().map(|(i, f)| {
            Self::item(h_flex().w_full().gap_2().items_center()
                .child(Icon::new(sf("folder")).with_size(px(15.)).text_color(t.colors.primary))
                .child(div().flex_1().child(f))
                .child(Button::new(("rmf", i)).ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(move |v, _, _, cx| { v.folders.remove(i); cx.notify() }))))
        }).collect();
        let add_folder = h_flex().w_full().gap_2()
            .child(div().flex_1().child(Input::new(&self.new_folder).small()))
            .child(Button::new("addf").small().label("Add").on_click(cx.listener(|v, _, window, cx| {
                let f = v.new_folder.read(cx).value().trim().to_string();
                if !f.is_empty() && !v.folders.contains(&f) {
                    v.folders.push(f);
                }
                v.new_folder.update(cx, |s, cx| s.set_value("", window, cx));
                cx.notify();
            })));
        let add_folder = Self::item(add_folder);
        vec![
            Self::card(Some("System prompt"), vec![
                Self::block("Inline prompt", "Used when no file or preset is selected.", Textarea::new(&self.prompt), cx),
                self.path_row("pick-pf", "Prompt file", "Overrides the inline prompt when set.".into(), &self.prompt_file, false, cx),
                self.path_row("pick-pd", "Prompts folder", format!("Each .md is a preset you can pick in the prompt bar · {} found", presets.len()), &self.prompts_dir, true, cx),
            ], cx),
            Self::card(Some("Skills"), vec![
                self.path_row("pick-sd", "Skills folder", format!("<skill>/SKILL.md · offered via load_skill and /commands · {} found", skills.len()), &self.skills_dir, true, cx),
            ], cx),
            Self::card(Some("Chats"), vec![
                Self::row("Auto-sort new chats", "After the first reply the model titles the chat and files it into a folder.",
                    Switch::new("auto").checked(self.auto_sort).on_change(cx.listener(|v, b: &bool, _, cx| { v.auto_sort = *b; cx.notify() })), cx),
                Self::row("Enter sends", "Otherwise ⌘Enter sends and Enter adds a line.",
                    Switch::new("enter").checked(self.layout.send_on_enter).on_change(cx.listener(|v, b: &bool, _, cx| { v.layout.send_on_enter = *b; cx.notify() })), cx),
            ], cx),
            Self::card(Some("Folders"), folders.into_iter().chain([add_folder]).collect(), cx),
            Self::card(Some("Dictation"), vec![
                {
                    // An OpenAI-compatible provider's account, whichever provider chats.
                    let names: Vec<String> = self.providers.iter().filter(|p| !p.acp).map(|p| p.name.read(cx).value().to_string()).collect();
                    let cur = self.dictation_provider.clone().unwrap_or_else(|| "Endpoint below".into());
                    let me = cx.entity();
                    let pick = Button::new("dict-provider").small().label(cur).dropdown_menu(move |mut m, _, _| {
                        for name in std::iter::once(None).chain(names.iter().cloned().map(Some)) {
                            let (me, label) = (me.clone(), name.clone().unwrap_or_else(|| "Endpoint below".into()));
                            m = m.item(gpui_kit::component::menu::PopupMenuItem::new(label).on_click(move |_, _, cx| me.update(cx, |v, cx| { v.dictation_provider = name.clone(); cx.notify() })));
                        }
                        m
                    });
                    Self::row("Transcribe with", "A provider's account (its URL and key), whichever provider chats; the model below, else whisper-1.", pick, cx)
                },
                Self::row("Transcription endpoint", "OpenAI-compatible /audio/transcriptions: whisper.cpp's server, mlx-audio, Speaches, OpenAI. Blank: recognized on this Mac.",
                    div().w_full().child(Input::new(&self.dictation[0]).small()), cx),
                Self::row("API key", "", div().w_full().child(Input::new(&self.dictation[1]).small()), cx),
                Self::row("Model", "", div().w_full().child(Input::new(&self.dictation[2]).small()), cx),
                Self::row("Language", "Two letters; blank uses the system's (or the model guesses).", div().w_full().child(Input::new(&self.dictation[3]).small()), cx),
            ], cx),
        ]
    }

    /// The distiller: what turns quiet chats into Octobrain memories, and what it has done.
    fn distiller(&mut self, cx: &mut Context<Self>) -> Groups {
        let t = cx.theme().clone();
        if self.distill_stats.as_ref().is_none_or(|(at, _)| at.elapsed() > std::time::Duration::from_secs(30))
            && let Some(kojiro_commons::proto::Resp::DistillStats(st)) = super::ask(kojiro_commons::proto::Req::DistillStats) {
                self.distill_stats = Some((std::time::Instant::now(), st));
            }
        let agents: Vec<String> = Settings::load().providers.iter().filter(|p| p.backend.is_acp()).map(|p| p.name.clone()).collect();
        let choice = |id: String, label: String, on: bool, pick: DistillEngine| {
            Button::new(SharedString::from(id)).small().label(label).when(on, |b| b.primary()).on_click(cx.listener(move |v, _, _, cx| { v.distill_engine = pick.clone(); cx.notify() }))
        };
        let mut engines = vec![choice("de-none".into(), "None".into(), self.distill_engine == DistillEngine::None, DistillEngine::None)];
        for a in &agents {
            engines.push(choice(format!("de-{a}"), a.clone(), self.distill_engine == DistillEngine::Agent(a.clone()), DistillEngine::Agent(a.clone())));
        }
        engines.push(choice("de-endpoint".into(), "Endpoint".into(), self.distill_engine == DistillEngine::Endpoint, DistillEngine::Endpoint));
        let mut rows = vec![
            Self::row("Distill quiet chats", "A chat that went quiet becomes Octobrain memories (facts, decisions, preferences) and notes (reusable knowledge).",
                Switch::new("distill-on").checked(self.distill_on).on_change(cx.listener(|v, b: &bool, _, cx| { v.distill_on = *b; cx.notify() })), cx),
            Self::row("Engine", "A cheap model is enough: an agent you added, or any OpenAI-compatible endpoint.", h_flex().gap_1().flex_wrap().justify_end().children(engines), cx),
        ];
        if self.distill_engine == DistillEngine::Endpoint {
            rows.push(Self::row("Endpoint", "", div().w_full().child(Input::new(&self.distill[0]).small()), cx));
            rows.push(Self::row("API key", "", div().w_full().child(Input::new(&self.distill[1]).small()), cx));
            rows.push(Self::row("Model", "", div().w_full().child(Input::new(&self.distill[2]).small()), cx));
        }
        let pacing = vec![
            Self::row("Quiet for", "Minutes without a new message before a chat is distilled.", div().w(px(90.)).child(Input::new(&self.distill[3]).small()), cx),
            Self::row("Chats per hour", "At most this many: older chats are worked through slowly.", div().w(px(90.)).child(Input::new(&self.distill[4]).small()), cx),
            Self::row("Notes from documents", "Fully read files of the knowledge folders become notes too (a call per few pages).",
                Switch::new("distill-docs").checked(self.distill_docs).on_change(cx.listener(|v, b: &bool, _, cx| { v.distill_docs = *b; cx.notify() })), cx),
            Self::row("Forget with the chat", "Deleting a chat forgets the memories only it held; memories another chat merged into stay.",
                Switch::new("distill-forget").checked(self.distill_forget).on_change(cx.listener(|v, b: &bool, _, cx| { v.distill_forget = *b; cx.notify() })), cx),
            {
                // Where memories go: kojiro keeps them all; the store receives adds, updates and forgets.
                const KINDS: [(&str, &str, &str); 4] = [
                    ("octobrain", "Octobrain", "The octobrain binary"),
                    ("folder", "Markdown folder", "A folder: one .md per memory, with front matter"),
                    ("command", "Command", "A program: one JSON request on stdin, a JSON reply on stdout (see commons/src/memory.rs)"),
                    ("none", "kojiro only", "Memories stay in kojiro"),
                ];
                let (_, label, hint) = KINDS.iter().find(|k| k.0 == self.distill_store).copied().unwrap_or(KINDS[0]);
                let me = cx.entity();
                let pick = Button::new("mem-store").small().label(label).dropdown_menu(move |mut m, _, _| {
                    for (k, l, _) in KINDS {
                        let me = me.clone();
                        m = m.item(gpui_kit::component::menu::PopupMenuItem::new(l).on_click(move |_, _, cx| me.update(cx, |v, cx| { v.distill_store = k; cx.notify() })));
                    }
                    m
                });
                Self::row("Memory store", hint, h_flex().w_full().gap_2().child(pick).when(self.distill_store != "none", |d| d.child(div().flex_1().child(Input::new(&self.distill[5]).small()))), cx)
            },
        ];
        let stats = match self.distill_stats.as_ref().map(|(_, s)| s.clone()) {
            None => vec![Self::row("Activity", "The kernel didn't answer.", div(), cx)],
            Some(st) => {
                let count = |op: &str| st.ops.iter().find(|(o, ..)| o == op).map_or((0, 0), |(_, all, week)| (*all, *week));
                let (add, upd, fgt, skip, err) = (count("add"), count("update"), count("forget"), count("skip"), count("error"));
                let max = st.daily.iter().copied().max().unwrap_or(0).max(1);
                let spark: String = st.daily.iter().map(|n| ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][(n * 7 / max).min(7)]).collect();
                let ago = |t: u64| super::ago(t).to_string();
                let mut rows = vec![
                    Self::row("Kept", format!("{} memories · {} notes · from {} chats", st.memories, st.notes, st.chats), div(), cx),
                    Self::row("Last 7 days", format!("{} added · {} updated · {} forgotten · {} skipped · {} errors", add.1, upd.1, fgt.1, skip.1, err.1), div(), cx),
                    Self::row("All time", format!("{} added · {} updated · {} forgotten · {} skipped", add.0, upd.0, fgt.0, skip.0), div(), cx),
                    Self::row("Added per day", "The last two weeks.", div().font_family(t.mono_font_family.clone()).text_color(t.colors.primary).child(spark), cx),
                    Self::row("Last run", st.last.map_or("never".to_string(), ago), div(), cx),
                ];
                if let Some((at, e)) = &st.last_error {
                    rows.push(Self::row("Last error", format!("{} · {e}", ago(*at)), div(), cx));
                }
                if !st.recent.is_empty() {
                    let lines = st.recent.iter().take(8).map(|(at, op, title)| {
                        h_flex().gap_2().text_xs()
                            .child(div().w(px(56.)).flex_none().text_color(t.colors.muted_foreground).child(ago(*at)))
                            .child(div().w(px(56.)).flex_none().text_color(if op == "error" { t.colors.danger } else { t.colors.primary }).child(op.clone()))
                            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                    });
                    rows.push(Self::block("Latest", "", v_flex().gap_1().children(lines), cx));
                }
                rows.push(Self::row("", "", Button::new("distill-refresh").small().ghost().label("Refresh").on_click(cx.listener(|v, _, _, cx| { v.distill_stats = None; cx.notify() })), cx));
                rows
            }
        };
        vec![Self::card(Some("Distiller"), rows, cx), Self::card(Some("Pacing and memory"), pacing, cx), Self::card(Some("Activity"), stats, cx)]
    }

    /// What the kernel does in the background, each job with its state.
    fn kernel(&mut self, cx: &mut Context<Self>) -> Groups {
        use kojiro_commons::proto::{Req, Resp};
        let t = cx.theme().clone();
        if self.kernel_status.as_ref().is_none_or(|(at, _)| at.elapsed() > std::time::Duration::from_secs(5)) {
            if let Some(Resp::Status(st)) = super::ask(Req::Status) {
                self.kernel_status = Some((std::time::Instant::now(), st));
            }
            // Repaint while the section shows, so the counts move.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        let Some((_, st)) = self.kernel_status.clone() else {
            return vec![Self::card(Some("Kernel"), vec![Self::row("Not running", "The app starts it when it needs it.", div(), cx)], cx)];
        };
        let mb = |b: u64| format!("{:.1} MB", b as f64 / 1e6);
        let up = kojiro_commons::store::now().saturating_sub(st.started);
        let act = |id: &'static str, label: &'static str, req: fn() -> Req| Button::new(id).small().label(label).on_click(move |_, _, _| super::tell(req()));
        let note = |s: &str| div().text_xs().text_color(t.colors.muted_foreground).child(s.to_string());
        vec![
            Self::card(Some("Process"), vec![
                Self::row("Running", format!("pid {} · for {}h {:02}m", st.pid, up / 3600, up / 60 % 60), div(), cx),
                Self::row("Storage", format!("database {} · attachments {} · read pages {}", mb(st.db_bytes), mb(st.files_bytes), mb(st.docs_bytes)), div(), cx),
                Self::row("Chats", format!("{}{}", st.chats, if st.live.is_empty() { String::new() } else { format!(" · {} generating now", st.live.len()) }), div(), cx),
            ], cx)
            .description("One background process owns the database. The app, the TUI, the CLI, and Claude Code's hooks all talk to it, and it keeps working when they close."),
            Self::card(Some("Conversations from your harnesses"), vec![
                Self::block("Watched", "Claude Code and octomind sessions are imported as they're written; a resumed session merges into its chat.", v_flex().gap_0p5().children(st.watched.iter().map(|w| note(w))), cx),
                Self::row("Not imported yet", format!("{} sessions (Review them in the sidebar's Found banner)", st.found), act("k-rescan", "Rescan now", || Req::Scan), cx),
            ], cx),
            Self::card(Some("Semantic search"), vec![
                Self::row(
                    "Embeddings",
                    if st.embed_on { format!("{} messages embedded · {} waiting (worked through in small batches)", st.embedded.0, st.embedded.1) } else { "Off (settings.json › embed)".into() },
                    div(),
                    cx,
                ),
            ], cx),
            Self::card(Some("Knowledge folders"), vec![
                Self::row(
                    "Reading",
                    format!("{} folders · {} pages read · {} waiting. Only files you ask for are read: text layer, or a vision model for scans and formulas, then embedded.", st.roots, st.reading.0, st.reading.1),
                    div(),
                    cx,
                ),
            ], cx),
            Self::card(Some("Distiller"), vec![Self::row("State", st.distill.clone(), div(), cx)], cx),
            Self::card(Some("Maintenance"), vec![
                Self::row(
                    "Daily",
                    "Drops what deleted chats and documents left behind (vectors, pages, distilled knowledge, unused attachments), trims the distiller's log, and folds the WAL back.",
                    Button::new("k-compact").small().label("Compact now").on_click(cx.listener(|v, _, _, cx| {
                        v.compact_report = match super::ask(Req::Compact) {
                            Some(Resp::Text(r)) => Some(r),
                            Some(Resp::Err(e)) => Some(format!("failed: {e}")),
                            _ => None,
                        };
                        v.kernel_status = None;
                        cx.notify();
                    })),
                    cx,
                ),
                Self::row(
                    "Last run",
                    match (&self.compact_report, &st.maintained) {
                        (Some(r), _) => format!("just now · {r}"),
                        (None, Some((at, r))) => format!("{} · {r}", super::ago(*at)),
                        (None, None) => "not yet (an hour after the kernel starts, then daily)".into(),
                    },
                    div(),
                    cx,
                ),
            ], cx),
            Self::card(Some("Sync"), vec![
                Self::row("Turso Cloud", if st.synced { "Pushes on save, pulls every minute." } else { "Local only (Settings › Data to set it up)." }, act("k-sync", "Sync now", || Req::Sync), cx),
            ], cx),
        ]
    }

    fn providers(&self, cx: &mut Context<Self>) -> Groups {
        let t = cx.theme().clone();
        let app = self.app.read(cx);
        let (state, active_cmd) = (app.acp_state.clone(), app.acp.as_ref().map(|a| a.command.clone()));
        let mut cards: Groups = self.providers.iter().enumerate().map(|(i, p)| {
            let labels: &[(&'static str, &'static str)] = if p.ws {
                &[("Agent URL", "ws:// or wss:// — e.g. a `kojiro bridge` running on your Mac"), ("Token", "Bearer token configured on the bridge")]
            } else if p.acp {
                &[("Agent command", "Spawned over stdio, e.g. octomind acp")]
            } else {
                &[("Base URL", "OpenAI-compatible endpoint"), ("API key", ""), ("Chat model", ""), ("Image model", "Optional, for image generation"),
                  ("Temperature", "Blank = provider default"), ("Max tokens", "Blank = provider default"), ("Extra request JSON", "Merged into every request")]
            };
            let head = Self::item(h_flex().w_full().gap_2().items_center()
                .child(div().flex_1().child(Input::new(&p.name).small()))
                .child(div().px_2().py_0p5().rounded_md().bg(t.colors.background).text_xs().text_color(t.colors.muted_foreground).child(if p.ws { "ACP · WebSocket" } else if p.acp { "ACP agent" } else { "OpenAI-compatible" }))
                .child(Button::new(("rmp", i)).ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(move |v, _, _, cx| { v.providers.remove(i); cx.notify() }))));
            let mut rows = vec![head];
            rows.extend(labels.iter().zip(&p.f).map(|((l, h), f)| Self::row(*l, *h, div().w_full().child(Input::new(f).small()), cx)));
            if p.acp && !p.ws {
                rows.push(self.path_row(("pick-cwd", i), "Working directory", "Where sessions start. Blank: a scratch folder of its own under $TMPDIR.".into(), &p.f[1], true, cx));
                rows.push(Self::row("Sandbox", "File writes only in the working dir, temp and the agent's own config; reads and network allowed. macOS sandbox-exec, Linux bubblewrap (bwrap).",
                    Switch::new(("sandbox", i)).checked(p.sandbox).on_change(cx.listener(move |v, b: &bool, _, cx| { v.providers[i].sandbox = *b; cx.notify() })), cx));
            }
            // Live view of the connected agent (what the protocol exposes).
            let live = active_cmd.as_deref().is_some_and(|k| if p.ws { k == format!("ws|{}", p.f[0].read(cx).value()) } else { k.starts_with(&format!("{}|", p.f[0].read(cx).value())) });
            if p.acp && live {
                let status = match (&state.error, state.connected) {
                    (Some(e), _) => format!("Error: {e}"),
                    (None, true) => format!("{} {} · connected", state.name, state.version),
                    _ => "Connecting…".into(),
                };
                let app = self.app.clone();
                rows.push(Self::row("Agent", status, Button::new(("reconnect", i)).small().label("Reconnect")
                    .on_click(move |_, _, cx| app.update(cx, |a, cx| { a.acp = None; a.ensure_acp(cx) })), cx));
                let modes = if state.modes.is_empty() { "Not offered by this agent".into() } else { state.modes.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(" · ") };
                rows.push(Self::row("Modes", "Switch from the prompt bar", div().text_xs().text_color(t.colors.muted_foreground).child(modes), cx));
                // Defaults for the agent's choices (model, effort…): new sessions start with them.
                for o in &state.config {
                    let crate::acp::ConfigValue::Select { options, .. } = &o.value else { continue };
                    let cur = p.defaults.get(&o.id).and_then(|v| v.as_str()).and_then(|id| options.iter().find(|c| c.id == id)).map_or("Agent's default".to_string(), |c| c.name.clone());
                    let (opts, id, me) = (options.clone(), o.id.clone(), cx.entity());
                    let pick = Button::new(SharedString::from(format!("def-{i}-{}", o.id))).small().label(cur).dropdown_menu(move |mut m, _, _| {
                        for c in std::iter::once(None).chain(opts.iter().map(Some)) {
                            let (me, id, val, label) = (me.clone(), id.clone(), c.map(|c| c.id.clone()), c.map_or("Agent's default".to_string(), |c| c.name.clone()));
                            m = m.item(gpui_kit::component::menu::PopupMenuItem::new(label).on_click(move |_, _, cx| me.update(cx, |v, cx| {
                                match &val {
                                    Some(x) => drop(v.providers[i].defaults.insert(id.clone(), serde_json::Value::String(x.clone()))),
                                    None => drop(v.providers[i].defaults.remove(&id)),
                                }
                                cx.notify();
                            })));
                        }
                        m
                    });
                    rows.push(Self::row(SharedString::from(format!("Default {}", o.name.to_lowercase())), "New sessions start with it", pick, cx));
                }
                let cfg = if state.config.is_empty() { "Not offered by this agent".into() } else { state.config.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(" · ") };
                rows.push(Self::row("Config options", "Change from the prompt bar", div().text_xs().text_color(t.colors.muted_foreground).child(cfg), cx));
                rows.push(Self::block("Slash commands", "Type / in the prompt bar", h_flex().flex_wrap().gap_1().children(state.commands.iter().map(|c| {
                    div().px_1p5().py_0p5().rounded_sm().bg(t.colors.background).text_xs().font_family(t.mono_font_family.clone()).child(format!("/{}", c.name))
                })), cx));
            }
            Self::card(None, rows, cx)
        }).collect();
        let add = |acp: bool, ws: bool| {
            cx.listener(move |v: &mut Self, _, window, cx| {
                let p = Provider {
                    defaults: Default::default(),
                    name: if ws { "Remote agent" } else if acp { "Agent" } else { "OpenAI" }.into(),
                    backend: if ws {
                        Backend::AcpWs { url: "ws://127.0.0.1:7777".into(), token: None }
                    } else if acp {
                        Backend::Acp { command: "claude-agent-acp".into(), cwd: None, sandbox: true }
                    } else {
                        Backend::Openai { base: "https://api.openai.com/v1".into(), key: String::new(), model: "gpt-5".into(), image_model: Some("gpt-image-1".into()), temperature: None, max_tokens: None, extra: None }
                    },
                };
                v.providers.push(provider_form(&p, window, cx));
                cx.notify();
            })
        };
        cards.push(Self::card(Some("Add a provider"), vec![Self::item(
            h_flex().gap_2().flex_wrap()
                .child(Button::new("addoa").small().icon(sf("plus")).label("OpenAI-compatible").on_click(add(false, false)))
                .child(Button::new("addacp").small().icon(sf("plus")).label("ACP agent").on_click(add(true, false)))
                .child(Button::new("addws").small().icon(sf("plus")).label("ACP over WebSocket").on_click(add(true, true))),
        )], cx));
        cards
    }

    fn mcp(&self, cx: &mut Context<Self>) -> Groups {
        let rows: Vec<SettingItem> = self.mcp.iter().enumerate().map(|(i, (n, c))| {
            Self::item(h_flex().w_full().gap_2()
                .child(div().w(px(150.)).child(Input::new(n).small()))
                .child(div().flex_1().child(Input::new(c).small()))
                .child(Button::new(("rmm", i)).ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(move |v, _, _, cx| { v.mcp.remove(i); cx.notify() }))))
        }).collect();
        let add = Self::item(Button::new("addm").small().icon(sf("plus")).label("Add server").on_click(cx.listener(|v, _, window, cx| {
            v.mcp.push((field("", "name", window, cx), field("", "command and args", window, cx)));
            cx.notify();
        })));
        vec![Self::card(Some("Stdio servers"), rows.into_iter().chain([add]).collect(), cx)
            .description("Their tools are offered to OpenAI-compatible models, and they are handed to ACP agents on session start. Add `kojiro mcp` to let a model manage these settings.")]
    }

    /// Peer sync: this kernel serving others, and the kernels it syncs with (the iPhone dials the
    /// Mac's `kojiro sync serve`).
    fn sync(&self, cx: &mut Context<Self>) -> Groups {
        let peers: Vec<SettingItem> = self.peers.iter().enumerate().map(|(i, ([name, url, token], _))| {
            Self::item(h_flex().w_full().gap_2()
                .child(div().w(px(110.)).child(Input::new(name).small()))
                .child(div().flex_1().min_w_0().child(Input::new(url).small()))
                .child(div().w(px(130.)).child(Input::new(token).small()))
                .child(Button::new(("rmpeer", i)).ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(move |v, _, _, cx| { v.peers.remove(i); cx.notify() }))))
        }).collect();
        let add = Self::item(Button::new("addpeer").small().icon(sf("plus")).label("Add a kernel").on_click(cx.listener(|v, _, window, cx| {
            v.peers.push(([field("", "name", window, cx), field("", "ws://mac.local:7790", window, cx), field("", "its secret", window, cx)], None));
            cx.notify();
        })));
        let now = Button::new("peer-sync-now").small().label("Sync now").on_click(|_, _, _| super::tell(kojiro_commons::proto::Req::PeerSync(None)));
        vec![
            Self::card(Some("Kernels to sync with"), peers.into_iter().chain([add]).collect(), cx)
                .description("Another kernel's `kojiro sync serve` address and its secret. Chats merge both ways without a server in the middle (Loro CRDT); this device only dials out."),
            Self::card(Some("Serve"), vec![
                Self::row("Listen on", "Let other kernels sync with this one, e.g. 0.0.0.0:7790 or a Tailscale address. Blank: don't serve.", div().w_full().child(Input::new(&self.peer_listen).small()), cx),
                Self::row("Secret", "What peers present when they connect. Required unless listening on loopback.", div().w_full().child(Input::new(&self.peer_token).small()), cx),
            ], cx),
            Self::card(Some("Schedule"), vec![
                Self::row("Every", "Minutes between syncs when nothing changed (also on start and a few seconds after a change).", div().w(px(90.)).child(Input::new(&self.peer_every).small()), cx),
                Self::row("Now", "With every kernel above.", now, cx),
            ], cx),
        ]
    }

    fn data(&self, cx: &mut Context<Self>) -> Groups {
        let app = self.app.clone();
        let act = |id: &'static str, label: &'static str, f: fn(&mut Kojiro, &mut Context<Kojiro>)| {
            let app = app.clone();
            Button::new(id).small().label(label).on_click(move |_, _, cx| app.update(cx, f))
        };
        let d = dir();
        let open = Button::new("open-dir").small().label("Open").on_click({ let d = d.clone(); move |_, _, cx| cx.open_with_system(&d) });
        vec![
            Self::card(Some("Import"), vec![
                Self::row("Import chats", "Markdown (.md, format below), kojiro JSON (.json, lossless), or whole folders (recursive; dot-folders skipped). Re-imports merge: nothing is duplicated, new messages are added.", act("imp", "Import…", |a, cx| a.import_chats(cx)), cx),
                Self::block("Markdown format", "One file per chat, one linear thread. Same layout as Markdown export, so exports round-trip.",
                    div().text_size(px(12.)).child(TextView::markdown("md-format", MD_FORMAT)), cx),
            ], cx),
            Self::card(Some("Export"), vec![
                Self::row("All chats as Markdown", "Current branch of each chat", act("exm", "Export…", |a, cx| a.export_markdown(true, cx)), cx),
                Self::row("Current chat as Markdown", "", act("exc", "Export…", |a, cx| a.export_markdown(false, cx)), cx),
                Self::row("All chats as JSON", "Lossless: every branch", act("exj", "Export…", |a, cx| a.export_json(cx)), cx),
            ], cx),
            Self::card(Some("Sync"), vec![
                Self::row("Turso Cloud database", "Embedded replica over TLS; chats push on save and pull every minute. Applies on next launch.",
                    div().w_full().child(Input::new(&self.sync[0]).small()), cx),
                Self::row("Auth token", "turso db tokens create <db>", div().w_full().child(Input::new(&self.sync[1]).small()), cx),
                Self::row("Status", if crate::db::synced() { "Syncing (kojiro-sync.db)" } else { "Local only" },
                    act("sync-now", "Sync now", |a, cx| a.sync_now(cx)), cx),
            ], cx),
            Self::card(Some("Storage"), vec![
                Self::row("Data folder", format!("{} · kojiro.db, settings.json, files/", d.display()), open, cx),
            ], cx),
        ]
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Groups {
        let t = cx.theme().clone();
        let preview = self.fonts[1].read(cx).selected_value().cloned().unwrap_or_default();
        let size = self.size.read(cx).value().start();
        let (lh, wt, ms) = (self.line_height.read(cx).value().start(), self.weight.read(cx).value().start(), self.mono_size.read(cx).value().start());
        let (ui_size, pad) = (self.ui_size.read(cx).value().start(), self.padding.read(cx).value().start());
        let font = |i: usize, l: &'static str, h: &'static str, cx: &App| Self::row(l, h, div().w_full().child(Select::new(&self.fonts[i]).small().search_placeholder("Search fonts").menu_max_h(rems(20.))), cx);
        let slider = |s: &Entity<SliderState>, v: String| h_flex().w_full().gap_3().child(div().flex_1().child(Slider::new(s))).child(div().w(px(64.)).text_right().text_xs().font_family(t.mono_font_family.clone()).child(v));
        const KEYS: [(&str, &str); 5] = [
            ("Base", "Selection and active rows"),
            ("Accent", "Links, buttons, assistant marks"),
            ("Editor background", "Conversation canvas"),
            ("Panel background", "Sidebar, bubbles, composer"),
            ("Text", "Body text and math"),
        ];
        // Each colour: gpui-kit's colour picker (swatch, hue/saturation/lightness, hex), and its hex.
        let colors: Vec<SettingItem> = KEYS.iter().zip(self.palette.iter().zip(&self.pickers)).enumerate().map(|(i, ((name, hint), (f, picker)))| {
            Self::row(*name, *hint, h_flex().gap_2().items_center()
                .child(ColorPicker::new(picker).small().accessibility_label(*name))
                .child(div().w(px(110.)).child(Input::new(f).small()))
                .id(("color", i)), cx)
        }).collect();
        let presets: Vec<_> = PRESETS.iter().enumerate().map(|(i, (name, cols))| {
            let cols = *cols;
            Button::new(("preset", i)).small().label(*name).on_click(cx.listener(move |v, _, w, cx| {
                for ((f, p), c) in v.palette.iter().zip(&v.pickers).zip(cols) {
                    f.update(cx, |s, cx| s.set_value(c, w, cx));
                    if let Ok(h) = Hsla::parse_hex(c) {
                        p.update(cx, |s, cx| s.set_value(h, w, cx));
                    }
                }
                cx.notify();
            }))
        }).collect();
        let toggle = |id: &'static str, label: &'static str, hint: &'static str, on: bool, set: fn(&mut Layout, bool), cx: &mut Context<Self>| {
            Self::row(label, hint, Switch::new(id).checked(on).on_change(cx.listener(move |v, b: &bool, _, cx| { set(&mut v.layout, *b); cx.notify() })), cx)
        };
        vec![
            Self::card(Some("Layout"), vec![
                Self::row("Interface size", "Sidebar, tabs, menus", slider(&self.ui_size, format!("{ui_size}px")), cx),
                Self::row("Chat side padding", "0 = full width · ⌥⌘C toggles", slider(&self.padding, if pad <= 0.001 { "full".into() } else { format!("{:.0}%", pad * 100.) }), cx),
                Self::row("Prompt bar width", "Side padding of the prompt bar", slider(&self.composer_pad, { let c = self.composer_pad.read(cx).value().start(); if c <= 0.001 { "full".into() } else { format!("{:.0}% each side", c * 100.) } }), cx),
                toggle("bubbles", "Message bubbles", "Your messages in rounded bubbles", self.layout.bubbles, |l, b| l.bubbles = b, cx),
                toggle("timestamps", "Timestamps", "Relative time under each message", self.layout.timestamps, |l, b| l.timestamps = b, cx),
            ], cx),
            Self::card(Some("Typography"), vec![
                font(0, "Interface font", "", cx),
                font(1, "Message font", "", cx),
                font(2, "Code font", "", cx),
                Self::row("Message size", "Also used by the prompt bar", slider(&self.size, format!("{size}px")), cx),
                Self::row("Line height", "Spacing between message lines", slider(&self.line_height, format!("{:.2}×", lh)), cx),
                Self::row("Message weight", "300 light · 400 regular · 500 medium", slider(&self.weight, format!("{:.0}", wt)), cx),
                Self::row("Code size", "Code blocks and inline code", slider(&self.mono_size, format!("{ms}px")), cx),
                Self::block("Preview", "", div().p_3().rounded_md().bg(t.colors.background).font_family(preview).text_size(px(size)).line_height(relative(lh)).font_weight(FontWeight(wt)).child(
                    TextView::markdown("font-preview", "Let $K/\\mathbb{Q}$ be the splitting field of $p$; then $[K:\\mathbb{Q}] \\mid n!$ — **bold**, *italic*, `code`.")
                        .plugin(super::math::Inline).plugin(super::math::Block),
                ), cx),
            ], cx),
            Self::card(Some("Theme"), std::iter::once(Self::block("Themes", "Default keeps the current look; OLED Black uses true black for OLED screens. Fine-tune below.", h_flex().gap_2().flex_wrap().children(presets), cx)).chain(colors).collect(), cx),
        ]
    }

    /// Section `i`'s groups.
    fn page(&mut self, i: usize, cx: &mut Context<Self>) -> Groups {
        match i {
            0 => self.general(cx),
            1 => self.providers(cx),
            2 => self.distiller(cx),
            3 => self.kernel(cx),
            4 => self.mcp(cx),
            5 => self.appearance(cx),
            6 => self.sync(cx),
            _ => self.data(cx),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let _ = window;
        if self.embedded {
            // The page the chips picked, through the same panel without its sidebar.
            let tab = self.tab.min(SECTIONS.len() - 1);
            let (name, icon) = SECTIONS[tab];
            let groups = self.page(tab, cx);
            let content = div().flex_1().min_h_0().child(
                Panel::new("kojiro-settings-touch").sidebar_width(px(0.)).sidebar_size_range(px(0.)..px(0.)).page(SettingPage::new(name).icon(sf(icon)).groups(groups)),
            );
            // Touch layout: header with Done, sections as a scrollable chip row, full-width content.
            let app = self.app.clone();
            let chips = SECTIONS.iter().enumerate().map(|(i, (name, icon))| {
                h_flex().id(("chip", i)).flex_none().gap_1p5().px_3().py_1p5().rounded_full().cursor_pointer()
                    .bg(if self.tab == i { t.colors.sidebar_accent } else { t.colors.muted })
                    .child(sf(icon).with_size(px(15.))).child(*name)
                    .on_click(cx.listener(move |v, _, _, cx| { v.tab = i; cx.notify() }))
            });
            // On a Mac (the phone layout tried on desktop) the traffic lights sit top-left.
            let lights = if cfg!(target_os = "macos") { 78. } else { 12. };
            return v_flex()
                .size_full()
                .overflow_hidden()
                .bg(t.colors.background)
                .text_color(t.colors.foreground)
                .text_sm()
                .child(
                    super::titlebar(h_flex().id("settings-top").h(px(52.)).pl(px(lights)).pr(px(12.)).items_center().gap_2())
                        .child(div().flex_1().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child("Settings"))
                        .child(super::liquid(div().id("done").h(px(36.)).px(px(16.)).rounded_full().flex().items_center().cursor_pointer().text_color(t.colors.primary).font_weight(FontWeight::SEMIBOLD).active(|s| s.opacity(0.6)), &t)
                            .child("Done")
                            .on_click(move |_, _, cx| app.update(cx, |a, cx| a.close_settings(cx)))),
                )
                .child(h_flex().id("chips").w_full().min_w_0().flex_none().gap_2().px_3().py_2().overflow_x_scroll().children(chips))
                .child(content)
                .into_any_element();
        }
        // The desktop window: gpui-kit's settings panel, every section a page (search covers them all).
        let pages: Vec<SettingPage> = (0..SECTIONS.len())
            .map(|i| {
                let (name, icon) = SECTIONS[i];
                SettingPage::new(name).icon(sf(icon)).groups(self.page(i, cx))
            })
            .collect();
        v_flex()
            .size_full()
            .bg(t.colors.background)
            .text_color(t.colors.foreground)
            .text_sm()
            .child(TitleBar::new().child(div().text_sm().text_color(t.colors.muted_foreground).child("Settings")))
            .child(div().flex_1().min_h_0().child(Panel::new("kojiro-settings").sidebar_width(px(200.)).state(&self.panel).pages(pages)))
            .into_any_element()
    }
}
