//! Where distilled memories go. kojiro keeps every memory itself (the `knowledge` table, with
//! vectors: that is what finds the related ones an update or a forget is decided against), so a
//! store only has to take three writes: add, update, forget. Plugging another memory system in is
//! one more [`Store`] variant, or no code at all with [`Store::Command`].
//!
//! - [`Store::Octobrain`]: the `octobrain` CLI (`memory memorize|update|forget`).
//! - [`Store::Folder`]: one Markdown file per memory, with front matter (Obsidian, SiYuan, git…).
//! - [`Store::Command`]: any program speaking JSON: one request on stdin, one reply on stdout.
//!   `{"op":"add","title":…,"content":…,"kind":…,"importance":…,"tags":[…]}` → `{"id":"…"}`,
//!   `{"op":"update","id":…,"title":…,"content":…}` and `{"op":"forget","id":…}` → `{}`.
//!   A failure is a non-zero exit, with the reason on stderr.
//! - [`Store::None`]: kojiro only.

use std::{path::PathBuf, process::Stdio};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;

/// A memory as a store receives it. `content` already ends with where it came from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub title: String,
    pub content: String,
    /// `decision`, `preference`, `fact`, `insight`, … (the extraction prompt's types).
    pub kind: String,
    /// 0 to 1.
    pub importance: f64,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Store {
    Octobrain { bin: String },
    Folder { path: PathBuf },
    Command { command: String },
    None,
}

impl Default for Store {
    fn default() -> Self {
        Self::Octobrain { bin: "octobrain".into() }
    }
}

impl Store {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Octobrain { .. } => "Octobrain",
            Self::Folder { .. } => "Markdown folder",
            Self::Command { .. } => "Command",
            Self::None => "kojiro only",
        }
    }

    /// Stores `m`; the store's id for it, when it has one.
    pub async fn add(&self, m: &Memory) -> Result<Option<String>> {
        match self {
            Self::Octobrain { bin } => {
                let importance = m.importance.clamp(0., 1.).to_string();
                let tags = m.tags.join(",");
                let out = run(bin, &["memory", "memorize", "--title", &m.title, "--memory-type", &m.kind, "--importance", &importance, "--tags", &tags, "--content", &m.content]).await?;
                Ok(out.split(|c: char| !(c.is_ascii_hexdigit() || c == '-')).find(|w| uuid::Uuid::parse_str(w).is_ok()).map(String::from))
            }
            Self::Folder { path } => {
                let id = uuid::Uuid::new_v4().to_string();
                write_note(path, &id, m)?;
                Ok(Some(id))
            }
            Self::Command { command } => {
                let mut req = serde_json::to_value(m)?;
                req["op"] = "add".into();
                let reply = json_call(command, &req).await?;
                Ok(reply["id"].as_str().map(String::from))
            }
            Self::None => Ok(None),
        }
    }

    pub async fn update(&self, id: &str, title: &str, content: &str) -> Result<()> {
        match self {
            Self::Octobrain { bin } => run(bin, &["memory", "update", id, "--title", title, "--content", content]).await.map(drop),
            Self::Folder { path } => {
                let file = path.join(format!("{id}.md"));
                let old = std::fs::read_to_string(&file).unwrap_or_default();
                let meta = front_matter(&old);
                let m = Memory { title: title.into(), content: content.into(), kind: meta.0, importance: meta.1, tags: meta.2 };
                write_note(path, id, &m)
            }
            Self::Command { command } => json_call(command, &serde_json::json!({"op": "update", "id": id, "title": title, "content": content})).await.map(drop),
            Self::None => Ok(()),
        }
    }

    pub async fn forget(&self, id: &str) -> Result<()> {
        match self {
            Self::Octobrain { bin } => run(bin, &["memory", "forget", "--memory-id", id, "--yes"]).await.map(drop),
            Self::Folder { path } => match std::fs::remove_file(path.join(format!("{id}.md"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            },
            Self::Command { command } => json_call(command, &serde_json::json!({"op": "forget", "id": id})).await.map(drop),
            Self::None => Ok(()),
        }
    }
}

/// Runs `bin args` from the home folder (Octobrain's global scope); its stdout.
async fn run(bin: &str, args: &[&str]) -> Result<String> {
    let out = tokio::process::Command::new(bin)
        .args(args)
        .current_dir(dirs::home_dir().unwrap_or_default())
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("running {bin}"))?;
    if !out.status.success() {
        bail!("{bin} {}: {}", args.iter().take(2).copied().collect::<Vec<_>>().join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// One JSON request to `command` (a shell line) on stdin; its JSON reply (`{}` when it prints none).
async fn json_call(command: &str, req: &serde_json::Value) -> Result<serde_json::Value> {
    let mut child = tokio::process::Command::new("/bin/sh")
        .args(["-c", command])
        .current_dir(dirs::home_dir().unwrap_or_default())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {command}"))?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    stdin.write_all(serde_json::to_string(req)?.as_bytes()).await?;
    drop(stdin);
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        bail!("{command}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(if text.trim().is_empty() { serde_json::json!({}) } else { serde_json::from_str(text.trim()).with_context(|| format!("{command} answered {text:?}"))? })
}

fn write_note(dir: &std::path::Path, id: &str, m: &Memory) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let tags: Vec<String> = m.tags.iter().map(|t| q(t)).collect();
    let text = format!("---\nid: {id}\ntitle: {}\ntype: {}\nimportance: {}\ntags: [{}]\n---\n\n# {}\n\n{}\n", q(&m.title), q(&m.kind), m.importance, tags.join(", "), m.title, m.content.trim());
    std::fs::write(dir.join(format!("{id}.md")), text)?;
    Ok(())
}

/// (type, importance, tags) from a note's front matter.
fn front_matter(text: &str) -> (String, f64, Vec<String>) {
    let field = |k: &str| text.lines().take_while(|l| *l != "---" || text.starts_with(l)).find_map(|l| l.strip_prefix(&format!("{k}: ")).map(str::trim).map(String::from));
    let kind = field("type").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| "insight".into());
    let importance = field("importance").and_then(|s| s.parse().ok()).unwrap_or(0.5);
    let tags = field("tags").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    (kind, importance, tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Memory {
        Memory { title: "Oscar pins iceoryx2".into(), content: "Pinned to 0.10.0.".into(), kind: "decision".into(), importance: 0.7, tags: vec!["kojiro".into(), "ipc".into()] }
    }

    #[tokio::test]
    async fn folder_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("kojiro-mem-{}", std::process::id()));
        let s = Store::Folder { path: dir.clone() };
        let id = s.add(&memory()).await.unwrap().unwrap();
        s.update(&id, "Pinned iceoryx2", "Now 0.11.").await.unwrap();
        let text = std::fs::read_to_string(dir.join(format!("{id}.md"))).unwrap();
        assert!(text.contains("title: \"Pinned iceoryx2\"") && text.contains("type: \"decision\"") && text.contains("tags: [\"kojiro\", \"ipc\"]") && text.contains("Now 0.11."));
        s.forget(&id).await.unwrap();
        assert!(!dir.join(format!("{id}.md")).exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn command_store_speaks_json() {
        let dir = std::env::temp_dir().join(format!("kojiro-memcmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("log");
        // Logs each request and answers adds with an id.
        let s = Store::Command { command: format!("tee -a {} | grep -q '\"op\":\"add\"' && echo '{{\"id\":\"m1\"}}' || true", log.display()) };
        assert_eq!(s.add(&memory()).await.unwrap().as_deref(), Some("m1"));
        s.forget("m1").await.unwrap();
        let sent = std::fs::read_to_string(&log).unwrap();
        assert!(sent.contains("\"op\":\"add\"") && sent.contains("\"importance\":0.7") && sent.contains("{\"op\":\"forget\",\"id\":\"m1\"}"));
        std::fs::remove_dir_all(dir).ok();
    }
}
