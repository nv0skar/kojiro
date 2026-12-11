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
            CancelNotification, ContentBlock, InitializeRequest, McpServer, McpServerStdio, NewSessionRequest, PermissionOptionKind,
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentState {
    pub connected: bool,
    pub name: String,
    pub version: String,
    pub modes: Vec<Choice>,
    pub mode: Option<String>,
    pub config: Vec<ConfigOpt>,
    pub commands: Vec<Command>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConfigOpt {
    pub id: String,
    pub name: String,
    pub description: String,
    pub value: ConfigValue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConfigValue {
    Select { current: String, options: Vec<Choice> },
    Bool(bool),
}

#[derive(Clone, Debug, PartialEq)]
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
    pub tx: mpsc::UnboundedSender<Ev>,
    /// Slash commands: run in the chat's session but don't advance what the session has "seen",
    /// so the next real turn still reuses it (and settings like /model stick).
    pub ephemeral: bool,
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
            tx,
            ephemeral: false,
        })
    }

    /// A slash command for `chat`'s session (output isn't part of the conversation).
    pub fn command(chat: &crate::store::Chat, text: String, tx: mpsc::UnboundedSender<Ev>) -> Self {
        use crate::store::Role;
        let prev_user = chat.thread().iter().rev().find(|m| m.role == Role::User).map(|m| m.id);
        Self { chat: chat.id, prev_user, head: uuid::Uuid::new_v4(), transcript: crate::llm::transcript(chat), latest: text, tx, ephemeral: true }
    }
}

enum Req {
    Prompt(Turn),
    SetMode(String),
    SetConfig(String, Value),
    Cancel(Uuid),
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
            tx.send(Ev::Done(Err(anyhow::anyhow!("agent connection closed")))).ok();
        }
    }
    pub fn set_mode(&self, id: String) {
        self.tx.send(Req::SetMode(id)).ok();
    }
    pub fn set_config(&self, id: String, v: Value) {
        self.tx.send(Req::SetConfig(id, v)).ok();
    }
    pub fn cancel(&self, chat: Uuid) {
        self.tx.send(Req::Cancel(chat)).ok();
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
            Backend::Acp { command, cwd, sandbox } => Some(format!("{command}|{}|{sandbox}", work_dir(&p.name, cwd.as_deref(), *sandbox).display())),
            Backend::AcpWs { url, .. } => Some(format!("ws|{url}")),
            Backend::Openai { .. } => None,
        }
    }

    /// Start the connection a provider needs (stdio agent or WebSocket), if it is an agent.
    pub fn for_provider(rt: &tokio::runtime::Handle, p: &crate::store::Provider, mcp: &BTreeMap<String, String>) -> Option<Self> {
        use crate::store::Backend;
        match &p.backend {
            Backend::Acp { command, cwd, sandbox } => Some(Self::spawn(rt, &p.name, command, cwd.as_deref(), *sandbox, mcp)),
            Backend::AcpWs { url, token } => Some(Self::connect_ws(rt, url, token.as_deref(), mcp)),
            Backend::Openai { .. } => None,
        }
    }

    /// Connect to an ACP agent over WebSocket (e.g. `kj bridge` on another machine).
    pub fn connect_ws(rt: &tokio::runtime::Handle, url: &str, token: Option<&str>, mcp: &BTreeMap<String, String>) -> Self {
        Self::start(rt, format!("ws|{url}"), Endpoint::Ws { url: url.into(), token: token.map(Into::into) }, dirs::home_dir().unwrap_or_default(), mcp)
    }

    pub fn spawn(rt: &tokio::runtime::Handle, name: &str, command: &str, cwd: Option<&std::path::Path>, sandbox: bool, mcp: &BTreeMap<String, String>) -> Self {
        let cwd = work_dir(name, cwd, sandbox);
        std::fs::create_dir_all(&cwd).ok();
        let run_cmd = if sandbox { sandboxed(command, &cwd) } else { command.to_string() };
        Self::start(rt, format!("{command}|{}|{sandbox}", cwd.display()), Endpoint::Stdio(run_cmd), cwd, mcp)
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

/// Wrap `command` in `sandbox-exec` with a profile that confines writes to `cwd`, temp dirs and
/// the agent's own config. The profile is written next to kojiro's data.
pub(crate) fn sandboxed(command: &str, cwd: &std::path::Path) -> String {
    let home = dirs::home_dir().unwrap_or_default();
    let tmp = std::env::temp_dir();
    let q = |p: &std::path::Path| format!("{:?}", p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).display().to_string());
    let profile = format!(
        "(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write*\n  (subpath {cwd})\n  (subpath {tmp})\n  (subpath \"/private/tmp\")\n  (subpath \"/private/var/folders\")\n  (subpath {claude})\n  (literal {claude_json})\n  (subpath \"/dev\"))\n",
        cwd = q(cwd),
        tmp = q(&tmp),
        claude = q(&home.join(".claude")),
        claude_json = format!("{:?}", home.join(".claude.json").display().to_string()),
    );
    let file = crate::store::dir().join("sandbox.sb");
    std::fs::write(&file, profile).ok();
    format!("sandbox-exec -f {} {command}", shell_quote(&file.display().to_string()))
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Session working directory: explicit, else a per-provider scratch dir when sandboxed, else $HOME.
pub fn work_dir(name: &str, cwd: Option<&std::path::Path>, sandbox: bool) -> std::path::PathBuf {
    cwd.map(std::path::Path::to_path_buf).unwrap_or_else(|| {
        if sandbox {
            let slug: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
            std::env::temp_dir().join("kojiro-agent").join(slug)
        } else {
            dirs::home_dir().unwrap_or_default()
        }
    })
}

/// Run one assistant turn for `chat`'s current branch: through `agent` when the provider is an
/// ACP agent, else the OpenAI-compatible client. Events arrive on `tx`, ending with `Ev::Done`.
pub async fn reply(set: &crate::store::Settings, chat: &crate::store::Chat, agent: Option<&Acp>, image: bool, effort: Option<&'static str>, tx: mpsc::UnboundedSender<Ev>) {
    match agent {
        Some(a) => match Turn::for_chat(chat, tx.clone()) {
            Some(t) => a.prompt(t),
            None => {
                tx.send(Ev::Done(Err(anyhow::anyhow!("nothing to send")))).ok();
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
        Endpoint::Stdio(cmd) => session(cmd.parse::<AcpAgent>()?, cwd, mcp, rx, state).await,
        Endpoint::Ws { url, token } => session(crate::ws::connect(&url, token.as_deref()).await?, cwd, mcp, rx, state).await,
    }
}

/// The session loop over any ACP transport (stdio process or WebSocket lines).
async fn session(
    agent: impl agent_client_protocol::ConnectTo<agent_client_protocol::Client> + 'static,
    cwd: std::path::PathBuf,
    mcp: Vec<McpServer>,
    mut rx: mpsc::UnboundedReceiver<Req>,
    state: watch::Sender<AgentState>,
) -> anyhow::Result<()> {
    let router: Router = Default::default();
    let (r1, s1) = (router.clone(), state.clone());
    agent_client_protocol::Client
        .v1()
        .on_receive_notification(
            async move |n: SessionNotification, _cx| {
                let sid = serde_json::to_value(&n.session_id).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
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
                        SessionUpdate::ToolCall(tc) => Some(Ev::Tool(tc.title)),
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
            state.send_modify(|s| {
                s.connected = true;
                s.error = None;
                s.name = info["title"].as_str().or(info["name"].as_str()).unwrap_or("agent").into();
                s.version = info["version"].as_str().unwrap_or_default().into();
            });

            // One live session per branch tip: last message a session has seen → session. Message
            // ids are unique across chats, so switching back to a branch resumes its session
            // instead of replaying the transcript. `active`: chat → session of its running turn.
            let mut branches: HashMap<Uuid, SessionId> = HashMap::new();
            let mut active: HashMap<Uuid, SessionId> = HashMap::new();
            let (mut want_mode, mut want_config): (Option<String>, BTreeMap<String, Value>) = (None, BTreeMap::new());

            let new_session = async |cx: &ConnectionTo<Agent>, want_mode: &Option<String>, want_config: &BTreeMap<String, Value>| -> Result<SessionId, agent_client_protocol::Error> {
                let r = cx.send_request(NewSessionRequest::new(cwd.clone()).mcp_servers(mcp.clone())).block_task().await?;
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
                Ok(r.session_id)
            };

            // Warm session: makes modes/config/commands visible before the first message.
            let warm = new_session(&cx, &want_mode, &want_config).await?;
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
                        let reuse = branches.remove(&tip);
                        let fresh = reuse.is_none();
                        let sid = match reuse {
                            Some(s) => s,
                            None => match spare.take() {
                                Some(s) => s,
                                None => new_session(&cx, &want_mode, &want_config).await?,
                            },
                        };
                        // A fresh session is primed with the branch's transcript; commands are
                        // always sent verbatim (the agent must see `/cmd` as the whole prompt).
                        let text = if fresh && !t.ephemeral { t.transcript.clone() } else { t.latest.clone() };
                        if !t.ephemeral {
                            branches.insert(t.head, sid.clone());
                        } else if !fresh || t.prev_user.is_none() {
                            // Same tip afterwards; settings like /model stick for the next turn.
                            // (A fresh session for a chat with history lacks that history: drop it.)
                            branches.insert(tip, sid.clone());
                        }
                        active.insert(t.chat, sid.clone());
                        last_session = Some(sid.clone());
                        let key = serde_json::to_value(&sid).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                        router.lock().unwrap().insert(key.clone(), t.tx.clone());
                        let (cx2, router2, tx) = (cx.clone(), router.clone(), t.tx);
                        cx.spawn(async move {
                            let r = cx2.send_request(PromptRequest::new(sid, vec![ContentBlock::Text(TextContent::new(text))])).block_task().await;
                            router2.lock().unwrap().remove(&key);
                            tx.send(Ev::Done(r.map(|_| ()).map_err(|e| anyhow::anyhow!("{e}")))).ok();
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
            println!("agent: {} {} connected={} err={:?}", s.name, s.version, s.connected, s.error);
            println!("mode: {:?}  modes: {:?}", s.mode, s.modes.iter().map(|m| &m.id).collect::<Vec<_>>());
            for c in &s.config {
                println!("config {} ({}) = {:?}", c.id, c.name, c.value);
            }
            println!("commands: {:?}", s.commands.iter().map(|c| &c.name).collect::<Vec<_>>());
            let chat = uuid::Uuid::new_v4();
            for (i, (parent, head)) in [(None, uuid::Uuid::new_v4())].into_iter().enumerate() {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                acp.prompt(super::Turn { chat, prev_user: parent, head, transcript: "Reply with just: one".into(), latest: "Reply with just: one".into(), tx, ephemeral: false });
                while let Some(ev) = rx.recv().await {
                    match ev {
                        crate::llm::Ev::Delta(d) => print!("{d}"),
                        crate::llm::Ev::Done(r) => { println!("  [turn {i} done {:?}]", r.map_err(|e| e.to_string())); break }
                        _ => {}
                    }
                }
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                acp.prompt(super::Turn { chat, prev_user: Some(head), head: uuid::Uuid::new_v4(), transcript: "?".into(), latest: "Now reply with just: two".into(), tx, ephemeral: false });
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
            match ev {
                crate::llm::Ev::Delta(d) => out += &d,
                crate::llm::Ev::Done(r) => { println!("done: {r:?}"); break }
                _ => {}
            }
        }
        println!("--- output ---\n{}", out.chars().take(1500).collect::<String>());
    });
}
