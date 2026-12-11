//! Settings dialog: General · Providers · MCP · Appearance · Data. Changes apply as you make them
//! (debounced: a value is applied once it has been stable for one tick).

use crate::ui::sf::sf;
use gpui_kit::{
    component::{
        ActiveTheme, Icon, Sizable, TitleBar, h_flex, v_flex,
        button::{Button, ButtonVariants},
        input::{Input, InputState, Textarea, TextareaState},
        searchable_list::SearchableVec,
        select::{Select, SelectState},
        slider::{Slider, SliderState},
        switch::Switch,
        text::TextView,
    },
    *,
};

use gpui_kit::prelude::FluentBuilder;

use super::Kojiro;
use crate::store::{Backend, Layout, Palette, Provider, Settings, dir, hex};

type Field = Entity<InputState>;
type FontPick = Entity<SelectState<SearchableVec<String>>>;

struct ProviderForm {
    acp: bool,
    /// ACP over WebSocket: f[0] url, f[1] token.
    ws: bool,
    /// ACP only: run under sandbox-exec (writes confined to the working dir).
    sandbox: bool,
    name: Field,
    /// OpenAI: base, key, model, image model, temperature, max tokens, extra JSON. ACP: command in [0].
    f: [Field; 7],
}

pub struct SettingsView {
    app: Entity<Kojiro>,
    /// Rendered inside the main window (phone/tablet) rather than in its own window.
    embedded: bool,
    tab: usize,
    auto_sort: bool,
    folders: Vec<String>,
    prompt: Entity<TextareaState>,
    providers: Vec<ProviderForm>,
    mcp: Vec<(Field, Field)>,
    new_folder: Field,
    fonts: [FontPick; 3],
    /// base, accent, editor, panel, text
    palette: [Field; 5],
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
    /// Last applied settings (JSON) and the candidate seen on the previous tick.
    applied: String,
    pending: String,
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
    let name = field(&p.name, "Name", window, cx);
    match &p.backend {
        Backend::Openai { base, key, model, image_model, temperature, max_tokens, extra } => ProviderForm {
            acp: false,
            ws: false,
            sandbox: false,
            name,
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
                // [0] command, [1] working directory
                f: std::array::from_fn(|i| match i {
                    0 => field(command, "claude-agent-acp", window, cx),
                    1 => field(&cwd, "blank: temp dir when sandboxed, else home", window, cx),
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

const SECTIONS: [(&str, &str); 5] = [
    ("General", "gearshape.2"),
    ("Providers", "arrow.up"),
    ("MCP servers", "folder"),
    ("Appearance", "paintpalette"),
    ("Data", "folder.badge.plus"),
];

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
        let mut this = Self {
            fonts: [pick(&s.fonts.ui, window, cx), pick(&s.fonts.prose, window, cx), pick(&s.fonts.mono, window, cx)],
            palette,
            size: cx.new(|_| SliderState::new().min(12.).max(22.).step(1.).default_value(s.fonts.size)),
            providers: s.providers.iter().map(|p| provider_form(p, window, cx)).collect(),
            mcp: s.mcp_servers.iter().map(|(n, c)| (field(n, "name", window, cx), field(c, "command and args", window, cx))).collect(),
            new_folder: field("", "New folder", window, cx),
            folders: s.folders.clone(),
            auto_sort: s.auto_sort,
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
            applied: String::new(),
            pending: String::new(),
        };
        this.applied = this.snapshot(cx);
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

    fn snapshot(&self, cx: &App) -> String {
        serde_json::to_string(&self.collect(cx)).unwrap_or_default()
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let now = self.snapshot(cx);
        if now == self.applied {
            self.pending.clear();
        } else if now == self.pending {
            self.applied = now;
            let s = self.collect(cx);
            self.app.update(cx, |a, cx| a.settings_changed(s, cx));
        } else {
            self.pending = now;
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
        let path = |f: &Field| Some(v(f)).filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
        (s.system_prompt_file, s.prompts_dir, s.skills_dir) = (path(&self.prompt_file), path(&self.prompts_dir), path(&self.skills_dir));
        s.providers = self
            .providers
            .iter()
            .map(|p| Provider {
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

    fn label(text: &'static str, cx: &App) -> Div {
        div().text_xs().text_color(cx.theme().colors.muted_foreground).child(text)
    }

    /// A grouped card: optional caption above, rows separated by hairlines.
    fn card(title: Option<&'static str>, rows: Vec<AnyElement>, cx: &App) -> Div {
        let t = cx.theme();
        let n = rows.len();
        v_flex()
            .gap_1p5()
            .children(title.map(|tt| div().px_1().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(t.colors.muted_foreground).child(tt.to_uppercase())))
            .child(
                v_flex().rounded_lg().border_1().border_color(t.colors.border).bg(t.colors.muted.opacity(0.45)).children(
                    rows.into_iter().enumerate().map(|(i, r)| div().when(i + 1 < n, |d| d.border_b_1().border_color(t.colors.border)).child(r)),
                ),
            )
    }

    /// Label + hint on the left, control in a fixed column on the right.
    fn row(label: impl Into<SharedString>, hint: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> AnyElement {
        let hint: SharedString = hint.into();
        h_flex()
            .px_4()
            .py_2p5()
            .gap_6()
            .items_center()
            .child(
                v_flex().flex_1().min_w_0().gap_0p5().child(div().text_sm().child(label.into()))
                    .when(!hint.is_empty(), |d| d.child(div().text_xs().text_color(cx.theme().colors.muted_foreground).child(hint))),
            )
            .child(h_flex().w(px(300.)).flex_none().justify_end().child(control))
            .into_any_element()
    }

    /// Full-width row for tall controls (text areas, lists).
    fn block(label: &'static str, hint: &'static str, control: impl IntoElement, cx: &App) -> AnyElement {
        v_flex()
            .px_4()
            .py_3()
            .gap_2()
            .child(v_flex().gap_0p5().child(div().text_sm().child(label)).when(!hint.is_empty(), |d| d.child(Self::label(hint, cx))))
            .child(control)
            .into_any_element()
    }

    /// Path input with a "Choose…" picker.
    fn path_row(&self, id: &'static str, label: &'static str, hint: String, field: &Field, dirs: bool, cx: &mut Context<Self>) -> AnyElement {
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

    fn general(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let presets = crate::skills::presets(Some(std::path::Path::new(&*self.prompts_dir.read(cx).value())));
        let skills = crate::skills::skills(Some(std::path::Path::new(&*self.skills_dir.read(cx).value())));
        let folders: Vec<AnyElement> = self.folders.iter().cloned().enumerate().map(|(i, f)| {
            h_flex().px_4().py_1p5().gap_2().items_center()
                .child(Icon::new(sf("folder")).with_size(px(15.)).text_color(t.colors.primary))
                .child(div().flex_1().child(f))
                .child(Button::new(("rmf", i)).ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(move |v, _, _, cx| { v.folders.remove(i); cx.notify() })))
                .into_any_element()
        }).collect();
        let add_folder = h_flex().px_4().py_2().gap_2()
            .child(div().flex_1().child(Input::new(&self.new_folder).small()))
            .child(Button::new("addf").small().label("Add").on_click(cx.listener(|v, _, window, cx| {
                let f = v.new_folder.read(cx).value().trim().to_string();
                if !f.is_empty() && !v.folders.contains(&f) {
                    v.folders.push(f);
                }
                v.new_folder.update(cx, |s, cx| s.set_value("", window, cx));
                cx.notify();
            })))
            .into_any_element();
        v_flex()
            .gap_6()
            .child(Self::card(Some("System prompt"), vec![
                Self::block("Inline prompt", "Used when no file or preset is selected.", Textarea::new(&self.prompt), cx),
                self.path_row("pick-pf", "Prompt file", "Overrides the inline prompt when set.".into(), &self.prompt_file, false, cx),
                self.path_row("pick-pd", "Prompts folder", format!("Each .md is a preset you can pick in the prompt bar · {} found", presets.len()), &self.prompts_dir, true, cx),
            ], cx))
            .child(Self::card(Some("Skills"), vec![
                self.path_row("pick-sd", "Skills folder", format!("<skill>/SKILL.md · offered via load_skill and /commands · {} found", skills.len()), &self.skills_dir, true, cx),
            ], cx))
            .child(Self::card(Some("Chats"), vec![
                Self::row("Auto-sort new chats", "After the first reply the model titles the chat and files it into a folder.",
                    Switch::new("auto").checked(self.auto_sort).on_change(cx.listener(|v, b: &bool, _, cx| { v.auto_sort = *b; cx.notify() })), cx),
                Self::row("Enter sends", "Otherwise ⌘Enter sends and Enter adds a line.",
                    Switch::new("enter").checked(self.layout.send_on_enter).on_change(cx.listener(|v, b: &bool, _, cx| { v.layout.send_on_enter = *b; cx.notify() })), cx),
            ], cx))
            .child(Self::card(Some("Folders"), folders.into_iter().chain([add_folder]).collect(), cx))
    }

    fn providers(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let app = self.app.read(cx);
        let (state, active_cmd) = (app.acp_state.clone(), app.acp.as_ref().map(|a| a.command.clone()));
        let cards: Vec<AnyElement> = self.providers.iter().enumerate().map(|(i, p)| {
            let labels: &[(&'static str, &'static str)] = if p.ws {
                &[("Agent URL", "ws:// or wss:// — e.g. a `kj bridge` running on your Mac"), ("Token", "Bearer token configured on the bridge")]
            } else if p.acp {
                &[("Agent command", "Spawned over stdio, e.g. octomind acp")]
            } else {
                &[("Base URL", "OpenAI-compatible endpoint"), ("API key", ""), ("Chat model", ""), ("Image model", "Optional, for image generation"),
                  ("Temperature", "Blank = provider default"), ("Max tokens", "Blank = provider default"), ("Extra request JSON", "Merged into every request")]
            };
            let head = h_flex().px_4().py_2().gap_2().items_center()
                .child(div().flex_1().child(Input::new(&p.name).small()))
                .child(div().px_2().py_0p5().rounded_md().bg(t.colors.background).text_xs().text_color(t.colors.muted_foreground).child(if p.ws { "ACP · WebSocket" } else if p.acp { "ACP agent" } else { "OpenAI-compatible" }))
                .child(Button::new(("rmp", i)).ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(move |v, _, _, cx| { v.providers.remove(i); cx.notify() })))
                .into_any_element();
            let mut rows = vec![head];
            rows.extend(labels.iter().zip(&p.f).map(|((l, h), f)| Self::row(*l, *h, div().w_full().child(Input::new(f).small()), cx)));
            if p.acp && !p.ws {
                rows.push(self.path_row(if i == 0 { "pick-cwd-0" } else { "pick-cwd-n" }, "Working directory", "Where sessions start. Blank: a scratch dir under $TMPDIR when sandboxed, else your home.".into(), &p.f[1], true, cx));
                rows.push(Self::row("Sandbox", "sandbox-exec: file writes only in the working dir, temp and the agent's own config. Reads and network allowed.",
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
                let cfg = if state.config.is_empty() { "Not offered by this agent".into() } else { state.config.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(" · ") };
                rows.push(Self::row("Config options", "Change from the prompt bar", div().text_xs().text_color(t.colors.muted_foreground).child(cfg), cx));
                rows.push(Self::block("Slash commands", "Type / in the prompt bar", h_flex().flex_wrap().gap_1().children(state.commands.iter().map(|c| {
                    div().px_1p5().py_0p5().rounded_sm().bg(t.colors.background).text_xs().font_family(t.mono_font_family.clone()).child(format!("/{}", c.name))
                })), cx));
            }
            Self::card(None, rows, cx).into_any_element()
        }).collect();
        let add = |acp: bool, ws: bool| {
            cx.listener(move |v: &mut Self, _, window, cx| {
                let p = Provider {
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
        v_flex().gap_4().children(cards).child(
            h_flex().gap_2()
                .child(Button::new("addoa").small().icon(sf("plus")).label("OpenAI-compatible").on_click(add(false, false)))
                .child(Button::new("addacp").small().icon(sf("plus")).label("ACP agent").on_click(add(true, false)))
                .child(Button::new("addws").small().icon(sf("plus")).label("ACP over WebSocket").on_click(add(true, true))),
        )
    }

    fn mcp(&self, cx: &mut Context<Self>) -> Div {
        let rows: Vec<AnyElement> = self.mcp.iter().enumerate().map(|(i, (n, c))| {
            h_flex().px_4().py_2().gap_2()
                .child(div().w(px(150.)).child(Input::new(n).small()))
                .child(div().flex_1().child(Input::new(c).small()))
                .child(Button::new(("rmm", i)).ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(move |v, _, _, cx| { v.mcp.remove(i); cx.notify() })))
                .into_any_element()
        }).collect();
        let add = h_flex().px_4().py_2().child(Button::new("addm").small().icon(sf("plus")).label("Add server").on_click(cx.listener(|v, _, window, cx| {
            v.mcp.push((field("", "name", window, cx), field("", "command and args", window, cx)));
            cx.notify();
        }))).into_any_element();
        v_flex().gap_2()
            .child(Self::label("Stdio servers. Their tools are offered to OpenAI-compatible models, and they are handed to ACP agents on session start. Add `kojiro mcp` to let a model manage these settings.", cx))
            .child(Self::card(None, rows.into_iter().chain([add]).collect(), cx))
    }

    fn data(&self, cx: &mut Context<Self>) -> Div {
        let app = self.app.clone();
        let act = |id: &'static str, label: &'static str, f: fn(&mut Kojiro, &mut Context<Kojiro>)| {
            let app = app.clone();
            Button::new(id).small().label(label).on_click(move |_, _, cx| app.update(cx, |a, cx| f(a, cx)))
        };
        let d = dir();
        let open = Button::new("open-dir").small().label("Open").on_click({ let d = d.clone(); move |_, _, cx| cx.open_with_system(&d) });
        v_flex()
            .gap_6()
            .child(Self::card(Some("Import"), vec![
                Self::row("Import chats", "Markdown (.md, format below), kojiro JSON (.json, lossless), or whole folders (recursive; dot-folders skipped). Re-imports merge: nothing is duplicated, new messages are added.", act("imp", "Import…", |a, cx| a.import_chats(cx)), cx),
                Self::block("Markdown format", "One file per chat, one linear thread. Same layout as Markdown export, so exports round-trip.",
                    div().text_size(px(12.)).child(TextView::markdown("md-format", MD_FORMAT)), cx),
            ], cx))
            .child(Self::card(Some("Export"), vec![
                Self::row("All chats as Markdown", "Current branch of each chat", act("exm", "Export…", |a, cx| a.export_markdown(true, cx)), cx),
                Self::row("Current chat as Markdown", "", act("exc", "Export…", |a, cx| a.export_markdown(false, cx)), cx),
                Self::row("All chats as JSON", "Lossless: every branch", act("exj", "Export…", |a, cx| a.export_json(cx)), cx),
            ], cx))
            .child(Self::card(Some("Sync"), vec![
                Self::row("Turso Cloud database", "Embedded replica over TLS; chats push on save and pull every minute. Applies on next launch.",
                    div().w_full().child(Input::new(&self.sync[0]).small()), cx),
                Self::row("Auth token", "turso db tokens create <db>", div().w_full().child(Input::new(&self.sync[1]).small()), cx),
                Self::row("Status", if crate::db::synced() { "Syncing (kojiro-sync.db)" } else { "Local only" },
                    act("sync-now", "Sync now", |a, cx| a.sync_now(cx)), cx),
            ], cx))
            .child(Self::card(Some("Storage"), vec![
                Self::row("Data folder", format!("{} · kojiro.db, settings.json, files/", d.display()), open, cx),
            ], cx))
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Div {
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
        let colors: Vec<AnyElement> = KEYS.iter().zip(&self.palette).map(|((name, hint), f)| {
            let c = hex(&f.read(cx).value(), 0x000000);
            Self::row(*name, *hint, h_flex().gap_2().items_center()
                .child(div().size(px(20.)).rounded_full().border_1().border_color(t.colors.border).bg(rgb(c)))
                .child(div().w(px(120.)).child(Input::new(f).small())), cx)
        }).collect();
        let presets: Vec<_> = PRESETS.iter().enumerate().map(|(i, (name, cols))| {
            let cols = *cols;
            Button::new(("preset", i)).small().label(*name).on_click(cx.listener(move |v, _, w, cx| {
                for (f, c) in v.palette.iter().zip(cols) {
                    f.update(cx, |s, cx| s.set_value(c, w, cx));
                }
                cx.notify();
            }))
        }).collect();
        let toggle = |id: &'static str, label: &'static str, hint: &'static str, on: bool, set: fn(&mut Layout, bool), cx: &mut Context<Self>| {
            Self::row(label, hint, Switch::new(id).checked(on).on_change(cx.listener(move |v, b: &bool, _, cx| { set(&mut v.layout, *b); cx.notify() })), cx)
        };
        v_flex()
            .gap_6()
            .child(Self::card(Some("Layout"), vec![
                Self::row("Interface size", "Sidebar, tabs, menus", slider(&self.ui_size, format!("{ui_size}px")), cx),
                Self::row("Chat side padding", "0 = full width · ⌥⌘C toggles", slider(&self.padding, if pad <= 0.001 { "full".into() } else { format!("{:.0}%", pad * 100.) }), cx),
                Self::row("Prompt bar width", "Side padding of the prompt bar", slider(&self.composer_pad, { let c = self.composer_pad.read(cx).value().start(); if c <= 0.001 { "full".into() } else { format!("{:.0}% each side", c * 100.) } }), cx),
                toggle("bubbles", "Message bubbles", "Your messages in rounded bubbles", self.layout.bubbles, |l, b| l.bubbles = b, cx),
                toggle("timestamps", "Timestamps", "Relative time under each message", self.layout.timestamps, |l, b| l.timestamps = b, cx),
            ], cx))
            .child(Self::card(Some("Typography"), vec![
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
            ], cx))
            .child(Self::card(Some("Theme"), std::iter::once(Self::block("Themes", "Default keeps the current look; OLED Black uses true black for OLED screens. Fine-tune below.", h_flex().gap_2().flex_wrap().children(presets), cx)).chain(colors).collect(), cx))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let body = match self.tab {
            0 => self.general(cx),
            1 => self.providers(cx),
            2 => self.mcp(cx),
            3 => self.appearance(cx),
            _ => self.data(cx),
        };
        let nav = SECTIONS.iter().enumerate().map(|(i, (name, icon))| {
            h_flex().id(("sec", i)).gap_2().px_2().py_1().rounded_sm().text_sm().cursor_pointer()
                .when(self.tab == i, |d| d.bg(t.colors.sidebar_accent).text_color(t.colors.foreground))
                .when(self.tab != i, |d| d.text_color(t.colors.sidebar_foreground))
                .hover(|s| s.bg(t.colors.sidebar_accent))
                .child(sf(icon).with_size(px(15.))).child(*name)
                .on_click(cx.listener(move |v, _, _, cx| { v.tab = i; cx.notify() }))
        });
        let content = |pad: Pixels| {
            div().id("settings-body").flex_1().min_h_0().overflow_y_scroll().child(
                v_flex().w_full().max_w(px(760.)).mx_auto().px(pad).pt_6().pb_8().gap_5()
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(SECTIONS[self.tab.min(4)].0))
                    .child(body),
            )
        };
        if self.embedded {
            // Touch layout: header with Done, sections as a scrollable chip row, full-width content.
            let app = self.app.clone();
            let chips = SECTIONS.iter().enumerate().map(|(i, (name, icon))| {
                h_flex().id(("chip", i)).flex_none().gap_1p5().px_3().py_1p5().rounded_full().cursor_pointer()
                    .bg(if self.tab == i { t.colors.sidebar_accent } else { t.colors.muted })
                    .child(sf(icon).with_size(px(15.))).child(*name)
                    .on_click(cx.listener(move |v, _, _, cx| { v.tab = i; cx.notify() }))
            });
            return v_flex()
                .size_full()
                .bg(t.colors.background)
                .text_color(t.colors.foreground)
                .text_sm()
                .child(
                    h_flex().h(px(48.)).px_2().items_center().gap_2().border_b_1().border_color(t.colors.border)
                        .child(Button::new("done").ghost().label("Done").on_click(move |_, _, cx| app.update(cx, |a, cx| a.close_settings(cx))))
                        .child(div().flex_1().text_center().font_weight(FontWeight::SEMIBOLD).child("Settings"))
                        .child(div().w(px(56.))), // balances Done
                )
                .child(h_flex().id("chips").gap_2().px_3().py_2().overflow_x_scroll().children(chips))
                .child(content(px(16.)))
                .into_any_element();
        }
        v_flex()
            .size_full()
            .bg(t.colors.background)
            .text_color(t.colors.foreground)
            .text_sm()
            .child(TitleBar::new().child(div().text_sm().text_color(t.colors.muted_foreground).child("Settings")))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(v_flex().w(px(190.)).p_2().gap_0p5().bg(t.colors.sidebar).border_r_1().border_color(t.colors.sidebar_border).children(nav))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(content(px(32.))),
                    ),
            )
            .into_any_element()
    }
}
