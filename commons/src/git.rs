//! `/diff`: what changed in a chat's working folder, as Markdown the apps highlight. The agent's
//! edits land there, so this is the review of a session's work.

use std::path::Path;

use anyhow::{Result, bail};

/// The longest diff shown (a huge one would only freeze the view).
const MAX: usize = 200_000;

/// The repository `dir` is in (its top folder), if any: where a chat started there works.
pub fn root(dir: &Path) -> Option<std::path::PathBuf> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["rev-parse", "--show-toplevel"]).output().ok()?;
    out.status.success().then(|| std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

/// `git diff HEAD` (staged and unstaged) of `dir`'s repository, plus untracked files by name, as
/// Markdown: a per-file summary, then the diff fenced as `diff`.
pub fn diff(dir: &Path) -> Result<String> {
    let git = |args: &[&str]| -> Result<String> {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output()?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let root = git(&["rev-parse", "--show-toplevel"]).map_err(|_| anyhow::anyhow!("{} isn't in a git repository", dir.display()))?;
    // A repository without commits yet: against the empty tree.
    let base = if git(&["rev-parse", "--verify", "-q", "HEAD"]).is_ok() { "HEAD" } else { "4b825dc642cb6eb9a060e54bf8d69288fbee4904" };
    let stat = git(&["diff", base, "--stat", "--stat-width=100"])?;
    let patch = git(&["diff", base, "--no-color", "--no-ext-diff"])?;
    let untracked = git(&["ls-files", "--others", "--exclude-standard"])?;
    let mut md = format!("## Changes in `{}`\n\n", root.trim());
    if patch.trim().is_empty() && untracked.trim().is_empty() {
        md += "Nothing changed since the last commit.\n";
        return Ok(md);
    }
    if !stat.trim().is_empty() {
        md += &format!("```text\n{}\n```\n\n", stat.trim_end());
    }
    if !untracked.trim().is_empty() {
        md += &format!("**Untracked:** {}\n\n", untracked.lines().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", "));
    }
    if !patch.trim().is_empty() {
        let shown: String = patch.chars().take(MAX).collect();
        let cut = if shown.len() < patch.len() { format!("\n… ({} more characters: `git diff` shows them all)", patch.len() - shown.len()) } else { String::new() };
        md += &format!("{}{cut}\n", crate::store::fence("diff", &shown));
    }
    Ok(md)
}

#[cfg(test)]
mod tests {
    #[test]
    fn diffs_a_repository() {
        let d = std::env::temp_dir().join(format!("kojiro-git-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let git = |a: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&d).args(a).output().unwrap().status.success(), "git {a:?}");
        git(&["init", "-q"]);
        git(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "start"]);
        std::fs::write(d.join("a.rs"), "fn main() {}\n").unwrap();
        git(&["add", "a.rs"]);
        std::fs::write(d.join("new.txt"), "x").unwrap();
        let md = super::diff(&d).unwrap();
        assert!(md.contains("```diff") && md.contains("+fn main() {}") && md.contains("**Untracked:** `new.txt`"), "{md}");
        std::fs::remove_dir_all(&d).ok();
    }
}
