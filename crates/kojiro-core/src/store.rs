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
        /// Session working directory. Blank: a scratch dir under $TMPDIR when sandboxed, else $HOME.
        #[serde(default)]
        cwd: Option<PathBuf>,
        /// Run under macOS `sandbox-exec`: file writes only inside the working dir (+ temp and the
        /// agent's own config); reads and network stay allowed.
        #[serde(default)]
        sandbox: bool,
    },
    /// An ACP agent reachable over WebSocket (e.g. `kj bridge` on another machine). The only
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
    /// Don't show the "found conversations" banner (Claude Code / octomind scan). Already
    /// imported conversations are still kept up to date.
    pub hide_found: bool,
    pub fonts: Fonts,
    pub palette: Palette,
    pub layout: Layout,
    /// Turso Cloud sync (plain, over TLS). Applied on next launch.
    pub sync: Option<Remote>,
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
}

impl Default for Layout {
    fn default() -> Self {
        Self { ui_size: 12.0, padding: 0.1, composer_padding: None, bubbles: true, timestamps: true, send_on_enter: true }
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
        Self { ui: ".SystemUIFont".into(), prose: "Georgia".into(), mono: "JetBrains Mono".into(), size: 14.0, line_height: 1.45, weight: 400.0, mono_size: 13.0 }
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
        self.msgs.push(Msg { id, parent, role, text, files, reply_to, created: now() });
        self.head = Some(id);
        self.updated = now();
        id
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
