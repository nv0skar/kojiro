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

pub enum Ev {
    Delta(String),
    /// Reasoning / thought stream (shown live, collapsible).
    Thought(String),
    /// A tool call started (ACP tool call, MCP call from an OpenAI model).
    Tool(String),
    File(Attachment),
    Done(Result<()>),
}

type Tx = UnboundedSender<Ev>;

fn client(base: &str, key: &str) -> Client<OpenAIConfig> {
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
    for f in m.files.iter().filter(|f| !f.is_image()) {
        let text = if f.is_pdf() { pdf_extract::extract_text(&f.path).map_err(|e| e.to_string()) } else { std::fs::read_to_string(&f.path).map_err(|e| e.to_string()) };
        match text {
            Ok(t) => s += &format!("\n\n<file name=\"{}\">\n{t}\n</file>", f.name),
            Err(_) => s += &format!("\n\n[binary attachment: {} ({})]", f.name, f.mime),
        }
    }
    s
}

fn openai_messages(set: &Settings, chat: &Chat, skills: &[crate::skills::Skill]) -> Vec<Value> {
    let prompt = crate::skills::system_prompt(set, skills);
    let sys = (!prompt.trim().is_empty()).then(|| json!({"role": "system", "content": prompt}));
    sys.into_iter()
        .chain(chat.thread().iter().map(|m| match m.role {
            Role::Assistant => json!({"role": "assistant", "content": m.text}),
            Role::User => {
                let imgs = m.files.iter().filter(|f| f.is_image()).filter_map(|f| {
                    let b = std::fs::read(&f.path).ok()?;
                    Some(json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", f.mime, B64.encode(b))}}))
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
    tx.send(Ev::Done(r)).ok();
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
            tx.send(Ev::Tool(name.replace("__", " · "))).ok();
            let out = if name == "load_skill" { crate::skills::call(&skills, &args) } else { hub.call(&name, &args).await };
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
    chat.thread()
        .iter()
        .map(|m| format!("{}: {}", if m.role == Role::User { "User" } else { "Assistant" }, flat_text(chat, m)))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Title + folder for a fresh chat, chosen by the model from the user's existing folders.
pub async fn classify(set: &Settings, chat: &Chat) -> Option<(String, Option<String>)> {
    let Backend::Openai { base, key, model, .. } = &set.provider()?.backend else { return None };
    let first = chat.thread().first().map(|m| m.text.clone())?;
    let prompt = format!(
        "Folders: {:?}\nMessage: {first}\n\nReply with JSON {{\"title\": <≤6 words>, \"folder\": <one of the folders or null>}}.",
        set.folders
    );
    let res: Value = client(base, key)
        .chat()
        .create_byot(json!({"model": model, "messages": [{"role": "user", "content": prompt}], "response_format": {"type": "json_object"}}))
        .await
        .ok()?;
    let v: Value = serde_json::from_str(res["choices"][0]["message"]["content"].as_str()?).ok()?;
    let folder = v["folder"].as_str().filter(|f| set.folders.iter().any(|x| x == f)).map(Into::into);
    Some((v["title"].as_str()?.into(), folder))
}
