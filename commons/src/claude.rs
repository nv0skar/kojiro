//! Claude Code integration: kojiro as Claude Code's memory (an MCP server and two hooks, installed
//! once), and conversations that continue in Claude Code, in any folder.
//!
//! - `SessionStart` prints what kojiro remembers about the session's folder (Claude Code adds a
//!   hook's plain stdout to the conversation's context).
//! - `SessionEnd` asks the kernel to rescan, so the session is in kojiro straight away.
//! - A kojiro chat becomes a Claude Code transcript (`~/.claude/projects/<folder>/<chat>.jsonl`)
//!   that `claude --resume <file>` continues. Its records carry `kojiroChat`, so the importer
//!   files Claude Code's new turns under the same chat.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::store::{Chat, Role};

/// Claude Code's folder for a working directory's sessions: the path with every
/// non-alphanumeric character as `-`.
pub fn project_dir(cwd: &Path) -> PathBuf {
    project_dir_in(&dirs::home_dir().unwrap_or_default().join(".claude/projects"), cwd)
}

fn project_dir_in(projects: &Path, cwd: &Path) -> PathBuf {
    let name: String = cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    projects.join(name)
}

fn iso(secs: u64) -> String {
    jiff::Timestamp::from_second(secs as i64).map_or_else(|_| "1970-01-01T00:00:00Z".into(), |t| t.to_string())
}

/// Writes the chat's current branch as a Claude Code transcript for `cwd` and returns its path.
/// One already written (and maybe continued in Claude Code since) is kept as it is.
pub fn materialize(chat: &Chat, cwd: &Path) -> Result<PathBuf> {
    materialize_in(&dirs::home_dir().unwrap_or_default().join(".claude/projects"), chat, cwd)
}

fn materialize_in(projects: &Path, chat: &Chat, cwd: &Path) -> Result<PathBuf> {
    let dir = project_dir_in(projects, cwd);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.jsonl", chat.id));
    if path.exists() {
        return Ok(path);
    }
    let thread = chat.thread();
    if thread.is_empty() {
        bail!("the chat is empty");
    }
    let mut out = String::new();
    let mut parent: Option<String> = None;
    for m in &thread {
        let uuid = m.id.to_string();
        let message = match m.role {
            Role::User => json!({"role": "user", "content": m.text}),
            Role::Assistant => json!({
                "id": format!("msg_kojiro_{}", m.id.simple()),
                "type": "message",
                "role": "assistant",
                "model": "kojiro",
                "content": [{"type": "text", "text": m.text}],
                "stop_reason": "end_turn",
                "stop_sequence": null,
                "usage": {"input_tokens": 0, "output_tokens": 0},
            }),
        };
        let rec = json!({
            "parentUuid": parent,
            "isSidechain": false,
            "userType": "external",
            "cwd": cwd,
            "sessionId": chat.id,
            "type": if m.role == Role::User { "user" } else { "assistant" },
            "message": message,
            "uuid": uuid,
            "timestamp": iso(m.created),
            "kojiroChat": chat.id,
        });
        out += &rec.to_string();
        out.push('\n');
        parent = Some(uuid);
    }
    std::fs::write(&path, out)?;
    Ok(path)
}

/// Where and what `claude --resume` continues: (folder, transcript). A Claude Code session in
/// its own folder resumes its file; anything else (a kojiro chat, or a session moved to another
/// folder) is written as a transcript there. The chat's folder becomes that folder (save it).
pub fn resume_target(c: &mut Chat, folder: Option<PathBuf>) -> Result<(PathBuf, PathBuf)> {
    let folder = match folder.or_else(|| c.cwd.clone().map(PathBuf::from)) {
        Some(f) => std::fs::canonicalize(&f).with_context(|| format!("no folder {}", f.display()))?,
        None => std::env::current_dir()?,
    };
    let same = c.cwd.as_deref().map(Path::new) == Some(folder.as_path());
    let path = match c.source.as_ref().map(PathBuf::from).filter(|p| p.extension().is_some_and(|e| e == "jsonl") && p.exists()) {
        Some(p) if same => p,
        _ => materialize(c, &folder)?,
    };
    c.cwd = Some(folder.to_string_lossy().into_owned());
    Ok((folder, path))
}

/// Opens `claude --resume <transcript>` in a terminal window at `folder`: WezTerm when it's
/// installed, else Terminal.app (a `.command` script), else the system's terminal on Linux.
pub fn open_in_terminal(folder: &Path, transcript: &Path) -> Result<()> {
    let wezterm = ["/Applications/WezTerm.app/Contents/MacOS/wezterm", "/opt/homebrew/bin/wezterm", "/usr/bin/wezterm"].into_iter().find(|p| Path::new(p).exists());
    if let Some(w) = wezterm {
        std::process::Command::new(w).args(["start", "--cwd"]).arg(folder).args(["--", "claude", "--resume"]).arg(transcript).spawn()?;
        return Ok(());
    }
    let q = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"));
    if cfg!(target_os = "macos") {
        let script = std::env::temp_dir().join(format!("kojiro-claude-{}.command", uuid::Uuid::new_v4().simple()));
        std::fs::write(&script, format!("#!/bin/sh\ncd {} && exec claude --resume {}\n", q(folder), q(transcript)))?;
        let mut perm = std::fs::metadata(&script)?.permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
        std::fs::set_permissions(&script, perm)?;
        std::process::Command::new("open").arg(&script).spawn()?;
    } else {
        std::process::Command::new("x-terminal-emulator").args(["-e", "sh", "-c"]).arg(format!("cd {} && exec claude --resume {}", q(folder), q(transcript))).spawn()?;
    }
    Ok(())
}

/// The commands kojiro adds to Claude Code's settings, by hook event.
fn hooks(bin: &str) -> [(&'static str, String); 2] {
    [("SessionStart", format!("{bin} hook session-start")), ("SessionEnd", format!("{bin} hook session-end"))]
}

fn is_ours(group: &Value) -> bool {
    group["hooks"].as_array().is_some_and(|h| h.iter().any(|h| h["command"].as_str().is_some_and(|c| c.contains(" hook session-start") || c.contains(" hook session-end"))))
}

/// `settings` with kojiro's hooks added (any earlier kojiro hooks replaced); the rest untouched.
pub fn with_hooks(mut settings: Value, bin: &str) -> Value {
    if !settings.is_object() {
        settings = json!({});
    }
    let hooks_obj = settings.as_object_mut().expect("object").entry("hooks").or_insert_with(|| json!({}));
    if !hooks_obj.is_object() {
        *hooks_obj = json!({});
    }
    for (event, command) in hooks(bin) {
        let list = hooks_obj.as_object_mut().expect("object").entry(event).or_insert_with(|| json!([]));
        if let Some(a) = list.as_array_mut() {
            a.retain(|g| !is_ours(g));
            a.push(json!({"matcher": "", "hooks": [{"type": "command", "command": command}]}));
        }
    }
    settings
}

/// `settings` without kojiro's hooks; events and the `hooks` object left empty are removed.
pub fn without_hooks(mut settings: Value) -> Value {
    let Some(h) = settings.get_mut("hooks").and_then(Value::as_object_mut) else { return settings };
    for (_, list) in h.iter_mut() {
        if let Some(a) = list.as_array_mut() {
            a.retain(|g| !is_ours(g));
        }
    }
    h.retain(|_, list| list.as_array().is_none_or(|a| !a.is_empty()));
    if h.is_empty() {
        settings.as_object_mut().expect("object").remove("hooks");
    }
    settings
}

pub fn settings_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".claude/settings.json")
}

/// Adds (`on`) or removes kojiro's hooks in `~/.claude/settings.json`; returns (before, after).
/// The file is only written when it changes, after a copy to `settings.json.kojiro-backup`.
pub fn set_hooks(on: bool, bin: &str) -> Result<(String, String)> {
    let path = settings_path();
    let before = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
    let v: Value = serde_json::from_str(&before).with_context(|| format!("{} isn't JSON", path.display()))?;
    let after_v = if on { with_hooks(v, bin) } else { without_hooks(v) };
    let after = serde_json::to_string_pretty(&after_v)? + "\n";
    if serde_json::from_str::<Value>(&after)? != serde_json::from_str::<Value>(&before)? {
        if path.exists() {
            std::fs::copy(&path, path.with_extension("json.kojiro-backup"))?;
        }
        std::fs::create_dir_all(path.parent().context("no parent")?)?;
        std::fs::write(&path, &after)?;
    }
    Ok((before, after))
}

/// What `SessionStart` adds to a session: the kojiro chats about its folder, newest first.
pub fn context(chats: &[(Chat, bool)], cwd: &Path) -> String {
    if chats.is_empty() {
        return format!("kojiro (the user's chat history) has no earlier conversations about {}. Its MCP tools (kojiro: search, read_chat) search everything the user has discussed.", cwd.display());
    }
    let n = chats.len().min(8);
    let mut out = format!("kojiro (the user's chat history) remembers {n} earlier conversation{} about {}:\n", if n == 1 { "" } else { "s" }, cwd.display());
    for (c, harness) in chats.iter().take(8) {
        let last = c.thread().last().map(|m| m.text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().chars().take(100).collect::<String>()).unwrap_or_default();
        out += &format!("- {} ({}{}, {}): {last}\n", c.title, &c.id.to_string()[..8], if *harness { ", a Claude Code session" } else { "" }, ago(c.updated));
    }
    out += "Read one with the kojiro MCP tool read_chat (by id), or search them all with search, when the task builds on earlier work.";
    out
}

fn ago(t: u64) -> String {
    let s = crate::store::now().saturating_sub(t);
    match s {
        0..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installing and uninstalling the hooks gives back the settings as they were.
    #[test]
    fn hooks_round_trip() {
        let original = json!({"model": "opus", "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "guard"}]}]}});
        let on = with_hooks(original.clone(), "/usr/local/bin/kojiro");
        assert_eq!(on["hooks"]["SessionStart"][0]["hooks"][0]["command"], "/usr/local/bin/kojiro hook session-start");
        assert_eq!(on["hooks"]["PreToolUse"], original["hooks"]["PreToolUse"]);
        // Installing twice doesn't duplicate.
        let twice = with_hooks(on.clone(), "/usr/local/bin/kojiro");
        assert_eq!(twice["hooks"]["SessionEnd"].as_array().unwrap().len(), 1);
        assert_eq!(without_hooks(twice), original);
        assert_eq!(without_hooks(with_hooks(json!({}), "k")), json!({}));
    }

    #[test]
    fn transcripts_carry_the_chat() {
        let home = std::env::temp_dir().join(format!("kj-claude-{}", std::process::id()));
        let mut c = Chat::new();
        let u = c.push(None, Role::User, "hi".into(), vec![], None);
        c.push(Some(u), Role::Assistant, "hello".into(), vec![], None);
        let p = materialize_in(&home, &c, Path::new("/tmp/some project")).unwrap();
        assert!(p.starts_with(home.join("-tmp-some-project")));
        let lines: Vec<Value> = std::fs::read_to_string(&p).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["parentUuid"], lines[0]["uuid"]);
        assert_eq!(lines[0]["kojiroChat"], c.id.to_string());
        assert_eq!(lines[1]["message"]["content"][0]["text"], "hello");
        std::fs::remove_dir_all(home).ok();
    }
}
