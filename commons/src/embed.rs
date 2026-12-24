//! Embeddings for semantic search: chunk a message, embed the chunks through an OpenAI-compatible
//! `/v1/embeddings` endpoint ([`crate::store::Embed`]), store them as `vector8` in Turso.

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::store::Embed;

/// Longest chunk, in characters. Long messages are split so a match points at its passage.
pub const CHUNK: usize = 1500;
/// Chunks kept per message: the rest of a huge paste adds cost, not findability.
pub const MAX_CHUNKS: usize = 8;

/// `text` as (character offset, chunk), split at paragraph, then line, then sentence breaks.
pub fn chunks(text: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut start = 0;
    while start < chars.len() && out.len() < MAX_CHUNKS {
        let end = (start + CHUNK).min(chars.len());
        let cut = if end == chars.len() {
            end
        } else {
            let window: String = chars[start..end].iter().collect();
            ["\n\n", "\n", ". "]
                .iter()
                .find_map(|sep| window.rfind(sep).filter(|&i| i > CHUNK / 3).map(|i| start + window[..i].chars().count() + sep.chars().count()))
                .unwrap_or(end)
        };
        let piece: String = chars[start..cut].iter().collect();
        match out.last_mut() {
            // A short tail joins the chunk before it: alone it is close to every short query.
            Some((_, last)) if cut == chars.len() && piece.trim().chars().count() < CHUNK / 10 => last.push_str(&piece),
            _ if !piece.trim().is_empty() => out.push((start, piece)),
            _ => {}
        }
        start = cut;
    }
    out
}

/// A vector as the JSON array `vector8(?)` takes.
pub fn sql(v: &[f32]) -> String {
    serde_json::to_string(v).expect("floats serialize")
}

pub struct Embedder {
    http: reqwest::Client,
    url: String,
    model: String,
}

impl Embedder {
    pub fn new(cfg: &Embed) -> Self {
        let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(120)).build().expect("http client");
        Self { http, url: format!("{}/embeddings", cfg.base.trim_end_matches('/')), model: cfg.model.clone() }
    }

    /// One vector per text, in order.
    pub async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let res: Value = self.http.post(&self.url).json(&json!({ "model": self.model, "input": texts })).send().await?.error_for_status()?.json().await?;
        let mut data: Vec<(usize, Vec<f32>)> = res["data"]
            .as_array()
            .context("embeddings: no data")?
            .iter()
            .map(|d| Ok((d["index"].as_u64().unwrap_or(0) as usize, serde_json::from_value(d["embedding"].clone())?)))
            .collect::<Result<_>>()?;
        data.sort_by_key(|(i, _)| *i);
        anyhow::ensure!(data.len() == texts.len(), "embeddings: {} vectors for {} texts", data.len(), texts.len());
        Ok(data.into_iter().map(|(_, v)| v).collect())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn chunks_split_at_breaks() {
        assert_eq!(super::chunks("short"), vec![(0, "short".to_string())]);
        let para = "word ".repeat(200); // 1000 chars
        let text = format!("{para}\n\n{para}\n\n{para}");
        let c = super::chunks(&text);
        assert!(c.len() >= 2 && c.iter().all(|(_, s)| s.chars().count() <= super::CHUNK + super::CHUNK / 10));
        assert!(c[0].1.ends_with("\n\n"), "split at the paragraph break");
        assert_eq!(c[1].0, c[0].1.chars().count(), "offsets are character positions");
        assert!(super::chunks(&"x".repeat(100_000)).len() == super::MAX_CHUNKS);
    }

    #[test]
    fn short_tails_join_the_chunk_before() {
        let text = format!("{}\n\nque satisface", "word ".repeat(250));
        let c = super::chunks(&text);
        assert_eq!(c.len(), 1);
        assert!(c[0].1.ends_with("que satisface"));
    }
}
