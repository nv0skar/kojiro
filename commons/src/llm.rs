//! Backends. Each run streams `Ev`s over a channel so the UI thread only ever touches signals.

use std::{collections::BTreeMap, path::PathBuf};

use anyhow::{Context, Result};
use async_openai::{Client, config::OpenAIConfig};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    mcp::Hub,
    store::{Attachment, Backend, Chat, Msg, Role, Settings, dir},
};

/// Tokens of one turn: fresh input, input read from and written to the prompt cache, output and
/// (when broken out) reasoning.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub thought: u64,
}

impl Tokens {
    /// The share of the turn's input served from the cache.
    pub fn hit_rate(&self) -> f64 {
        let all = self.input + self.cache_read + self.cache_write;
        if all == 0 { 0. } else { self.cache_read as f64 / all as f64 }
    }
}

impl std::ops::AddAssign for Tokens {
    fn add_assign(&mut self, o: Self) {
        (self.input, self.cache_read, self.cache_write, self.output, self.thought) = (self.input + o.input, self.cache_read + o.cache_read, self.cache_write + o.cache_write, self.output + o.output, self.thought + o.thought);
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Ev {
    Delta(String),
    /// Reasoning / thought stream (shown live, collapsible).
    Thought(String),
    /// A tool call, new or updated (ACP `tool_call` / `tool_call_update`, an MCP call of an
    /// OpenAI-compatible model): merged by id ([`crate::store::Step::upsert`]).
    Step(crate::store::Step),
    /// The agent's plan, whole (ACP `plan`).
    Plan(Vec<crate::store::PlanItem>),
    /// What went into the turn's context besides the conversation (sent when it starts).
    Refs(Vec<crate::store::Ref>),
    File(Attachment),
    /// Agent-reported context use (ACP `usage_update`): tokens in context, window size, and the
    /// cumulative session cost when the agent knows it.
    Usage { used: u64, size: u64, cost: Option<(f64, String)> },
    /// What a finished turn spent, as the agent reports it (ACP `PromptResponse.usage`).
    Tokens(Tokens),
    /// The turn ended; `Err` carries the reason, rendered (`{e:#}`).
    Done(Result<(), String>),
}

/// Audio attachment as (mime, base64), as recorded (16 kHz mono WAV for voice messages).
pub fn audio_data(f: &Attachment) -> Option<(String, String)> {
    Some((f.mime.clone(), B64.encode(std::fs::read(&f.path).ok()?)))
}

/// Image attachment as (mime, base64) in a form every provider accepts: PNG/JPEG/GIF/WebP as-is
/// unless larger than 2048 px on the long side, anything else (TIFF, BMP, SVG, …) re-encoded as
/// PNG. Oversized images are downscaled (models resample anyway; this keeps requests small).
pub fn image_data(f: &Attachment) -> Option<(String, String)> {
    const MAX: u32 = 2048;
    let bytes = std::fs::read(&f.path).ok()?;
    let native = matches!(f.mime.as_str(), "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp");
    let dims = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok()?.into_dimensions().ok();
    if native && dims.is_some_and(|(w, h)| w.max(h) <= MAX) {
        let mime = if f.mime == "image/jpg" { "image/jpeg".into() } else { f.mime.clone() };
        return Some((mime, B64.encode(&bytes)));
    }
    let img = image::load_from_memory(&bytes).ok()?;
    let img = if img.width().max(img.height()) > MAX { img.thumbnail(MAX, MAX) } else { img };
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(("image/png".into(), B64.encode(out.into_inner())))
}

type Tx = UnboundedSender<Ev>;

pub(crate) fn client(base: &str, key: &str) -> Client<OpenAIConfig> {
    Client::with_config(OpenAIConfig::new().with_api_base(base).with_api_key(key))
}

/// The text the model sees for a message: quoted reply target + inlined text files.
pub fn flat_text(chat: &Chat, m: &Msg) -> String {
    let mut s = String::new();
    if let Some(q) = m.reply_to.and_then(|id| chat.get(id)) {
        q.text.lines().for_each(|l| s += &format!("> {l}\n"));
        s.push('\n');
    }
    s += &m.text;
    // A voice message's words are the message text (its transcript); the audio itself goes only
    // to agents that take audio (`acp`).
    for f in m.files.iter().filter(|f| !f.is_image() && !f.is_audio()) {
        let text = if f.is_pdf() { pdf_extract::extract_text(&f.path).map_err(|e| e.to_string()) } else { std::fs::read_to_string(&f.path).map_err(|e| e.to_string()) };
        match text {
            Ok(t) => s += &format!("\n\n<file name=\"{}\">\n{t}\n</file>", f.name),
            Err(_) => s += &format!("\n\n[binary attachment: {} ({})]", f.name, f.mime),
        }
    }
    s
}

/// Whether a message asks to compact the conversation (`/compact`, optionally with a focus).
pub fn is_compact(text: &str) -> bool {
    let t = text.trim_start();
    t == "/compact" || t.starts_with("/compact ")
}

/// The thread as the model sees it: after the latest compaction (a `/compact` answered by a
/// summary), the summary stands in for everything before it.
pub fn since_compaction(thread: Vec<Msg>) -> Vec<Msg> {
    let cut = thread.windows(2).rposition(|w| w[0].role == Role::User && is_compact(&w[0].text) && w[1].role == Role::Assistant);
    let Some(i) = cut else { return thread };
    let mut rest = thread[i + 1..].to_vec();
    rest[0].role = Role::User;
    rest[0].text = crate::prompts::COMPACTED.replace("{summary}", &rest[0].text);
    rest
}

fn openai_messages(set: &Settings, chat: &Chat, skills: &[crate::skills::Skill]) -> Vec<Value> {
    let prompt = crate::skills::system_prompt(set, skills);
    let sys = (!prompt.trim().is_empty()).then(|| json!({"role": "system", "content": prompt}));
    sys.into_iter()
        .chain(since_compaction(chat.thread()).iter().map(|m| match m.role {
            Role::Assistant => json!({"role": "assistant", "content": m.text}),
            Role::User => {
                let imgs = m.files.iter().filter(|f| f.is_image()).filter_map(image_data).map(|(mime, b64)| {
                    json!({"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{b64}")}})
                });
                let text = crate::skills::expand_slash(&flat_text(chat, m), skills);
                let parts: Vec<Value> = std::iter::once(json!({"type": "text", "text": text})).chain(imgs).collect();
                json!({"role": "user", "content": parts})
            }
        }))
        .collect()
}

/// `effort`: reasoning effort for OpenAI-compatible reasoning models ("low" | "medium" | "high").
pub async fn run(set: Settings, chat: Chat, image: bool, effort: Option<&'static str>, tx: Tx) {
    let r = async {
        let p = set.provider().context("no provider configured")?;
        match &p.backend {
            Backend::Openai { base, key, image_model: Some(im), .. } if image => imagine(base, key, im, &chat, &tx).await,
            Backend::Openai { base, key, model, temperature, max_tokens, extra, .. } => {
                let mut tune = serde_json::Map::new();
                if let Some(t) = temperature {
                    tune.insert("temperature".into(), json!(t));
                }
                if let Some(m) = max_tokens {
                    tune.insert("max_tokens".into(), json!(m));
                }
                if let Some(e) = effort {
                    tune.insert("reasoning_effort".into(), json!(e));
                }
                if let Some(Value::Object(o)) = extra.as_deref().filter(|e| !e.trim().is_empty()).map(serde_json::from_str::<Value>).transpose()? {
                    tune.extend(o);
                }
                openai(&set, base, key, model, tune, &chat, &tx).await
            }
            Backend::Acp { .. } | Backend::AcpWs { .. } => Err(anyhow::anyhow!("ACP providers run through the persistent client")),
        }
    };
    let r = r.await;
    tx.send(Ev::Done(r.map_err(|e| format!("{e:#}")))).ok();
}

async fn openai(set: &Settings, base: &str, key: &str, model: &str, tune: serde_json::Map<String, Value>, chat: &Chat, tx: &Tx) -> Result<()> {
    let c = client(base, key);
    let hub = Hub::connect(set).await;
    let skills = crate::skills::skills(set.skills_dir.as_deref());
    let mut tools = hub.openai_tools();
    if !skills.is_empty() {
        tools.push(crate::skills::tool());
    }
    let mut msgs = openai_messages(set, chat, &skills);
    loop {
        let mut req = json!({"model": model, "messages": msgs, "stream": true});
        req.as_object_mut().expect("object").extend(tune.clone());
        if !tools.is_empty() {
            req["tools"] = json!(tools);
        }
        let mut stream = c.chat().create_stream_byot::<Value, Value>(req).await?;
        // index -> (id, name, args)
        let mut calls: BTreeMap<u64, (String, String, String)> = BTreeMap::new();
        while let Some(chunk) = stream.next().await {
            let d = &chunk?["choices"][0]["delta"];
            if let Some(t) = d["content"].as_str() {
                tx.send(Ev::Delta(t.into())).ok();
            }
            // DeepSeek/vLLM use `reasoning_content`, OpenRouter/others `reasoning`.
            if let Some(t) = d["reasoning_content"].as_str().or(d["reasoning"].as_str()) {
                tx.send(Ev::Thought(t.into())).ok();
            }
            for tc in d["tool_calls"].as_array().into_iter().flatten() {
                let e = calls.entry(tc["index"].as_u64().unwrap_or(0)).or_default();
                e.0 += tc["id"].as_str().unwrap_or("");
                e.1 += tc["function"]["name"].as_str().unwrap_or("");
                e.2 += tc["function"]["arguments"].as_str().unwrap_or("");
            }
        }
        if calls.is_empty() {
            return Ok(());
        }
        msgs.push(json!({"role": "assistant", "tool_calls": calls.values().map(|(id, n, a)|
            json!({"id": id, "type": "function", "function": {"name": n, "arguments": a}})).collect::<Vec<_>>()}));
        for (id, name, args) in calls.into_values() {
            let mut step = crate::store::Step { id: id.clone(), kind: "other".into(), title: name.replace("__", " · "), status: "in_progress".into(), input: crate::store::Step::cut(&args, crate::store::Step::INPUT), ..Default::default() };
            tx.send(Ev::Step(step.clone())).ok();
            let out = if name == "load_skill" { crate::skills::call(&skills, &args) } else { hub.call(&name, &args).await };
            step.status = if out.starts_with("error:") { "failed" } else { "completed" }.into();
            step.output = crate::store::Step::cut(&out, crate::store::Step::OUTPUT);
            tx.send(Ev::Step(step)).ok();
            msgs.push(json!({"role": "tool", "tool_call_id": id, "content": out}));
        }
    }
}

async fn imagine(base: &str, key: &str, model: &str, chat: &Chat, tx: &Tx) -> Result<()> {
    let prompt = chat.thread().last().map(|m| flat_text(chat, m)).unwrap_or_default();
    let res: Value = client(base, key)
        .images()
        .generate_byot(json!({"model": model, "prompt": prompt, "response_format": "b64_json"}))
        .await?;
    for img in res["data"].as_array().into_iter().flatten() {
        let bytes = match img["b64_json"].as_str() {
            Some(b) => B64.decode(b)?,
            None => reqwest_get(img["url"].as_str().context("image without data")?).await?,
        };
        let path: PathBuf = dir().join("files").join(format!("{}.png", uuid::Uuid::new_v4()));
        std::fs::write(&path, bytes)?;
        tx.send(Ev::File(Attachment { name: "generated.png".into(), mime: "image/png".into(), path })).ok();
    }
    if let Some(t) = res["data"][0]["revised_prompt"].as_str() {
        tx.send(Ev::Delta(t.into())).ok();
    }
    Ok(())
}

async fn reqwest_get(url: &str) -> Result<Vec<u8>> {
    Ok(reqwest::get(url).await?.bytes().await?.to_vec())
}

/// Whole thread as plain text, used to prime a fresh ACP session.
pub fn transcript(chat: &Chat) -> String {
    since_compaction(chat.thread())
        .iter()
        .map(|m| format!("{}: {}", if m.role == Role::User { "User" } else { "Assistant" }, flat_text(chat, m)))
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
#[test]
fn compaction_replaces_the_history() {
    let mut c = Chat::new();
    let mut at = None;
    for (role, text) in [(Role::User, "a"), (Role::Assistant, "b"), (Role::User, "/compact"), (Role::Assistant, "SUMMARY"), (Role::User, "next")] {
        at = Some(c.push(at, role, text.into(), vec![], None));
    }
    let seen: Vec<String> = since_compaction(c.thread()).into_iter().map(|m| m.text).collect();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].contains("SUMMARY") && seen[1] == "next");
    c.msgs.truncate(3); // the compaction turn itself: everything goes to the model
    c.head = Some(c.msgs[2].id);
    assert_eq!(since_compaction(c.thread()).len(), 3);
}

/// Title + folder for a fresh chat, chosen by the model from the user's existing folders.
pub async fn classify(set: &Settings, chat: &Chat) -> Option<(String, Option<String>)> {
    let Backend::Openai { base, key, model, .. } = &set.provider()?.backend else { return None };
    let first = chat.thread().first().map(|m| m.text.clone())?;
    let prompt = crate::prompts::CLASSIFY.replace("{folders}", &format!("{:?}", set.folders)).replace("{message}", &first);
    let res: Value = client(base, key)
        .chat()
        .create_byot(json!({"model": model, "messages": [{"role": "user", "content": prompt}], "response_format": {"type": "json_object"}}))
        .await
        .ok()?;
    let v: Value = serde_json::from_str(res["choices"][0]["message"]["content"].as_str()?).ok()?;
    let folder = v["folder"].as_str().filter(|f| set.folders.iter().any(|x| x == f)).map(Into::into);
    Some((v["title"].as_str()?.into(), folder))
}
