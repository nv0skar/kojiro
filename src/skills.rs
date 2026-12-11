//! File-backed prompts and skills for OpenAI-compatible providers.
//!
//! - Prompt presets: every `*.md` in `prompts_dir` is a system prompt, named by its file stem.
//! - Skills: `skills_dir/<skill>/SKILL.md` with optional `name:` / `description:` front matter
//!   (the Anthropic skill layout). The model sees an index and loads a skill on demand via the
//!   `load_skill` tool; `/skill-name` in the prompt inlines it directly.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::store::Settings;

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

impl Skill {
    pub fn body(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap_or_default()
    }
}

fn front(src: &str, key: &str) -> Option<String> {
    let fm = src.strip_prefix("---\n")?.split_once("\n---")?.0;
    fm.lines().find_map(|l| l.strip_prefix(&format!("{key}:")).map(|v| v.trim().trim_matches('"').to_string()))
}

pub fn skills(dir: Option<&Path>) -> Vec<Skill> {
    let Some(dir) = dir else { return vec![] };
    let mut out: Vec<Skill> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path().join("SKILL.md");
            let src = std::fs::read_to_string(&path).ok()?;
            let stem = e.file_name().to_string_lossy().into_owned();
            Some(Skill {
                name: front(&src, "name").unwrap_or(stem),
                description: front(&src, "description").unwrap_or_default(),
                path,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Prompt presets: (name, path) for each `*.md` in the folder.
pub fn presets(dir: Option<&Path>) -> Vec<(String, PathBuf)> {
    let Some(dir) = dir else { return vec![] };
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .map(|p| (p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), p))
        .collect();
    v.sort();
    v
}

/// Effective system prompt: selected preset, else the prompt file, else the inline text;
/// followed by the skill index when skills are available.
pub fn system_prompt(set: &Settings, skills: &[Skill]) -> String {
    let base = set
        .prompt_preset
        .as_ref()
        .and_then(|n| presets(set.prompts_dir.as_deref()).into_iter().find(|(name, _)| name == n))
        .and_then(|(_, p)| std::fs::read_to_string(p).ok())
        .or_else(|| set.system_prompt_file.as_ref().and_then(|p| std::fs::read_to_string(p).ok()))
        .unwrap_or_else(|| set.system_prompt.clone());
    if skills.is_empty() {
        return base;
    }
    let index: String = skills.iter().map(|s| format!("- {}: {}\n", s.name, s.description)).collect();
    format!("{base}\n\n# Skills\nCall `load_skill` with a skill name to read its full instructions before using it.\n{index}")
}

pub fn tool() -> Value {
    json!({"type": "function", "function": {
        "name": "load_skill",
        "description": "Load the full instructions of a skill by name.",
        "parameters": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]},
    }})
}

pub fn call(skills: &[Skill], args: &str) -> String {
    let name = serde_json::from_str::<Value>(args).ok().and_then(|v| v["name"].as_str().map(String::from)).unwrap_or_default();
    skills.iter().find(|s| s.name == name).map_or_else(|| format!("No skill named {name:?}."), Skill::body)
}

/// `/skill-name rest` → skill body inlined ahead of the message (OpenAI mode).
pub fn expand_slash(text: &str, skills: &[Skill]) -> String {
    let Some(rest) = text.strip_prefix('/') else { return text.to_string() };
    let (name, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    match skills.iter().find(|s| s.name == name) {
        Some(s) => format!("<skill name=\"{}\">\n{}\n</skill>\n\n{}", s.name, s.body(), tail.trim()),
        None => text.to_string(),
    }
}
