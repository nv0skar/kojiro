//! Background requests to a model ([`Engine`]): one question with optional images, one answer.
//! The OpenAI-compatible kind is here; the ACP kind needs the kernel's agent connections
//! ([`crate::kernel::Kernel::ask`]).

use anyhow::{Context, Result};
use serde_json::{Value, json};

/// A question for an engine. `json`: ask for a JSON object back (OpenAI JSON mode; agents are
/// told in the prompt).
pub struct Ask<'a> {
    pub system: &'a str,
    pub text: String,
    /// (mime, base64)
    pub images: Vec<(String, String)>,
    pub json: bool,
}

pub async fn openai(base: &str, key: &str, model: &str, q: &Ask<'_>) -> Result<String> {
    let mut content = vec![json!({ "type": "text", "text": q.text })];
    content.extend(q.images.iter().map(|(mime, b64)| json!({ "type": "image_url", "image_url": { "url": format!("data:{mime};base64,{b64}") } })));
    let mut body = json!({
        "model": model,
        "temperature": 0.1,
        "messages": [{ "role": "system", "content": q.system }, { "role": "user", "content": content }],
    });
    if q.json {
        body["response_format"] = json!({ "type": "json_object" });
    }
    let key = if key.is_empty() { "unused" } else { key };
    let res: Value = crate::llm::client(base, key).chat().create_byot(body).await?;
    Ok(res["choices"][0]["message"]["content"].as_str().context("empty answer")?.to_string())
}

/// One prompt for an agent: system text first (agents have their own system prompt).
pub fn for_agent(q: &Ask<'_>) -> String {
    let json = if q.json { format!("\n\n{}", crate::prompts::AGENT_JSON) } else { String::new() };
    format!("{}{json}\n\n{}", q.system, q.text)
}
