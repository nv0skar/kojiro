//! Persistent ACP client: one long-lived agent connection, one session per chat.
//!
//! Exposes what the protocol offers — agent info, session modes, config options, slash commands —
//! as a plain [`AgentState`] watched by the UI, and accepts mode/config changes and cancellation.
//! A chat keeps its session while the conversation continues linearly; after a branch/edit a new
//! session is created and the transcript replayed. The user's chosen mode/config are re-applied
//! to every new session. kojiro's MCP servers are handed to the agent on `session/new`.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

use agent_client_protocol::{
    AcpAgent, Agent,
    schema::ProtocolVersion,
    v1::{
        ConnectionTo,
        schema::{
            AudioContent, CancelNotification, ContentBlock, ForkSessionRequest, ImageContent, InitializeRequest, McpServer, McpServerStdio, NewSessionRequest, PermissionOptionKind,
            PromptRequest, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
            SessionConfigOptionValue, SessionId, SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest,
            TextContent,
        },
    },
};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::llm::Ev;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentState {
    pub connected: bool,
    pub name: String,
    pub version: String,
    pub modes: Vec<Choice>,
    pub mode: Option<String>,
    pub config: Vec<ConfigOpt>,
    pub commands: Vec<Command>,
    pub error: Option<String>,
    /// The agent accepts image content in prompts (`promptCapabilities.image`).
    pub images: bool,
    /// The agent accepts audio content in prompts (`promptCapabilities.audio`): voice messages go
    /// to it as audio.
    #[serde(default)]
    pub audio: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConfigOpt {
    pub id: String,
    pub name: String,
    pub description: String,
    pub value: ConfigValue,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ConfigValue {
    Select { current: String, options: Vec<Choice> },
    Bool(bool),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Command {
    pub name: String,
    pub description: String,
    pub hint: Option<String>,
}

/// A prompt for one chat. The session is reused only when the last user message it saw is
/// `prev_user` (i.e. the conversation continued linearly); otherwise it is primed from scratch.
pub struct Turn {
    pub chat: Uuid,
    pub prev_user: Option<Uuid>,
    pub head: Uuid,
    /// Full transcript (used when a fresh session must be primed) and just the newest message.
    pub transcript: String,
    pub latest: String,
    /// Images and audio of the newest message, (mime, base64); sent as image and audio content
    /// blocks to agents that take them.
    pub media: Vec<(String, String)>,
    pub tx: mpsc::UnboundedSender<Ev>,
    /// Slash commands: run in the chat's session but don't advance what the session has "seen",
    /// so the next real turn still reuses it (and settings like /model stick).
    pub ephemeral: bool,
    /// The chat's own working folder: its sessions start there instead of the agent's.
    pub cwd: Option<std::path::PathBuf>,
}

impl Turn {
    /// The next turn for `chat`'s current branch (its last user message), or None if there is none.
    pub fn for_chat(chat: &crate::store::Chat, tx: mpsc::UnboundedSender<Ev>) -> Option<Self> {
        use crate::store::Role;
        let thread = chat.thread();
        let users: Vec<_> = thread.iter().filter(|m| m.role == Role::User).collect();
        let last = users.last()?;
        Some(Self {
            chat: chat.id,
            prev_user: users.len().checked_sub(2).map(|i| users[i].id),
            head: last.id,
            transcript: crate::llm::transcript(chat),
            latest: crate::llm::flat_text(chat, last),
            media: last.files.iter().filter_map(|f| if f.is_image() { crate::llm::image_data(f) } else if f.is_audio() { crate::llm::audio_data(f) } else { None }).collect(),
            tx,
            ephemeral: false,
            cwd: chat.cwd.as_ref().map(std::path::PathBuf::from).filter(|p| p.is_dir()),
        })
    }

    /// A slash command for `chat`'s session (output isn't part of the conversation).
    pub fn command(chat: &crate::store::Chat, text: String, tx: mpsc::UnboundedSender<Ev>) -> Self {
        use crate::store::Role;
        let prev_user = chat.thread().iter().rev().find(|m| m.role == Role::User).map(|m| m.id);
        Self { chat: chat.id, prev_user, head: uuid::Uuid::new_v4(), transcript: crate::llm::transcript(chat), latest: text, media: vec![], tx, ephemeral: true, cwd: chat.cwd.as_ref().map(std::path::PathBuf::from).filter(|p| p.is_dir()) }
    }
}

enum Req {
    Prompt(Turn),
    SetMode(String),
    SetConfig(String, Value),
    Cancel(Uuid),
    /// The command run as `head` became a conversation turn: its session is the branch's from
    /// that message on.
    Adopt(Uuid),
}

#[derive(Clone)]
pub struct Acp {
    pub command: String,
    tx: mpsc::UnboundedSender<Req>,
    pub state: watch::Receiver<AgentState>,
}

impl Acp {
    pub fn prompt(&self, t: Turn) {
        let tx = t.tx.clone();
        if self.tx.send(Req::Prompt(t)).is_err() {
            let e = self.state.borrow().error.clone().unwrap_or_else(|| "agent connection closed".into());
            tx.send(Ev::Done(Err(e))).ok();
        }
    }
    pub fn set_mode(&self, id: String) {
        self.tx.send(Req::SetMode(id)).ok();
    }
    pub fn set_config(&self, id: String, v: Value) {
        self.tx.send(Req::SetConfig(id, v)).ok();
    }
    /// Starts the provider's sessions with its default config options, and keys the connection
    /// by them (a change respawns it).
    fn seeded(mut self, p: &crate::store::Provider, _: &tokio::runtime::Handle) -> Self {
        for (id, v) in &p.defaults {
            self.tx.send(Req::SetConfig(id.clone(), v.clone())).ok();
        }
        self.command += &defaults_key(p);
        self
    }
    pub fn cancel(&self, chat: Uuid) {
        self.tx.send(Req::Cancel(chat)).ok();
    }
    pub fn adopt(&self, head: Uuid) {
        self.tx.send(Req::Adopt(head)).ok();
    }
    pub fn alive(&self) -> bool {
        !self.tx.is_closed()
    }

    /// Spawn the agent on `rt` and keep the connection open until the handle is dropped.
    /// `key` identifies the configuration (command + cwd + sandbox) so changes trigger a respawn.
    /// Identity of the connection a provider needs (None for non-agent providers); a change means
    /// the existing connection must be replaced.
    pub fn key_for(p: &crate::store::Provider) -> Option<String> {
        use crate::store::Backend;
        match &p.backend {
            Backend::Acp { command, cwd, sandbox } => Some(format!("{command}|{}|{sandbox}{}", work_dir(&p.name, cwd.as_deref(), *sandbox).display(), defaults_key(p))),
            Backend::AcpWs { url, .. } => Some(format!("ws|{url}{}", defaults_key(p))),
            Backend::Openai { .. } => None,
        }
    }

    /// Start the connection a provider needs (stdio agent or WebSocket), if it is an agent.
    pub fn for_provider(rt: &tokio::runtime::Handle, p: &crate::store::Provider, mcp: &BTreeMap<String, String>) -> Option<Self> {
        use crate::store::Backend;
        match &p.backend {
            Backend::Acp { command, cwd, sandbox } => Some(Self::spawn(rt, &p.name, command, cwd.as_deref(), *sandbox, mcp).seeded(p, rt)),
            Backend::AcpWs { url, token } => Some(Self::connect_ws(rt, url, token.as_deref(), mcp).seeded(p, rt)),
            Backend::Openai { .. } => None,
        }
    }

    /// Connect to an ACP agent over WebSocket (e.g. `kojiro bridge` on another machine).
    pub fn connect_ws(rt: &tokio::runtime::Handle, url: &str, token: Option<&str>, mcp: &BTreeMap<String, String>) -> Self {
        Self::start(rt, format!("ws|{url}"), Endpoint::Ws { url: url.into(), token: token.map(Into::into) }, dirs::home_dir().unwrap_or_default(), mcp)
    }

    pub fn spawn(rt: &tokio::runtime::Handle, name: &str, command: &str, cwd: Option<&std::path::Path>, sandbox: bool, mcp: &BTreeMap<String, String>) -> Self {
        let cwd = work_dir(name, cwd, sandbox);
        std::fs::create_dir_all(&cwd).ok();
        let run_cmd = match sandbox {
            true => match sandboxed(command, &cwd) {
                Ok(c) => c,
                Err(e) => return Self::failed(format!("{command}|{}|{sandbox}", cwd.display()), e),
            },
            false => command.to_string(),
        };
        Self::start(rt, format!("{command}|{}|{sandbox}", cwd.display()), Endpoint::Stdio(run_cmd), cwd, mcp)
    }

    /// A connection that never started: prompts end at once with `error`.
    fn failed(command: String, error: String) -> Self {
        let state = watch::channel(AgentState { error: Some(error), ..Default::default() }).1;
        Self { command, tx: mpsc::unbounded_channel().0, state }
    }

    fn start(rt: &tokio::runtime::Handle, key: String, endpoint: Endpoint, cwd: std::path::PathBuf, mcp: &BTreeMap<String, String>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let (st_tx, st_rx) = watch::channel(AgentState::default());
        let mcp: Vec<McpServer> = mcp
            .iter()
            .filter_map(|(name, cmd)| {
                let mut it = cmd.split_whitespace();
                Some(McpServer::Stdio(McpServerStdio::new(name.clone(), it.next()?).args(it.map(String::from).collect())))
            })
            .collect();
        let st = st_tx.clone();
        let cwd2 = cwd.clone();
        rt.spawn(async move {
            if let Err(e) = run(endpoint, cwd2, mcp, rx, st_tx).await {
                st.send_modify(|s| {
                    s.connected = false;
                    s.error = Some(format!("{e:#}"));
                });
            }
        });
        Self { command: key, tx, state: st_rx }
    }
}

/// The part of a connection key that names the provider's default config options.
fn defaults_key(p: &crate::store::Provider) -> String {
    if p.defaults.is_empty() { String::new() } else { format!("|{}", serde_json::to_string(&p.defaults).unwrap_or_default()) }
}

/// A tool call or its update, as kojiro keeps it: read from the wire form, so an update (every
/// field optional) and a full call map the same way. The command when there is one, else the
/// raw input; the output from its content (text, diffs) or, failing that, the raw output.
pub(crate) fn step_of(v: &Value) -> crate::store::Step {
    use crate::store::Step;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let input = match &v["rawInput"] {
        Value::Null => String::new(),
        i => match i["command"].as_str() {
            Some(cmd) => cmd.to_string(),
            None => serde_json::to_string_pretty(i).unwrap_or_default(),
        },
    };
    let mut out = String::new();
    for c in v["content"].as_array().into_iter().flatten() {
        match c["type"].as_str() {
            Some("content") => out += c["content"]["text"].as_str().unwrap_or_default(),
            Some("diff") => {
                let path = c["path"].as_str().unwrap_or_default();
                let old: Vec<&str> = c["oldText"].as_str().unwrap_or_default().lines().collect();
                let new: Vec<&str> = c["newText"].as_str().unwrap_or_default().lines().collect();
                out += &format!("--- {path}\n");
                for l in old.iter().filter(|l| !new.contains(l)) {
                    out += &format!("-{l}\n");
                }
                for l in new.iter().filter(|l| !old.contains(l)) {
                    out += &format!("+{l}\n");
                }
            }
            Some("terminal") => out += &format!("(terminal {})", c["terminalId"].as_str().unwrap_or_default()),
            _ => {}
        }
        if !out.ends_with('\n') && !out.is_empty() {
            out.push('\n');
        }
    }
    if out.is_empty() && !v["rawOutput"].is_null() {
        out = match &v["rawOutput"] {
            Value::String(t) => t.clone(),
            o => serde_json::to_string_pretty(o).unwrap_or_default(),
        };
    }
    Step {
        id: s("toolCallId"),
        kind: s("kind"),
        title: s("title"),
        status: s("status").replace("inProgress", "in_progress"),
        input: Step::cut(&input, Step::INPUT),
        output: Step::cut(out.trim_end(), Step::OUTPUT),
        path: v["locations"][0]["path"].as_str().unwrap_or_default().to_string(),
        at: 0,
    }
}

/// Wrap `command` in `sandbox-exec` with a profile that confines writes to `cwd`, temp dirs and
/// the agent's own config. The profile is written next to kojiro's data.
#[cfg(target_os = "macos")]
pub(crate) fn sandboxed(command: &str, cwd: &std::path::Path) -> Result<String, String> {
    let home = dirs::home_dir().unwrap_or_default();
    let tmp = std::env::temp_dir();
    let q = |p: &std::path::Path| format!("{:?}", p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).display().to_string());
    // Not canonicalized: the file may not exist yet.
    let q_raw = |p: &std::path::Path| format!("{:?}", p.display().to_string());
    let profile = format!(
        "(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write*\n  (subpath {cwd})\n  (subpath {tmp})\n  (subpath \"/private/tmp\")\n  (subpath \"/private/var/folders\")\n  (subpath {claude})\n  (literal {claude_json})\n  (subpath \"/dev\"))\n",
        cwd = q(cwd),
        tmp = q(&tmp),
        claude = q(&home.join(".claude")),
        claude_json = q_raw(&home.join(".claude.json")),
    );
    let file = crate::store::dir().join("sandbox.sb");
    std::fs::write(&file, profile).ok();
    Ok(format!("sandbox-exec -f {} {command}", shell_quote(&file.display().to_string())))
}

/// The same policy with bubblewrap (user namespaces): the whole filesystem read-only, writable
/// binds for `cwd`, temp and the agent's own config; network on; the agent dies with kojiro.
#[cfg(target_os = "linux")]
pub(crate) fn sandboxed(command: &str, cwd: &std::path::Path) -> Result<String, String> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut line = String::from("bwrap --ro-bind / / --dev /dev --proc /proc --die-with-parent");
    let writable = [cwd.to_path_buf(), std::env::temp_dir(), "/tmp".into(), home.join(".claude"), home.join(".claude.json")];
    let mut seen = std::collections::HashSet::new();
    for p in writable.iter().filter(|p| p.exists()).filter_map(|p| p.canonicalize().ok()).filter(|p| seen.insert(p.clone())) {
        let p = shell_quote(&p.display().to_string());
        line += &format!(" --bind {p} {p}");
    }
    Ok(format!("{line} -- {command}"))
}

/// No sandbox elsewhere: a sandboxed agent refuses to start rather than run unconfined.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn sandboxed(_: &str, _: &std::path::Path) -> Result<String, String> {
    Err("sandboxing needs macOS (sandbox-exec) or Linux (bubblewrap); turn Sandbox off for this provider".into())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Session working directory: explicit, else a per-provider scratch dir (sandboxed or not: an
/// agent never starts loose in $HOME by default).
pub fn work_dir(name: &str, cwd: Option<&std::path::Path>, _sandbox: bool) -> std::path::PathBuf {
    cwd.map(std::path::Path::to_path_buf).unwrap_or_else(|| {
        let slug: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        std::env::temp_dir().join("kojiro-agent").join(slug)
    })
}

/// Run one assistant turn for `chat`'s current branch: through `agent` when the provider is an
/// ACP agent, else the OpenAI-compatible client. Events arrive on `tx`, ending with `Ev::Done`.
pub async fn reply(set: &crate::store::Settings, chat: &crate::store::Chat, agent: Option<&Acp>, image: bool, effort: Option<&'static str>, tx: mpsc::UnboundedSender<Ev>) {
    match agent {
        Some(a) => match Turn::for_chat(chat, tx.clone()) {
            Some(t) => a.prompt(t),
            None => {
                tx.send(Ev::Done(Err("nothing to send".into()))).ok();
            }
        },
        None => crate::llm::run(set.clone(), chat.clone(), image, effort, tx).await,
    }
}

/// session id → the sender of the prompt currently streaming on it.
type Router = Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Ev>>>>;

fn choices(v: &Value) -> Vec<Choice> {
    v.as_array()
        .into_iter()
        .flatten()
        .flat_map(|o| match o.get("options") {
            Some(group) => choices(group), // grouped select
            None => vec![Choice {
                id: o["id"].as_str().or(o["value"].as_str()).unwrap_or_default().into(),
                name: o["name"].as_str().unwrap_or_default().into(),
                description: o["description"].as_str().unwrap_or_default().into(),
            }],
        })
        .collect()
}

/// Typed protocol values → the plain model, via their serde form (robust to `#[non_exhaustive]`).
fn config(v: &Value) -> Vec<ConfigOpt> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| {
            let value = match o.get("currentValue")? {
                Value::Bool(b) => ConfigValue::Bool(*b),
                cur => ConfigValue::Select { current: cur.as_str().unwrap_or_default().into(), options: choices(&o["options"]) },
            };
            Some(ConfigOpt {
                id: o["id"].as_str()?.into(),
                name: o["name"].as_str().unwrap_or_default().into(),
                description: o["description"].as_str().unwrap_or_default().into(),
                value,
            })
        })
        .collect()
}

fn apply_update(s: &mut AgentState, u: &SessionUpdate) {
    match u {
        SessionUpdate::AvailableCommandsUpdate(c) => {
            let v = serde_json::to_value(&c.available_commands).unwrap_or_default();
            s.commands = v
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| Command {
                    name: c["name"].as_str().unwrap_or_default().into(),
                    description: c["description"].as_str().unwrap_or_default().into(),
                    hint: c["input"]["hint"].as_str().map(String::from),
                })
                .collect();
        }
        SessionUpdate::CurrentModeUpdate(m) => s.mode = serde_json::to_value(&m.current_mode_id).ok().and_then(|v| v.as_str().map(String::from)),
        SessionUpdate::ConfigOptionUpdate(c) => s.config = config(&serde_json::to_value(&c.config_options).unwrap_or_default()),
        _ => {}
    }
}

/// Where the agent lives: a local stdio process, or an ACP endpoint over WebSocket.
#[derive(Clone, Debug)]
pub enum Endpoint {
    Stdio(String),
    Ws { url: String, token: Option<String> },
}

async fn run(endpoint: Endpoint, cwd: std::path::PathBuf, mcp: Vec<McpServer>, rx: mpsc::UnboundedReceiver<Req>, state: watch::Sender<AgentState>) -> anyhow::Result<()> {
    match endpoint {
        Endpoint::Stdio(cmd) => {
            // Already confined by kojiro: an agent's own sandbox can't start inside it.
            let confined = cmd.starts_with("sandbox-exec ") || cmd.starts_with("bwrap ");
            session(cmd.parse::<AcpAgent>()?, cwd, mcp, rx, state, confined).await
        }
        Endpoint::Ws { url, token } => session(crate::ws::connect(&url, token.as_deref()).await?, cwd, mcp, rx, state, false).await,
    }
}

/// The session loop over any ACP transport (stdio process or WebSocket lines).
async fn session(
    agent: impl agent_client_protocol::ConnectTo<agent_client_protocol::Client> + 'static,
    cwd: std::path::PathBuf,
    mcp: Vec<McpServer>,
    mut rx: mpsc::UnboundedReceiver<Req>,
    state: watch::Sender<AgentState>,
    confined: bool,
) -> anyhow::Result<()> {
    let router: Router = Default::default();
    let (r1, s1) = (router.clone(), state.clone());
    agent_client_protocol::Client
        .v1()
        .on_receive_notification(
            async move |n: SessionNotification, _cx| {
                let sid = serde_json::to_value(&n.session_id).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                // `KOJIRO_ACP_TRACE=1`: every session update, as the agent sent it (to stderr).
                if std::env::var_os("KOJIRO_ACP_TRACE").is_some() {
                    eprintln!("acp ← {}", serde_json::to_string(&n.update).unwrap_or_default());
                }
                s1.send_if_modified(|s| {
                    let before = s.clone();
                    apply_update(s, &n.update);
                    *s != before
                });
                if let Some(tx) = r1.lock().unwrap().get(&sid) {
                    let ev = match n.update {
                        SessionUpdate::AgentMessageChunk(c) => match c.content {
                            ContentBlock::Text(t) => Some(Ev::Delta(t.text)),
                            _ => None,
                        },
                        SessionUpdate::AgentThoughtChunk(c) => match c.content {
                            ContentBlock::Text(t) => Some(Ev::Thought(t.text)),
                            _ => None,
                        },
                        SessionUpdate::ToolCall(tc) => serde_json::to_value(&tc).ok().map(|v| Ev::Step(step_of(&v))),
                        SessionUpdate::ToolCallUpdate(u) => serde_json::to_value(&u).ok().map(|v| Ev::Step(step_of(&v))),
                        SessionUpdate::Plan(p) => serde_json::to_value(&p).ok().map(|v| {
                            Ev::Plan(v["entries"].as_array().into_iter().flatten().map(|e| crate::store::PlanItem { text: e["content"].as_str().unwrap_or_default().into(), status: e["status"].as_str().unwrap_or_default().into() }).collect())
                        }),
                        SessionUpdate::UsageUpdate(u) => Some(Ev::Usage { used: u.used, size: u.size, cost: u.cost.map(|c| (c.amount, c.currency)) }),
                        _ => None,
                    };
                    if let Some(ev) = ev {
                        tx.send(ev).ok();
                    }
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |r: RequestPermissionRequest, responder, _cx| {
                // Allow once; broader grants are a settings decision, not a chat one.
                let opt = r.options.iter().find(|o| o.kind == PermissionOptionKind::AllowOnce);
                responder.respond(RequestPermissionResponse::new(match opt {
                    Some(o) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(o.option_id.clone())),
                    None => RequestPermissionOutcome::Cancelled,
                }))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
            let init = cx.send_request(InitializeRequest::new(ProtocolVersion::V1)).block_task().await?;
            let info = serde_json::to_value(&init.agent_info).unwrap_or_default();
            let caps = serde_json::to_value(&init.agent_capabilities).unwrap_or_default();
            let img_ok = caps["promptCapabilities"]["image"].as_bool() == Some(true);
            let audio_ok = caps["promptCapabilities"]["audio"].as_bool() == Some(true);
            let fork_ok = caps["sessionCapabilities"]["fork"].is_object();
            state.send_modify(|s| {
                s.connected = true;
                s.error = None;
                s.name = info["title"].as_str().or(info["name"].as_str()).unwrap_or("agent").into();
                s.version = info["version"].as_str().unwrap_or_default().into();
                s.images = img_ok;
                s.audio = audio_ok;
            });

            // One live session per branch tip: last message a session has seen → session. Message
            // ids are unique across chats, so switching back to a branch resumes its session
            // instead of replaying the transcript. `active`: chat → session of its running turn.
            let mut branches: HashMap<Uuid, SessionId> = HashMap::new();
            let mut active: HashMap<Uuid, SessionId> = HashMap::new();
            // Sessions slash commands ran in, by the command's head id: a fork of the branch's
            // session (or a fresh one), so a harness command's output (`/usage`, `/context`)
            // never enters the conversation the model sees. `Adopt` keeps one that became a turn.
            let mut forks: HashMap<Uuid, SessionId> = HashMap::new();
            let (mut want_mode, mut want_config): (Option<String>, BTreeMap<String, Value>) = (None, BTreeMap::new());

            let new_session = async |cx: &ConnectionTo<Agent>, at: Option<&std::path::Path>, want_mode: &Option<String>, want_config: &BTreeMap<String, Value>| -> Result<SessionId, agent_client_protocol::Error> {
                // Claude Agent: current Claude models omit their reasoning unless asked for a
                // summary (`thinking.display`); the adapter merges `_meta.claudeCode.options` into
                // the Agent SDK's options. Other agents ignore the namespace.
                // In kojiro's sandbox, Claude Code's own one fails (macOS refuses a nested
                // `sandbox_apply`, so every shell command would): kojiro's confines it instead.
                let mut meta = serde_json::json!({"claudeCode": {"options": {"thinking": {"type": "adaptive", "display": "summarized"}}}});
                if confined {
                    meta["claudeCode"]["options"]["sandbox"] = serde_json::json!({"enabled": false});
                }
                let r = cx.send_request(NewSessionRequest::new(at.map_or_else(|| cwd.clone(), std::path::Path::to_path_buf)).mcp_servers(mcp.clone()).meta(meta.as_object().cloned())).block_task().await?;
                let modes = serde_json::to_value(&r.modes).unwrap_or_default();
                let cfg = serde_json::to_value(&r.config_options).unwrap_or_default();
                state.send_modify(|s| {
                    s.modes = choices(&modes["availableModes"]);
                    s.mode = modes["currentModeId"].as_str().map(String::from);
                    s.config = config(&cfg);
                });
                if let Some(m) = want_mode {
                    cx.send_request(SetSessionModeRequest::new(r.session_id.clone(), m.clone())).block_task().await.ok();
                }
                for (id, v) in want_config {
                    if let Ok(val) = serde_json::from_value::<SessionConfigOptionValue>(serde_json::json!({ "value": v })) {
                        cx.send_request(SetSessionConfigOptionRequest::new(r.session_id.clone(), id.clone(), val)).block_task().await.ok();
                    }
                }
                crate::scan::own_session(serde_json::to_value(&r.session_id).ok().and_then(|v| v.as_str().map(String::from)).as_deref().unwrap_or_default());
                Ok(r.session_id)
            };

            // Warm session: makes modes/config/commands visible before the first message.
            let warm = new_session(&cx, None, &want_mode, &want_config).await?;
            let mut spare = Some(warm.clone());
            let mut last_session = Some(warm);

            // Every distinct live session (mode/config changes apply to all of them).
            fn live(b: &HashMap<Uuid, SessionId>, a: &HashMap<Uuid, SessionId>, last: &Option<SessionId>) -> Vec<SessionId> {
                let mut v: Vec<SessionId> = b.values().chain(a.values()).chain(last).cloned().collect();
                v.sort_by_key(|s| serde_json::to_string(s).unwrap_or_default());
                v.dedup();
                v
            }

            while let Some(req) = rx.recv().await {
                match req {
                    Req::Prompt(t) => {
                        // Branch tip this turn continues from (nil: the chat's first message).
                        let tip = t.prev_user.unwrap_or(Uuid::nil());
                        let reuse = if t.ephemeral { branches.get(&tip).cloned() } else { branches.remove(&tip) };
                        let fresh = reuse.is_none();
                        // A command continues a fork of the branch's session; the branch keeps its own.
                        let reuse = match (t.ephemeral, reuse) {
                            (true, Some(s)) if fork_ok => {
                                let at = t.cwd.clone().unwrap_or_else(|| cwd.clone());
                                let r = cx.send_request(ForkSessionRequest::new(s, at).mcp_servers(mcp.clone())).block_task().await.ok().map(|r| r.session_id);
                                if let Some(id) = r.as_ref().and_then(|s| serde_json::to_value(s).ok()).and_then(|v| v.as_str().map(String::from)) {
                                    crate::scan::own_session(&id);
                                }
                                r
                            }
                            (true, _) => None,
                            (false, r) => r,
                        };
                        // The warm spare runs in the agent's folder: a chat with its own starts fresh.
                        let sid = match (reuse, t.cwd.as_deref()) {
                            (Some(s), _) => s,
                            (None, Some(at)) => new_session(&cx, Some(at), &want_mode, &want_config).await?,
                            (None, None) => match spare.take() {
                                Some(s) => s,
                                None => new_session(&cx, None, &want_mode, &want_config).await?,
                            },
                        };
                        // A fresh session is primed with the branch's transcript; commands are
                        // always sent verbatim (the agent must see `/cmd` as the whole prompt).
                        let text = if fresh && !t.ephemeral { t.transcript.clone() } else { t.latest.clone() };
                        if !t.ephemeral {
                            branches.insert(t.head, sid.clone());
                        } else {
                            forks.insert(t.head, sid.clone());
                        }
                        active.insert(t.chat, sid.clone());
                        last_session = Some(sid.clone());
                        let key = serde_json::to_value(&sid).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                        router.lock().unwrap().insert(key.clone(), t.tx.clone());
                        let (cx2, router2, tx, media) = (cx.clone(), router.clone(), t.tx, t.media);
                        cx.spawn(async move {
                            // What the agent doesn't advertise gets a note instead of blocks it would
                            // reject (a voice message's transcript is in the text already).
                            let (images, audio): (Vec<_>, Vec<_>) = media.into_iter().partition(|(mime, _)| mime.starts_with("image/"));
                            let mut text = text;
                            if !img_ok && !images.is_empty() {
                                text += &format!("\n\n[{} image attachment(s) omitted: this agent doesn't accept images]", images.len());
                            }
                            if !audio_ok && !audio.is_empty() {
                                text += "\n\n[a voice message came with this; this agent doesn't take audio, so its transcript above stands for it]";
                            }
                            let mut blocks = vec![ContentBlock::Text(TextContent::new(text))];
                            if img_ok {
                                blocks.extend(images.into_iter().map(|(mime, b64)| ContentBlock::Image(ImageContent::new(b64, mime))));
                            }
                            if audio_ok {
                                blocks.extend(audio.into_iter().map(|(mime, b64)| ContentBlock::Audio(AudioContent::new(b64, mime))));
                            }
                            let r = cx2.send_request(PromptRequest::new(sid, blocks)).block_task().await;
                            router2.lock().unwrap().remove(&key);
                            // A harness command (`/usage`, `/context`) answers with all-zero usage: the
                            // model didn't run, and kojiro reads "spent tokens" as "the model worked".
                            if let Some(u) = r.as_ref().ok().and_then(|r| r.usage.as_ref()).filter(|u| u.input_tokens + u.output_tokens + u.cached_read_tokens.unwrap_or(0) + u.cached_write_tokens.unwrap_or(0) > 0) {
                                tx.send(Ev::Tokens(crate::llm::Tokens {
                                    input: u.input_tokens,
                                    cache_read: u.cached_read_tokens.unwrap_or(0),
                                    cache_write: u.cached_write_tokens.unwrap_or(0),
                                    output: u.output_tokens,
                                    thought: u.thought_tokens.unwrap_or(0),
                                }))
                                .ok();
                            }
                            tx.send(Ev::Done(r.map(|_| ()).map_err(|e| e.to_string()))).ok();
                            Ok(())
                        })?;
                    }
                    Req::SetMode(m) => {
                        want_mode = Some(m.clone());
                        state.send_modify(|s| s.mode = Some(m.clone()));
                        for sid in live(&branches, &active, &last_session) {
                            cx.send_request(SetSessionModeRequest::new(sid, m.clone())).block_task().await.ok();
                        }
                    }
                    Req::SetConfig(id, v) => {
                        want_config.insert(id.clone(), v.clone());
                        if let Ok(val) = serde_json::from_value::<SessionConfigOptionValue>(serde_json::json!({ "value": v })) {
                            for sid in live(&branches, &active, &last_session) {
                                // The agent answers with the updated option list; keep it as the source of truth.
                                if let Ok(r) = cx.send_request(SetSessionConfigOptionRequest::new(sid, id.clone(), val.clone())).block_task().await {
                                    let cfg = serde_json::to_value(&r).unwrap_or_default();
                                    state.send_modify(|s| s.config = config(&cfg["configOptions"]));
                                }
                            }
                        }
                    }
                    Req::Cancel(chat) => {
                        if let Some(sid) = active.get(&chat) {
                            cx.send_notification(CancelNotification::new(sid.clone())).ok();
                        }
                    }
                    Req::Adopt(head) => {
                        if let Some(s) = forks.remove(&head) {
                            branches.insert(head, s);
                        }
                    }
                }
            }
            Ok(())
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod probe {
    #[test]
    #[ignore = "spawns a real agent (KOJIRO_ACP)"]
    fn exposes_state() {
        crate::adopt_login_path(); // exercise the Finder-launch PATH fix
        let rt = tokio::runtime::Runtime::new().unwrap();
        let acp = super::Acp::spawn(rt.handle(), "probe", &std::env::var("KOJIRO_ACP").unwrap(), None, std::env::var("KOJIRO_SANDBOX").is_ok(), &Default::default());
        rt.block_on(async {
            let mut st = acp.state.clone();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(20), async {
                loop {
                    st.changed().await.ok();
                    if !st.borrow().modes.is_empty() || !st.borrow().config.is_empty() || st.borrow().error.is_some() {
                        tokio::time::sleep(std::time::Duration::from_millis(800)).await; // let commands arrive
                        break;
                    }
                }
            })
            .await;
            let s = st.borrow().clone();
            println!("agent: {} {} connected={} err={:?} images={} audio={}", s.name, s.version, s.connected, s.error, s.images, s.audio);
            println!("mode: {:?}  modes: {:?}", s.mode, s.modes.iter().map(|m| &m.id).collect::<Vec<_>>());
            for c in &s.config {
                println!("config {} ({}) = {:?}", c.id, c.name, c.value);
            }
            println!("commands: {:?}", s.commands.iter().map(|c| &c.name).collect::<Vec<_>>());
            let chat = uuid::Uuid::new_v4();
            for (i, (parent, head)) in [(None, uuid::Uuid::new_v4())].into_iter().enumerate() {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                acp.prompt(super::Turn { chat, prev_user: parent, head, transcript: "Reply with just: one".into(), latest: "Reply with just: one".into(), media: vec![], tx, ephemeral: false, cwd: None });
                while let Some(ev) = rx.recv().await {
                    match ev {
                        crate::llm::Ev::Delta(d) => print!("{d}"),
                        crate::llm::Ev::Done(r) => { println!("  [turn {i} done {:?}]", r.map_err(|e| e.to_string())); break }
                        _ => {}
                    }
                }
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                acp.prompt(super::Turn { chat, prev_user: Some(head), head: uuid::Uuid::new_v4(), transcript: "?".into(), latest: "Now reply with just: two".into(), media: vec![], tx, ephemeral: false, cwd: None });
                while let Some(ev) = rx.recv().await {
                    match ev {
                        crate::llm::Ev::Delta(d) => print!("{d}"),
                        crate::llm::Ev::Done(r) => { println!("  [turn 2 done {:?}]", r.map_err(|e| e.to_string())); break }
                        _ => {}
                    }
                }
            }
        });
    }
}

#[cfg(test)]
#[test]
#[ignore = "spawns a real agent (KOJIRO_ACP); runs KOJIRO_CMD (default /context) in an empty chat"]
fn slash_command() {
    crate::adopt_login_path();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let acp = Acp::spawn(rt.handle(), "probe", &std::env::var("KOJIRO_ACP").unwrap(), None, true, &Default::default());
    rt.block_on(async {
        let chat = crate::store::Chat::new();
        let cmd = std::env::var("KOJIRO_CMD").unwrap_or("/context".into());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        acp.prompt(Turn::command(&chat, cmd, tx));
        let mut out = String::new();
        while let Some(ev) = rx.recv().await {
            if matches!(ev, crate::llm::Ev::Thought(_) | crate::llm::Ev::Step(_) | crate::llm::Ev::Plan(_)) {
                println!("model activity: {ev:?}");
            }
            if let crate::llm::Ev::Usage { used, size, cost } = &ev {
                println!("usage: used={used} size={size} cost={cost:?}");
            }
            if let crate::llm::Ev::Tokens(k) = &ev {
                println!("tokens: {k:?}");
            }
            match ev {
                crate::llm::Ev::Delta(d) => out += &d,
                crate::llm::Ev::Done(r) => { println!("done: {r:?}"); break }
                _ => {}
            }
        }
        println!("--- output ---\n{}", out.chars().take(1500).collect::<String>());
    });
}

#[cfg(test)]
#[test]
#[ignore = "spawns a real agent (KOJIRO_ACP): prints usage_update events and /context output"]
fn usage_probe() {
    crate::adopt_login_path();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let acp = Acp::spawn(rt.handle(), "probe", &std::env::var("KOJIRO_ACP").unwrap(), None, true, &Default::default());
    rt.block_on(async {
        let mut chat = crate::store::Chat::new();
        chat.push(None, crate::store::Role::User, "Reply with just: ok".into(), vec![], None);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        acp.prompt(Turn::for_chat(&chat, tx).unwrap());
        while let Some(ev) = rx.recv().await {
            match ev {
                crate::llm::Ev::Usage { used, size, cost } => println!("usage: {used}/{size} cost={cost:?}"),
                crate::llm::Ev::Tokens(k) => println!("tokens: {k:?} hit={:.2}", k.hit_rate()),
                crate::llm::Ev::Done(r) => { println!("turn done: {r:?}"); break }
                _ => {}
            }
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        acp.prompt(Turn::command(&chat, "/context".into(), tx));
        let mut out = String::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                crate::llm::Ev::Delta(d) => out += &d,
                crate::llm::Ev::Usage { used, size, .. } => println!("usage(/context): {used}/{size}"),
                crate::llm::Ev::Done(_) => break,
                _ => {}
            }
        }
        println!("--- /context ---\n{out}");
    });
}

#[cfg(test)]
#[test]
#[ignore = "spawns a real agent (KOJIRO_ACP): sends a solid-red PNG and asks for its colour"]
fn image_roundtrip() {
    crate::adopt_login_path();
    let dir = std::env::temp_dir().join(format!("kojiro-img-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("files")).unwrap();
    // SAFETY: test-local; set before anything reads the data dir.
    unsafe { std::env::set_var("KOJIRO_DIR", &dir) };
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(64, 64, image::Rgb([220, 20, 20])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let att = crate::store::Attachment::from_bytes("red.png", "image/png", png.get_ref()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let acp = Acp::spawn(rt.handle(), "probe", &std::env::var("KOJIRO_ACP").unwrap(), None, true, &Default::default());
    rt.block_on(async {
        let mut chat = crate::store::Chat::new();
        chat.push(None, crate::store::Role::User, "What single colour fills this image? Answer with one word.".into(), vec![att], None);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let turn = Turn::for_chat(&chat, tx).unwrap();
        println!("media in turn: {}", turn.media.len());
        acp.prompt(turn);
        let mut out = String::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                crate::llm::Ev::Delta(d) => out += &d,
                crate::llm::Ev::Done(r) => { println!("done: {r:?}"); break }
                _ => {}
            }
        }
        println!("answer: {out}");
        assert!(out.to_lowercase().contains("red"), "{out}");
    });
}

#[cfg(test)]
mod step_tests {
    use crate::store::Step;
    use serde_json::json;

    /// A tool call and its update, from their wire form: the command, then status and a diff.
    #[test]
    fn tool_calls_map_to_steps() {
        let call = json!({"toolCallId": "c1", "title": "Run tests", "kind": "execute", "status": "pending", "rawInput": {"command": "cargo test"}});
        let mut steps = vec![super::step_of(&call)];
        assert_eq!((steps[0].kind.as_str(), steps[0].input.as_str(), steps[0].status.as_str()), ("execute", "cargo test", "pending"));
        let update = json!({"toolCallId": "c1", "status": "completed", "content": [
            {"type": "content", "content": {"type": "text", "text": "ok"}},
            {"type": "diff", "path": "src/a.rs", "oldText": "a\nb", "newText": "a\nc"}
        ], "locations": [{"path": "src/a.rs"}]});
        Step::upsert(&mut steps, super::step_of(&update));
        assert_eq!(steps.len(), 1);
        let s = &steps[0];
        assert_eq!((s.title.as_str(), s.status.as_str(), s.path.as_str()), ("Run tests", "completed", "src/a.rs"));
        assert!(s.output.contains("ok") && s.output.contains("-b") && s.output.contains("+c"), "{}", s.output);
    }
}

#[cfg(test)]
#[test]
#[ignore = "spawns a real agent (KOJIRO_ACP): a command's output must not reach the conversation"]
fn commands_stay_out_of_the_conversation() {
    crate::adopt_login_path();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let acp = Acp::spawn(rt.handle(), "probe", &std::env::var("KOJIRO_ACP").unwrap(), None, true, &Default::default());
    rt.block_on(async {
        async fn reply(rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::llm::Ev>) -> String {
            let mut out = String::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    crate::llm::Ev::Delta(d) => out += &d,
                    crate::llm::Ev::Done(r) => {
                        r.unwrap();
                        break;
                    }
                    _ => {}
                }
            }
            out
        }
        let mut chat = crate::store::Chat::new();
        let u = chat.push(None, crate::store::Role::User, "Reply with just: ok".into(), vec![], None);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        acp.prompt(Turn::for_chat(&chat, tx).unwrap());
        let a = reply(&mut rx).await;
        chat.push(Some(u), crate::store::Role::Assistant, a, vec![], None);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        acp.prompt(Turn::command(&chat, "/cost".into(), tx));
        println!("/cost: {}", reply(&mut rx).await.chars().take(80).collect::<String>());
        let h = chat.head;
        chat.push(h, crate::store::Role::User, "Did any slash command or its output (like /cost) appear earlier in this conversation? Answer only yes or no.".into(), vec![], None);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        acp.prompt(Turn::for_chat(&chat, tx).unwrap());
        let answer = reply(&mut rx).await;
        println!("answer: {answer}");
        assert!(answer.to_lowercase().contains("no"), "{answer}");
    });
}

#[cfg(test)]
#[test]
fn voice_messages_ride_along() {
    let dir = std::env::temp_dir().join(format!("kojiro-voice-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("files")).unwrap();
    // SAFETY: test-local; set before anything reads the data dir.
    unsafe { std::env::set_var("KOJIRO_DIR", &dir) };
    let wav = crate::dictate::wav(&vec![0.; 8_000], 16_000);
    let voice = crate::store::Attachment::from_bytes("Voice message.wav", "audio/wav", &wav).unwrap();
    let mut chat = crate::store::Chat::new();
    chat.push(None, crate::store::Role::User, "what's on my calendar".into(), vec![voice], None);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let turn = Turn::for_chat(&chat, tx).unwrap();
    assert_eq!(turn.media.len(), 1);
    assert_eq!(turn.media[0].0, "audio/wav");
    // The words are the transcript; the audio isn't inlined as a "binary attachment".
    let m = chat.thread()[0].clone();
    assert_eq!(crate::llm::flat_text(&chat, &m), "what's on my calendar");
    std::fs::remove_dir_all(dir).ok();
}

#[cfg(test)]
#[test]
#[ignore = "spawns a real agent (KOJIRO_ACP) and sends KOJIRO_WAV as a voice message"]
fn voice_roundtrip() {
    crate::adopt_login_path();
    let wav = std::fs::read(std::env::var("KOJIRO_WAV").unwrap()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let acp = Acp::spawn(rt.handle(), "probe", &std::env::var("KOJIRO_ACP").unwrap(), None, true, &Default::default());
    rt.block_on(async {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let media = vec![("audio/wav".to_string(), base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &wav))];
        let q = "What does the attached voice message say? Reply with just the secret word.".to_string();
        acp.prompt(Turn { chat: Uuid::new_v4(), prev_user: None, head: Uuid::new_v4(), transcript: q.clone(), latest: q, media, tx, ephemeral: false, cwd: None });
        let mut out = String::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                crate::llm::Ev::Delta(d) => out += &d,
                crate::llm::Ev::Done(r) => {
                    println!("done: {r:?}");
                    break;
                }
                _ => {}
            }
        }
        println!("reply: {out}");
    });
}
