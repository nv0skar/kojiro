//! Settings and chats: plain serde structs persisted as JSON under the platform data dir.

use std::{collections::BTreeMap, fs, path::PathBuf, time::SystemTime};

use anyhow::Result;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

/// `~/.local/share/kojiro` on every platform: settings.json, kojiro.db, files/.
static PLATFORM_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Mobile entry points set the app's sandboxed data folder (Android: internal data path).
pub fn set_data_dir(p: impl Into<PathBuf>) {
    PLATFORM_DIR.set(p.into()).ok();
}

/// Data folder: KOJIRO_DIR (tests/dev) › platform override (mobile) › iOS sandbox
/// Application Support › `~/.local/share/kojiro` (desktop).
pub fn dir() -> PathBuf {
    let home = || dirs::home_dir().unwrap_or_else(|| ".".into());
    let d = std::env::var_os("KOJIRO_DIR")
        .map(PathBuf::from)
        .or_else(|| PLATFORM_DIR.get().cloned())
        .unwrap_or_else(|| if cfg!(target_os = "ios") { home().join("Library/Application Support/kojiro") } else { home().join(".local/share/kojiro") });
    fs::create_dir_all(d.join("files")).ok();
    d
}

fn load<T: DeserializeOwned + Default>(p: PathBuf) -> T {
    fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save<T: Serialize>(p: PathBuf, v: &T) -> Result<()> {
    Ok(fs::write(p, serde_json::to_vec_pretty(v)?)?)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Backend {
    /// Any OpenAI-compatible endpoint (chat + optional image generation).
    Openai {
        base: String,
        key: String,
        model: String,
        image_model: Option<String>,
        #[serde(default)]
        temperature: Option<f32>,
        #[serde(default)]
        max_tokens: Option<u32>,
        /// Raw JSON object merged into every chat request (reasoning effort, top_p, provider routing…).
        #[serde(default)]
        extra: Option<String>,
    },
    /// An Agent Client Protocol agent spawned as a subprocess, e.g. `claude-code-acp`.
    Acp {
        command: String,
        /// Session working directory. Blank: a per-provider scratch dir under $TMPDIR.
        #[serde(default)]
        cwd: Option<PathBuf>,
        /// Run sandboxed (macOS `sandbox-exec`, Linux `bwrap`): file writes only inside the working
        /// dir (+ temp and the agent's own config); reads and network stay allowed.
        #[serde(default)]
        sandbox: bool,
    },
    /// An ACP agent reachable over WebSocket (e.g. `kojiro bridge` on another machine). The only
    /// agent kind available on iOS, which can't spawn processes.
    AcpWs {
        url: String,
        #[serde(default)]
        token: Option<String>,
    },
}

impl Backend {
    /// Agent-style backend (ACP over stdio or WebSocket).
    pub fn is_acp(&self) -> bool {
        matches!(self, Self::Acp { .. } | Self::AcpWs { .. })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Provider {
    pub name: String,
    #[serde(flatten)]
    pub backend: Backend,
    /// Agents: config options every new session starts with (`model`, effort…), option id →
    /// value id, as the agent lists them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Settings {
    pub providers: Vec<Provider>,
    pub active: usize,
    pub system_prompt: String,
    /// When set, the system prompt is read from this file (overrides the inline text).
    pub system_prompt_file: Option<PathBuf>,
    /// Folder of `*.md` system-prompt presets; `prompt_preset` picks one by file stem.
    pub prompts_dir: Option<PathBuf>,
    pub prompt_preset: Option<String>,
    /// Folder of skills (`<skill>/SKILL.md`), offered to OpenAI-compatible models.
    pub skills_dir: Option<PathBuf>,
    /// name -> command line of an stdio MCP server whose tools are exposed to OpenAI providers.
    pub mcp_servers: BTreeMap<String, String>,
    pub folders: Vec<String>,
    /// Let the model file new chats into a folder and title them after the first reply.
    pub auto_sort: bool,
    /// Ask before importing conversations found in Claude Code / octomind (by default they are
    /// imported, and kept up to date, as they appear).
    pub review_found: bool,
    /// Don't show the "found conversations" banner (Claude Code / octomind scan). Already
    /// imported conversations are still kept up to date.
    pub hide_found: bool,
    /// Terminal UI theme: a Helix theme name (`kojiro tui`, `:` › Theme). None is kojiro's own.
    pub tui_theme: Option<String>,
    /// Collapsed sidebar sections and folders (folder names; sections as `§Pinned`, `§Today`, …).
    pub collapsed: Vec<String>,
    /// Widths of the left and right panels (0 = default).
    pub panes: (f32, f32),
    pub fonts: Fonts,
    pub palette: Palette,
    pub layout: Layout,
    /// Turso Cloud sync (plain, over TLS). Applied on next launch.
    pub sync: Option<Remote>,
    /// Peer-to-peer sync between kojiro kernels (Mac, iPhone, another Mac): chats merge as CRDTs,
    /// with no server in the middle. See [`crate::peer`].
    pub peers: Peers,
    /// Embeddings for semantic search.
    pub embed: Embed,
    /// The distiller: chats that went quiet become Octobrain memories and knowledge notes.
    pub distill: Distill,
    /// Reading knowledge folders: pages that need eyes (scans, formulas, figures).
    pub vision: Vision,
    /// Speech to text for the composer's microphone.
    pub dictation: Dictation,
}

/// Dictation: an OpenAI-compatible `/audio/transcriptions` endpoint (whisper.cpp's server,
/// mlx-audio, Speaches, OpenAI…), or, without one, the system's on-device recognizer (macOS).
#[derive(Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Dictation {
    /// `Openai { base, key, model }` (e.g. `whisper-large-v3-turbo`); `None`: on device.
    pub engine: Option<Engine>,
    /// Transcribe with this OpenAI-compatible provider's account (its base and key), whichever
    /// provider chats; the model is `engine`'s, else `whisper-1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// ISO 639-1 (`es`, `en`); `None`: the system's, or the model's guess.
    pub language: Option<String>,
}

/// How document pages that need a vision model are read. Without an engine they fall back to
/// their text layer and are marked, so `kojiro roots reread` can read them properly later.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Vision {
    pub engine: Option<Engine>,
    /// Page render scale (2 = 144 dpi).
    pub scale: f32,
    /// Files over this many MB are skipped.
    pub max_mb: u64,
}

impl Default for Vision {
    fn default() -> Self {
        Self { engine: None, scale: 2.0, max_mb: 50 }
    }
}

/// An OpenAI-compatible `/v1/embeddings` endpoint. The default is the local Gemma embedder that
/// Octobrain uses too (`LOCAL_EMBED_API_URL`), so both index in the same space.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Embed {
    pub enabled: bool,
    pub base: String,
    pub model: String,
}

impl Default for Embed {
    fn default() -> Self {
        Self { enabled: true, base: "http://127.0.0.1:1233/v1".into(), model: "default".into() }
    }
}

/// A model the kernel asks for background work (distilling, reading pages): an OpenAI-compatible
/// endpoint (a local mistral.rs model or a hosted one), or one of the configured ACP agents.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Engine {
    Openai {
        base: String,
        #[serde(default)]
        key: String,
        model: String,
    },
    /// An ACP agent from `providers`, by name.
    Acp { provider: String },
}

impl Dictation {
    /// The endpoint transcription goes to: the chosen provider's account, else `engine`.
    pub fn endpoint(&self, providers: &[Provider]) -> Option<Engine> {
        let model = match &self.engine {
            Some(Engine::Openai { model, .. }) if !model.is_empty() => model.clone(),
            _ => "whisper-1".into(),
        };
        if let Some(name) = &self.provider
            && let Some(Provider { backend: Backend::Openai { base, key, .. }, .. }) = providers.iter().find(|p| &p.name == name)
        {
            return Some(Engine::Openai { base: base.clone(), key: key.clone(), model });
        }
        self.engine.clone()
    }
}

impl Engine {
    pub fn name(&self) -> String {
        match self {
            Self::Openai { model, .. } => model.clone(),
            Self::Acp { provider } => provider.clone(),
        }
    }
}

/// The distiller (memory extraction and update): off until an engine is set.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Distill {
    pub enabled: bool,
    pub engine: Option<Engine>,
    /// A chat is distilled once it has been quiet this long.
    pub quiet_minutes: u64,
    /// At most this many chats per hour (older chats are worked through slowly).
    pub per_hour: u32,
    /// Also turn fully read documents of the knowledge folders into notes (a call per few pages).
    pub documents: bool,
    /// Where memories go (`crate::memory::Store`). Unset: Octobrain, with `octobrain` below.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<crate::memory::Store>,
    /// The `octobrain` binary (settings from before `memory`).
    pub octobrain: String,
    /// Deleting a chat forgets the memories only it held (merged ones stay).
    pub forget_on_delete: bool,
}

impl Distill {
    /// The memory store in use.
    pub fn store(&self) -> crate::memory::Store {
        self.memory.clone().unwrap_or_else(|| crate::memory::Store::Octobrain { bin: self.octobrain.clone() })
    }
}

impl Default for Distill {
    fn default() -> Self {
        Self { enabled: false, engine: None, quiet_minutes: 30, per_hour: 12, documents: false, memory: None, octobrain: "octobrain".into(), forget_on_delete: true }
    }
}

/// Peer-to-peer sync ([`crate::peer`]): this kernel serves on `listen`, and syncs with `list`.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Peers {
    /// Serve other kernels here (`0.0.0.0:7790`, a Tailscale address…); none: don't serve.
    pub listen: Option<String>,
    /// The secret peers present when they connect here (or the environment variable holding it).
    /// Required unless `listen` is a loopback address.
    pub token: String,
    pub token_env: Option<String>,
    /// Kernels to sync with: on start, a few seconds after a change, and every `every_minutes`.
    pub list: Vec<Peer>,
    pub every_minutes: u64,
}

impl Default for Peers {
    fn default() -> Self {
        Self { listen: None, token: String::new(), token_env: None, list: vec![], every_minutes: 5 }
    }
}

impl Peers {
    /// The secret this kernel expects (`token`, else `token_env`'s value).
    pub fn secret(&self) -> String {
        secret(&self.token, self.token_env.as_deref())
    }
}

/// Another kernel: its `kojiro sync serve` address (`ws://mac.tail1234.ts.net:7790`, or `wss://`
/// behind a TLS proxy) and the secret it expects.
#[derive(Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Peer {
    pub name: String,
    pub url: String,
    pub token: String,
    pub token_env: Option<String>,
}

impl Peer {
    pub fn secret(&self) -> String {
        secret(&self.token, self.token_env.as_deref())
    }
}

fn secret(token: &str, env: Option<&str>) -> String {
    if !token.is_empty() {
        return token.to_string();
    }
    env.and_then(|e| std::env::var(e).ok()).unwrap_or_default()
}

/// Remote replica: `libsql://<db>.turso.io` (or https://…) and a database auth token.
#[derive(Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Remote {
    pub url: String,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Layout {
    /// Interface text size (px).
    pub ui_size: f32,
    /// Horizontal padding on each side of the conversation as a fraction of its width; 0 = full width.
    pub padding: f32,
    /// Prompt-bar side padding (fraction); None follows `padding`. Set by dragging the bar's edges.
    #[serde(default)]
    pub composer_padding: Option<f32>,
    /// User messages in bubbles (otherwise plain, like assistant replies).
    pub bubbles: bool,
    pub timestamps: bool,
    /// Enter sends (Shift+Enter newline); otherwise ⌘Enter sends.
    pub send_on_enter: bool,
    /// The prompt bar hidden (⌥⌘P shows it again): the conversation takes the whole height.
    #[serde(default)]
    pub hide_composer: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self { ui_size: 12.0, padding: 0.1, composer_padding: None, bubbles: true, timestamps: true, send_on_enter: true, hide_composer: false }
    }
}

/// Five key colours (hex); every theme colour is derived from them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Palette {
    pub base: String,
    pub accent: String,
    pub editor: String,
    pub panel: String,
    pub text: String,
}

impl Default for Palette {
    fn default() -> Self {
        Self { base: "#165418".into(), accent: "#8f8fff".into(), editor: "#07090d".into(), panel: "#1e2227".into(), text: "#e1e4ec".into() }
    }
}

/// `#rrggbb` → 0xRRGGBB; malformed input falls back to `or`.
pub fn hex(s: &str, or: u32) -> u32 {
    u32::from_str_radix(s.trim().trim_start_matches('#'), 16).ok().filter(|_| s.trim().trim_start_matches('#').len() == 6).unwrap_or(or)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct Fonts {
    /// Interface (sidebar, buttons, composer).
    pub ui: String,
    /// Message bodies.
    pub prose: String,
    pub mono: String,
    pub size: f32,
    /// Message line height as a multiple of the font size.
    pub line_height: f32,
    /// Message font weight (100–900).
    pub weight: f32,
    /// Code font size (px).
    pub mono_size: f32,
}

impl Default for Fonts {
    fn default() -> Self {
        Self { ui: ".SystemUIFont".into(), prose: if cfg!(target_os = "macos") { "Georgia" } else { "Noto Serif" }.into(), mono: "JetBrains Mono".into(), size: 14.0, line_height: 1.45, weight: 400.0, mono_size: 13.0 }
    }
}

impl Settings {
    pub fn path() -> PathBuf { dir().join("settings.json") }
    pub fn load() -> Self { load(Self::path()) }
    pub fn save(&self) -> Result<()> { save(Self::path(), self) }
    pub fn provider(&self) -> Option<&Provider> { self.providers.get(self.active) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role { User, Assistant }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub path: PathBuf,
}

impl Attachment {
    /// Copies `src` into the data dir so chats stay self-contained.
    pub fn import(src: &std::path::Path) -> Result<Self> {
        let name = src.file_name().map_or("file".into(), |n| n.to_string_lossy().into_owned());
        let path = dir().join("files").join(format!("{}-{name}", Uuid::new_v4()));
        fs::copy(src, &path)?;
        Ok(Self { mime: mime_guess::from_path(src).first_or_octet_stream().to_string(), name, path })
    }
    /// Stores raw bytes (pasted image, screenshot, generated image) as an attachment.
    pub fn from_bytes(name: &str, mime: &str, bytes: &[u8]) -> Result<Self> {
        let path = dir().join("files").join(format!("{}-{name}", Uuid::new_v4()));
        fs::write(&path, bytes)?;
        Ok(Self { name: name.into(), mime: mime.into(), path })
    }
    pub fn is_image(&self) -> bool { self.mime.starts_with("image/") }
    /// A voice message (or any audio file).
    pub fn is_audio(&self) -> bool { self.mime.starts_with("audio/") }
    pub fn is_pdf(&self) -> bool { self.mime == "application/pdf" }
    /// "1.2 MB · PDF"
    pub fn describe(&self) -> String {
        let n = fs::metadata(&self.path).map_or(0, |m| m.len()) as f64;
        let size = match n {
            n if n >= 1e6 => format!("{:.1} MB", n / 1e6),
            n if n >= 1e3 => format!("{:.0} KB", n / 1e3),
            n => format!("{n} B"),
        };
        let kind = self.mime.rsplit('/').next().unwrap_or("file").to_uppercase();
        format!("{size} · {kind}")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Msg {
    pub id: Uuid,
    pub parent: Option<Uuid>,
    pub role: Role,
    pub text: String,
    #[serde(default)]
    pub files: Vec<Attachment>,
    /// The message this one quotes/replies to.
    #[serde(default)]
    pub reply_to: Option<Uuid>,
    #[serde(default)]
    pub created: u64,
    /// The reasoning that led to a reply, as the model streamed it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thought: String,
    /// What the agent did on the way to a reply: its tool calls (commands, edits, reads,
    /// fetches, sub-agents), in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// The agent's plan for the reply, as it last reported it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan: Vec<PlanItem>,
    /// What went into the reply's context besides the conversation: chats and documents the
    /// question referenced (`@`), and passages of the knowledge folders kojiro attached.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<Ref>,
}

/// Something given to the model with a question.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ref {
    /// `chat` (a referenced chat), `doc` (a referenced document), `passage` (found by meaning).
    pub kind: String,
    pub id: Uuid,
    /// Its title or file name.
    pub label: String,
    /// The page, for documents and passages (0: the whole document).
    #[serde(default)]
    pub page: usize,
}

impl Step {
    /// The step's input and output as fenced markdown, for highlighting: a command as `bash`, an
    /// edit's diff as `diff`, a file read by its extension, JSON as `json`.
    pub fn fenced(&self) -> (String, String) {
        let ext = std::path::Path::new(&self.path).extension().and_then(|e| e.to_str()).unwrap_or("");
        let json = |t: &str| if t.trim_start().starts_with(['{', '[']) { "json" } else { "text" };
        let (lin, lout) = match self.kind.as_str() {
            "execute" => ("bash", "text"),
            "edit" => (json(&self.input), "diff"),
            "read" if !ext.is_empty() => (json(&self.input), ext),
            _ => (json(&self.input), json(&self.output)),
        };
        (fence(lin, &self.input), fence(lout, &unfence(&self.output)))
    }
}

/// Text an agent already sent as one fenced block, without the fence (it gets kojiro's).
fn unfence(text: &str) -> String {
    let t = text.trim();
    let Some(first) = t.lines().next().filter(|l| l.starts_with("```")) else { return text.to_string() };
    let ticks = first.chars().take_while(|c| *c == '`').count();
    let close = "`".repeat(ticks);
    match t.strip_suffix(&close).and_then(|b| b.split_once('\n')) {
        Some((_, body)) if !body.contains(&close) => body.trim_end().to_string(),
        _ => text.to_string(),
    }
}

/// `text` as a fenced block in `lang`, with a fence longer than any run of backticks inside.
pub fn fence(lang: &str, text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    let mut n = 3;
    while text.contains(&"`".repeat(n)) {
        n += 1;
    }
    let f = "`".repeat(n);
    format!("{f}{lang}\n{}\n{f}", text.trim_end())
}

impl Ref {
    /// `text` with its references shown by name: `@[Notes](kojiro://doc/…)` → `@Notes`.
    pub fn plain(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(i) = rest.find("@[") {
            out += &rest[..i];
            let after = &rest[i + 2..];
            match after.find("](kojiro://").and_then(|c| Some((c, after[c..].find(')')? + c))) {
                Some((c, end)) => {
                    out += "@";
                    out += &after[..c];
                    rest = &after[end + 1..];
                }
                None => {
                    out += "@[";
                    rest = after;
                }
            }
        }
        out + rest
    }

    /// `kojiro://chat/<id>` and `kojiro://doc/<id>[/<page>]` links in `text`: (kind, id, page).
    pub fn links(text: &str) -> Vec<(String, Uuid, usize)> {
        let mut out = vec![];
        for kind in ["chat", "doc"] {
            for part in text.split(&format!("kojiro://{kind}/")).skip(1) {
                let id: String = part.chars().take_while(|c| c.is_ascii_hexdigit() || *c == '-').collect();
                let page = part[id.len()..].strip_prefix('/').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>()).and_then(|p| p.parse().ok()).unwrap_or(0);
                if let Ok(id) = id.parse::<Uuid>()
                    && !out.iter().any(|(k, i, p)| k == kind && *i == id && *p == page)
                {
                    out.push((kind.to_string(), id, page));
                }
            }
        }
        out
    }
}

/// One thing an agent did: an ACP tool call (or an MCP call of an OpenAI-compatible model, or a
/// Claude Code `tool_use`), with what went in and what came out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    /// `read`, `edit`, `delete`, `move`, `search`, `execute`, `think`, `fetch`, `other`.
    #[serde(default)]
    pub kind: String,
    pub title: String,
    /// `pending`, `in_progress`, `completed`, `failed`.
    #[serde(default)]
    pub status: String,
    /// The call's input (a command, arguments), and its output (text, a diff), both cut short.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// The file it touched, when it says.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// Where in the reply it was issued: the reply's length (bytes) then. The apps show it there,
    /// between the text before and after it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub at: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Step {
    /// The longest input and output kept: enough to see what happened, not a log.
    pub const INPUT: usize = 4_000;
    pub const OUTPUT: usize = 8_000;

    /// An update: what it carries replaces what was known (ACP's `tool_call_update` semantics).
    pub fn merge(&mut self, u: Step) {
        for (mine, theirs) in [(&mut self.kind, u.kind), (&mut self.title, u.title), (&mut self.status, u.status), (&mut self.input, u.input), (&mut self.output, u.output), (&mut self.path, u.path)] {
            if !theirs.is_empty() {
                *mine = theirs;
            }
        }
    }

    /// `s` cut to `n` characters, marked when cut.
    pub fn cut(s: &str, n: usize) -> String {
        if s.chars().count() <= n {
            return s.to_string();
        }
        let head: String = s.chars().take(n).collect();
        format!("{head}\n… ({} more characters)", s.chars().count() - n)
    }

    /// Upserts `u` into `steps` by id.
    pub fn upsert(steps: &mut Vec<Step>, u: Step) {
        match steps.iter_mut().find(|s| s.id == u.id) {
            Some(s) => s.merge(u),
            None => steps.push(u),
        }
    }

    /// [`Self::upsert`], a new step marked as issued when the reply was `at` bytes long (an
    /// update never moves it).
    pub fn upsert_at(steps: &mut Vec<Step>, mut u: Step, at: usize) {
        match steps.iter_mut().find(|s| s.id == u.id) {
            Some(s) => s.merge(u),
            None => {
                u.at = at;
                steps.push(u)
            }
        }
    }
}

/// One entry of an agent's plan (ACP `plan`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlanItem {
    pub text: String,
    /// `pending`, `in_progress`, `completed`.
    #[serde(default)]
    pub status: String,
}

/// A chat is a tree of messages; `head` is the leaf of the branch on screen.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    pub id: Uuid,
    pub title: String,
    pub folder: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    pub updated: u64,
    pub msgs: Vec<Msg>,
    pub head: Option<Uuid>,
    /// The file a harness conversation came from (Claude Code / octomind session).
    #[serde(default)]
    pub source: Option<String>,
    /// The chat's working folder: agents start their session there, and Claude Code continues
    /// the chat there. `None`: the provider's folder.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Distilling this chat: `None` follows the distiller's switch, `Some(true)` always (even
    /// with the switch off), `Some(false)` never (by hand still works).
    #[serde(default)]
    pub distill: Option<bool>,
}

impl Chat {
    pub fn new() -> Self {
        Self { id: Uuid::new_v4(), title: "New chat".into(), updated: now(), ..Default::default() }
    }
    pub fn get(&self, id: Uuid) -> Option<&Msg> { self.msgs.iter().find(|m| m.id == id) }

    /// Root-to-head path: the linear conversation currently shown.
    pub fn thread(&self) -> Vec<Msg> {
        let mut out: Vec<Msg> =
            std::iter::successors(self.head.and_then(|h| self.get(h)), |m| m.parent.and_then(|p| self.get(p)))
                .cloned()
                .collect();
        out.reverse();
        out
    }

    pub fn siblings(&self, m: &Msg) -> Vec<Uuid> {
        self.msgs.iter().filter(|o| o.parent == m.parent).map(|o| o.id).collect()
    }

    /// Removes message `id` and everything after it on its branches; the head moves to the
    /// parent's newest leaf when it was among them. The removed ids (none when `id` isn't here).
    pub fn prune(&mut self, id: Uuid) -> Vec<Uuid> {
        let Some(parent) = self.get(id).map(|m| m.parent) else { return vec![] };
        let mut gone = vec![id];
        let mut i = 0;
        while i < gone.len() {
            let p = gone[i];
            gone.extend(self.msgs.iter().filter(|m| m.parent == Some(p)).map(|m| m.id));
            i += 1;
        }
        self.msgs.retain(|m| !gone.contains(&m.id));
        for m in &mut self.msgs {
            if m.reply_to.is_some_and(|r| gone.contains(&r)) {
                m.reply_to = None;
            }
        }
        if self.head.is_some_and(|h| gone.contains(&h)) {
            self.head = parent.map(|p| self.leaf(p)).or_else(|| self.msgs.last().map(|m| self.leaf(m.id)));
        }
        gone
    }

    /// Follows the most recent child down to a leaf.
    pub fn leaf(&self, mut id: Uuid) -> Uuid {
        while let Some(c) = self.msgs.iter().rev().find(|m| m.parent == Some(id)) {
            id = c.id;
        }
        id
    }

    /// Moves the head to the `dir`-th neighbour branch of `id`.
    pub fn switch(&mut self, id: Uuid, dir: isize) {
        let Some(m) = self.get(id) else { return };
        let sib = self.siblings(m);
        let i = sib.iter().position(|s| *s == id).unwrap_or(0) as isize + dir;
        if let Some(&s) = sib.get(i.rem_euclid(sib.len() as isize) as usize) {
            self.head = Some(self.leaf(s));
        }
    }

    pub fn push(&mut self, parent: Option<Uuid>, role: Role, text: String, files: Vec<Attachment>, reply_to: Option<Uuid>) -> Uuid {
        self.push_with_id(Uuid::new_v4(), parent, role, text, files, reply_to)
    }

    /// `push` with a caller-chosen id (imports use stable ids so re-imports merge).
    pub fn push_with_id(&mut self, id: Uuid, parent: Option<Uuid>, role: Role, text: String, files: Vec<Attachment>, reply_to: Option<Uuid>) -> Uuid {
        self.msgs.push(Msg { id, parent, role, text, files, reply_to, created: now(), thought: String::new(), steps: vec![], plan: vec![], refs: vec![] });
        self.head = Some(id);
        self.updated = now();
        id
    }

    /// The last message of every branch (messages no other message answers), oldest first.
    pub fn leaves(&self) -> Vec<Uuid> {
        let parents: std::collections::HashSet<Uuid> = self.msgs.iter().filter_map(|m| m.parent).collect();
        let mut out: Vec<&Msg> = self.msgs.iter().filter(|m| !parents.contains(&m.id)).collect();
        out.sort_by_key(|m| m.created);
        out.into_iter().map(|m| m.id).collect()
    }

    /// New chat holding the thread up to and including `id`.
    pub fn fork(&self, id: Uuid) -> Self {
        let mut c = Self::new();
        c.title = format!("{} (fork)", self.title);
        c.folder = self.folder.clone();
        let mut keep = std::collections::HashSet::new();
        let mut cur = self.get(id);
        while let Some(m) = cur {
            keep.insert(m.id);
            cur = m.parent.and_then(|p| self.get(p));
        }
        c.msgs = self.msgs.iter().filter(|m| keep.contains(&m.id)).cloned().collect();
        c.head = Some(id);
        c
    }
}

#[cfg(test)]
mod ref_tests {
    use super::*;

    #[test]
    fn references_parse_and_read_plainly() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let text = format!("see @[Notes](kojiro://chat/{a}) and @[paper.pdf](kojiro://doc/{b}/3), again kojiro://chat/{a}");
        assert_eq!(Ref::links(&text), vec![("chat".into(), a, 0), ("doc".into(), b, 3)]);
        assert_eq!(Ref::plain(&text), format!("see @Notes and @paper.pdf, again kojiro://chat/{a}"));
        assert_eq!(Ref::plain("mail me @[x"), "mail me @[x");
    }

    #[test]
    fn dictation_can_use_another_providers_account() {
        let providers = vec![
            Provider { name: "Claude".into(), backend: Backend::Acp { command: "x".into(), cwd: None, sandbox: false }, defaults: Default::default() },
            Provider { name: "OpenAI".into(), backend: Backend::Openai { base: "https://api.openai.com/v1".into(), key: "k".into(), model: "gpt-5".into(), image_model: None, temperature: None, max_tokens: None, extra: None }, defaults: Default::default() },
        ];
        let d = Dictation { provider: Some("OpenAI".into()), ..Default::default() };
        assert!(matches!(d.endpoint(&providers), Some(Engine::Openai { base, key, model }) if base.contains("openai") && key == "k" && model == "whisper-1"));
        // An agent can't transcribe: back to the endpoint (here none: on device).
        let d = Dictation { provider: Some("Claude".into()), ..Default::default() };
        assert!(d.endpoint(&providers).is_none());
    }

    #[test]
    fn prune_takes_the_turn_and_what_follows() {
        let mut c = Chat::new();
        let q = c.push(None, Role::User, "q".into(), vec![], None);
        let a = c.push(Some(q), Role::Assistant, "a".into(), vec![], None);
        let u = c.push(Some(a), Role::User, "/usage".into(), vec![], None);
        let r = c.push(Some(u), Role::Assistant, "usage table".into(), vec![], None);
        let gone = c.prune(u);
        assert_eq!(gone, vec![u, r]);
        assert_eq!(c.head, Some(a));
        assert_eq!(c.msgs.len(), 2);
        assert!(c.prune(u).is_empty(), "already gone");
    }

    #[test]
    fn steps_fence_for_highlighting() {
        let s = Step { kind: "execute".into(), input: "ls -la".into(), output: "```\nExit code 1\n```".into(), ..Default::default() };
        let (i, o) = s.fenced();
        assert_eq!(i, "```bash\nls -la\n```");
        assert_eq!(o, "```text\nExit code 1\n```");
        let r = Step { kind: "read".into(), path: "/a/main.rs".into(), output: "has ``` inside".into(), ..Default::default() };
        assert_eq!(r.fenced().1, "````rs\nhas ``` inside\n````");
    }
}
