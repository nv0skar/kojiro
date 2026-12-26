//! MCP: a client hub exposing configured servers' tools to the model, and `kojiro mcp`, an
//! stdio server that gives any MCP host (kojiro itself included) kojiro's chats, search,
//! knowledge-folder pages and settings, and lets it ask kojiro's providers.

use anyhow::Result;
use rmcp::{
    ServiceExt,
    handler::server::wrapper::{Json, Parameters},
    model::{CallToolRequestParams, Tool},
    service::{RoleClient, RunningService},
    tool, tool_router,
    transport::TokioChildProcess,
};
use serde_json::{Value, json};

use crate::{
    client::Link,
    proto::{Meta, Req, Resp, Source},
    store::{Chat, Role, Settings},
};

pub struct Hub {
    servers: Vec<(String, RunningService<RoleClient, ()>, Vec<Tool>)>,
}

impl Hub {
    pub async fn connect(s: &Settings) -> Self {
        let mut servers = Vec::new();
        for (name, cmd) in &s.mcp_servers {
            let run = async {
                let mut it = cmd.split_whitespace();
                let mut c = tokio::process::Command::new(it.next().unwrap_or_default());
                c.args(it);
                let svc = ().serve(TokioChildProcess::new(c)?).await?;
                let tools = svc.list_all_tools().await?;
                anyhow::Ok((name.clone(), svc, tools))
            };
            match run.await {
                Ok(s) => servers.push(s),
                Err(e) => eprintln!("mcp {name}: {e:#}"),
            }
        }
        Self { servers }
    }

    /// OpenAI `tools` array; names are `server__tool`.
    pub fn openai_tools(&self) -> Vec<Value> {
        self.servers
            .iter()
            .flat_map(|(s, _, tools)| tools.iter().map(move |t| (s, t)))
            .map(|(s, t)| json!({"type": "function", "function": {
                "name": format!("{s}__{}", t.name),
                "description": t.description,
                "parameters": t.input_schema,
            }}))
            .collect()
    }

    pub async fn call(&self, name: &str, args: &str) -> String {
        let Some((srv, tool)) = name.split_once("__") else { return format!("unknown tool {name}") };
        let Some((_, svc, _)) = self.servers.iter().find(|(s, ..)| s == srv) else {
            return format!("unknown server {srv}");
        };
        let params = json!({"name": tool, "arguments": serde_json::from_str::<Value>(args).unwrap_or(json!({}))});
        let res = async { Ok::<_, anyhow::Error>(svc.call_tool(serde_json::from_value::<CallToolRequestParams>(params)?).await?) };
        match res.await {
            Ok(r) => serde_json::to_string(&r.content).unwrap_or_default(),
            Err(e) => format!("error: {e:#}"),
        }
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Patch {
    /// JSON merge-patch (RFC 7396) applied to the settings object. API keys read back as "…"
    /// keep their stored value.
    patch: Value,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ListChats {
    /// Only chats whose title or messages match (words and meaning).
    query: Option<String>,
    folder: Option<String>,
    #[serde(default)]
    pinned: bool,
    /// At most this many (default 30).
    limit: Option<usize>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ReadChat {
    /// Chat id (an 8-character prefix is enough) or part of its title.
    chat: String,
    /// Every branch, not only the current one.
    #[serde(default)]
    all_branches: bool,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct SearchArgs {
    query: String,
    /// At most this many hits (default 20).
    limit: Option<usize>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ReadDocument {
    /// Document id, from a search hit, a citation (`kojiro://doc/<doc>/<page>`) or a passage
    /// kojiro attached.
    doc: String,
    /// Start at this page (default 1); a long document comes in parts, each saying where the next
    /// one starts.
    from: Option<usize>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ReadPage {
    /// Document id, from a search hit or a citation (`kojiro://doc/<doc>/<page>`).
    doc: String,
    page: usize,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Ask {
    message: String,
    /// Continue this chat (id prefix or part of its title); a new chat when absent.
    chat: Option<String>,
    /// Provider name for this turn (default: the active one).
    provider: Option<String>,
    /// Give the model passages from the knowledge folders, cited as [n].
    #[serde(default)]
    docs: bool,
}

/// `kojiro mcp`: kojiro's chats, knowledge folders and settings for any MCP host, through the
/// kernel (started on demand).
#[derive(Default)]
struct KojiroServer {
    link: tokio::sync::OnceCell<Link>,
}

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

#[rmcp::tool_handler(
    name = "kojiro",
    instructions = "kojiro is the user's chat history and knowledge folders (their documents: PDFs, notes, pages). In a kojiro chat, kojiro attaches what a message needs to the message itself: passages it found (numbered sources with their doc id) and anything the user referenced with @. Those are already in your context. Use these tools to go further: search for more, read_page for one page of a document, read_document for a whole document (when passages or a summary aren't enough), read_chat for a chat. The documents are kojiro's to serve; don't look for them on disk."
)]
impl rmcp::ServerHandler for KojiroServer {}

#[tool_router]
impl KojiroServer {
    async fn link(&self) -> Result<&Link, String> {
        self.link.get_or_try_init(Link::connect).await.map_err(err)
    }

    #[tool(description = "Read kojiro settings (providers, mcp_servers, folders, system_prompt, engines…). API keys and tokens read as \"…\".")]
    fn get_settings(&self) -> Json<Value> {
        Json(redacted(&Settings::load()))
    }

    #[tool(description = "Update kojiro settings with a JSON merge-patch; returns the new settings (keys redacted)")]
    fn update_settings(&self, Parameters(Patch { patch }): Parameters<Patch>) -> Result<Json<Value>, String> {
        patch_settings(&patch).map(|s| Json(redacted(&s))).map_err(err)
    }

    #[tool(description = "List kojiro chats, most recently updated first: id, title, folder, pinned, updated (unix seconds), message count. `query` matches titles and messages by words and meaning.")]
    async fn list_chats(&self, Parameters(a): Parameters<ListChats>) -> Result<String, String> {
        let link = self.link().await?;
        let all = link.chats().await.map_err(err)?;
        let order: Option<Vec<uuid::Uuid>> = match &a.query {
            Some(q) => match link.ask(Req::Search { query: q.clone(), limit: 200 }).await.map_err(err)? {
                Resp::Hits(h) => Some(h.iter().filter_map(|h| h.chat()).collect()),
                _ => None,
            },
            None => None,
        };
        let mut seen = std::collections::HashSet::new();
        let chats: Vec<&Meta> = match &order {
            Some(ids) => ids.iter().filter_map(|id| all.iter().find(|c| c.id == *id)).collect(),
            None => all.iter().collect(),
        };
        let out: Vec<Value> = chats
            .into_iter()
            .filter(|c| seen.insert(c.id) && a.folder.as_ref().is_none_or(|f| c.folder.as_ref() == Some(f)) && (!a.pinned || c.pinned))
            .take(a.limit.unwrap_or(30))
            .map(|c| json!({"id": c.id, "title": c.title, "folder": c.folder, "pinned": c.pinned, "updated": c.updated, "messages": c.msgs}))
            .collect();
        Ok(serde_json::to_string_pretty(&out).unwrap_or_default())
    }

    #[tool(description = "Read a kojiro chat as Markdown (its current branch, or every branch). Document citations are kojiro://doc/<doc>/<page> links: read them with read_page.")]
    async fn read_chat(&self, Parameters(a): Parameters<ReadChat>) -> Result<String, String> {
        let c = self.link().await?.find(&a.chat).await.map_err(err)?;
        let mut out = format!("<!-- chat {} -->\n{}", c.id, crate::io::to_markdown(&c));
        if a.all_branches {
            for leaf in c.leaves().into_iter().filter(|l| Some(*l) != c.head) {
                let mut b = c.clone();
                b.head = Some(leaf);
                out += &format!("\n\n---\n<!-- branch ending at message {leaf} -->\n{}", crate::io::to_markdown(&b));
            }
        }
        Ok(out)
    }

    #[tool(description = "Search kojiro: chat titles, messages and knowledge-folder document pages, by words and by meaning. Hits give the chat (and message) or the document page. In a kojiro chat the passages relevant to the message are usually attached already: search for more, not for those.")]
    async fn search(&self, Parameters(a): Parameters<SearchArgs>) -> Result<String, String> {
        let link = self.link().await?;
        let Resp::Hits(hits) = link.ask(Req::Search { query: a.query, limit: a.limit.unwrap_or(20) }).await.map_err(err)? else { return Err("unexpected answer".into()) };
        let titles: std::collections::HashMap<uuid::Uuid, String> = link.chats().await.map_err(err)?.into_iter().map(|m| (m.id, m.title)).collect();
        let out: Vec<Value> = hits
            .iter()
            .map(|h| match &h.source {
                Source::Chat { chat, msg } => json!({"chat": chat, "title": titles.get(chat), "message": msg, "snippet": h.snippet, "matched": format!("{:?}", h.how).to_lowercase()}),
                Source::Doc { doc, page, path } => json!({"doc": doc, "page": page, "path": path, "snippet": h.snippet, "matched": format!("{:?}", h.how).to_lowercase()}),
            })
            .collect();
        Ok(serde_json::to_string_pretty(&out).unwrap_or_default())
    }

    #[tool(description = "The text of one page of a knowledge-folder document (doc id from a search hit, a citation kojiro://doc/<doc>/<page>, or a passage kojiro attached to the message). Pages kojiro hasn't read come straight from the file's text layer.")]
    async fn read_page(&self, Parameters(a): Parameters<ReadPage>) -> Result<String, String> {
        let doc = a.doc.parse().map_err(|e: uuid::Error| e.to_string())?;
        match self.link().await?.ask(Req::Page { doc, page: a.page }).await.map_err(err)? {
            Resp::Text(t) => Ok(t),
            _ => Err("unexpected answer".into()),
        }
    }

    #[tool(description = "The whole text of a knowledge-folder document, every page marked, in parts of about 20k tokens (each says where the next starts). For when passages or a summary aren't enough: a document not distilled, a summary that missed something, a question about all of it.")]
    async fn read_document(&self, Parameters(a): Parameters<ReadDocument>) -> Result<String, String> {
        let doc = a.doc.parse().map_err(|e: uuid::Error| e.to_string())?;
        match self.link().await?.ask(Req::Document { doc, from: a.from.unwrap_or(1) }).await.map_err(err)? {
            Resp::Text(t) => Ok(t),
            _ => Err("unexpected answer".into()),
        }
    }

    #[tool(description = "kojiro's knowledge folders: their documents and how many pages kojiro has read (read pages are searchable by meaning; any page can be opened with read_page)")]
    async fn list_roots(&self) -> Result<String, String> {
        match self.link().await?.ask(Req::Roots).await.map_err(err)? {
            Resp::Roots(r) => Ok(serde_json::to_string_pretty(&r).unwrap_or_default()),
            _ => Err("unexpected answer".into()),
        }
    }

    #[tool(description = "Send a message in a kojiro chat (a new one unless `chat` is given) and wait for the reply, with the active provider or `provider`. The exchange is saved in kojiro. Returns the reply and the chat id.")]
    async fn ask(&self, Parameters(a): Parameters<Ask>) -> Result<String, String> {
        let link = self.link().await?;
        let mut c = match &a.chat {
            Some(q) => link.find(q).await.map_err(err)?,
            None => {
                let mut c = Chat::new();
                c.title = a.message.lines().next().unwrap_or_default().chars().take(60).collect();
                c
            }
        };
        c.push(c.head, Role::User, a.message, vec![], None);
        let reply = link.turn(&c, false, None, a.provider, a.docs, |_| {}).await.map_err(err)?;
        Ok(format!("{reply}\n\n<!-- chat {} -->", c.id))
    }
}

/// Applies a JSON merge-patch to the stored settings and saves them; secrets the patch carries as
/// "…" keep their stored value.
pub fn patch_settings(patch: &Value) -> Result<Settings> {
    let old = serde_json::to_value(Settings::load())?;
    let mut v = old.clone();
    json_patch::merge(&mut v, patch);
    restore_secrets(&mut v, &old);
    let s: Settings = serde_json::from_value(v)?;
    s.save()?;
    Ok(s)
}

/// Settings as JSON with API keys and tokens shown as "…".
pub fn redacted(s: &Settings) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(m) => {
                for (k, x) in m.iter_mut() {
                    if SECRET.contains(&k.as_str()) && x.as_str().is_some_and(|s| !s.is_empty()) {
                        *x = json!(HIDDEN);
                    } else {
                        walk(x);
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(s).unwrap_or_default();
    walk(&mut v);
    v
}

const SECRET: [&str; 3] = ["key", "token", "api_key"];
const HIDDEN: &str = "…";

/// Puts back the stored value of every secret the patch carried as "…": a host that read the
/// redacted settings and wrote them back (arrays are replaced whole by a merge-patch). Array
/// items pair by `name` when they have one, else by position.
fn restore_secrets(new: &mut Value, old: &Value) {
    match (new, old) {
        (Value::Object(n), Value::Object(o)) => {
            for (k, x) in n.iter_mut() {
                match o.get(k) {
                    Some(prev) if x.as_str() == Some(HIDDEN) && SECRET.contains(&k.as_str()) => *x = prev.clone(),
                    Some(prev) => restore_secrets(x, prev),
                    None => {}
                }
            }
        }
        (Value::Array(n), Value::Array(o)) => {
            for (i, x) in n.iter_mut().enumerate() {
                let name = x.get("name").cloned();
                let prev = name.and_then(|nm| o.iter().find(|p| p.get("name") == Some(&nm))).or_else(|| o.get(i));
                if let Some(prev) = prev {
                    restore_secrets(x, prev);
                }
            }
        }
        _ => {}
    }
}

pub async fn serve() -> Result<()> {
    KojiroServer::default().serve(rmcp::transport::stdio()).await?.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_hidden_and_survive_a_round_trip() {
        let old = json!({"providers": [{"name": "a", "backend": {"kind": "openai", "key": "sk-a"}}, {"name": "b", "backend": {"kind": "openai", "key": "sk-b"}}], "sync": {"url": "x", "token": "t"}});
        // The host reads the redacted form, reorders the providers and renames nothing.
        let mut new = json!({"providers": [{"name": "b", "backend": {"kind": "openai", "key": "…"}}, {"name": "a", "backend": {"kind": "openai", "key": "sk-new"}}], "sync": {"url": "y", "token": "…"}});
        restore_secrets(&mut new, &old);
        assert_eq!(new["providers"][0]["backend"]["key"], "sk-b");
        assert_eq!(new["providers"][1]["backend"]["key"], "sk-new");
        assert_eq!(new["sync"]["token"], "t");
    }
}
