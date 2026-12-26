//! The structure of a command's output, so the app can draw it richer than Markdown: harness
//! commands (`/context`, `/usage`, `/cost`, `/mcp`…) print the same few shapes, as Markdown or as
//! plain text. Headings, `**Key:** value` fields, ratios like `21.4k / 400k (5%)`, tables with a
//! percentage column (text bars like `██░░` included) and `73% …` lines become [`Block`]s; what
//! isn't recognised stays text. No command is special-cased, so any agent's output benefits.

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// A heading (1–3 from `#`s; 4 for a bold line on its own, like `**Connected**`), with what
    /// follows it on the line (`**Last 24h** · 112 requests` → "Last 24h", "112 requests").
    Title { level: u8, text: String, detail: String },
    /// A quoted or lead line.
    Note(String),
    Rule,
    /// `**Key:** value`, or a `- \`name\`: value` item; `pct` when the value holds a ratio.
    Field { key: String, value: String, pct: Option<f64> },
    /// A share: `label` at `pct` (0–100), with the rest of its row.
    Bar { label: String, pct: f64, detail: String },
    /// A table without a percentage column.
    Table { head: Vec<String>, rows: Vec<Vec<String>> },
    Text(String),
}

pub fn parse(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let l = raw.trim();
        i += 1;
        if l.is_empty() || l == "." {
            continue;
        }
        if l.starts_with('|') {
            let mut rows: Vec<Vec<String>> = vec![cells(l)];
            while i < lines.len() && lines[i].trim().starts_with('|') {
                let r = lines[i].trim();
                i += 1;
                if !r.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
                    rows.push(cells(r));
                }
            }
            out.extend(table(rows));
            continue;
        }
        if l.chars().all(|c| c == '-') && l.len() >= 3 {
            out.push(Block::Rule);
        } else if let Some(h) = l.strip_prefix('#') {
            let level = 1 + h.chars().take_while(|c| *c == '#').count() as u8;
            out.push(Block::Title { level: level.min(3), text: plain(h.trim_start_matches('#')), detail: String::new() });
        } else if let Some(q) = l.strip_prefix('>') {
            out.push(Block::Note(plain(q)));
        } else if let Some(item) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            out.push(item_block(item));
        } else if let Some(b) = field(l) {
            out.push(b);
        } else if let Some((pct, rest)) = leading_pct(l) {
            out.push(Block::Bar { label: plain(rest), pct, detail: String::new() });
        } else if let Some(rest) = l.strip_prefix("**").and_then(|r| r.split_once("**")) {
            let (head, tail) = rest;
            let tail = tail.trim().trim_start_matches('·').trim();
            out.push(Block::Title { level: 4, text: plain(head), detail: plain(tail) });
        } else if raw.starts_with("  ") && !out.is_empty() {
            out.push(Block::Text(plain(l)));
        } else if lines.get(i).is_some_and(|n| !n.trim().is_empty()) && out.is_empty() {
            out.push(Block::Note(plain(l)));
        } else {
            out.push(Block::Text(plain(l)));
        }
    }
    out
}

/// `**Key:** value` (or `Key: value` with a ratio in it).
fn field(l: &str) -> Option<Block> {
    let (key, value) = if let Some(r) = l.strip_prefix("**") {
        let (k, v) = r.split_once("**")?;
        let k = k.strip_suffix(':').or_else(|| v.starts_with(':').then_some(k))?;
        (k.to_string(), v.trim_start_matches(':').trim().to_string())
    } else {
        let (k, v) = l.split_once(": ")?;
        if k.len() > 40 || ratio(v).is_none() && !v.trim_end().ends_with('%') {
            return None;
        }
        (k.to_string(), v.to_string())
    };
    let value = plain(&value);
    Some(Block::Field { pct: ratio(&value).or_else(|| trailing_pct(&value)), key: plain(&key), value })
}

/// A list item: `**73%** text` is a bar; `` `name`: value `` a field; the rest text.
fn item_block(item: &str) -> Block {
    if let Some((pct, rest)) = leading_pct(item) {
        return Block::Bar { label: plain(rest), pct, detail: String::new() };
    }
    if let Some(Block::Field { key, value, pct }) = field(item) {
        return Block::Field { key, value, pct };
    }
    if let Some((k, v)) = item.split_once(": ").filter(|(k, _)| k.starts_with('`') && k.ends_with('`')) {
        return Block::Field { key: plain(k), value: plain(v), pct: None };
    }
    Block::Text(format!("• {}", plain(item)))
}

/// A table: rows become bars when a column holds percentages, else a plain table.
fn table(rows: Vec<Vec<String>>) -> Vec<Block> {
    let Some((head, body)) = rows.split_first() else { return vec![] };
    let col = (0..head.len()).find(|&c| !body.is_empty() && body.iter().all(|r| r.get(c).is_some_and(|x| trailing_pct(x).is_some())));
    match col {
        Some(c) => body
            .iter()
            .map(|r| {
                let others: Vec<&String> = r.iter().enumerate().filter(|(j, x)| *j != c && !x.is_empty()).map(|(_, x)| x).collect();
                Block::Bar {
                    label: others.first().map(|s| s.to_string()).unwrap_or_default(),
                    pct: trailing_pct(&r[c]).unwrap_or(0.),
                    detail: others.iter().skip(1).map(|s| s.as_str()).collect::<Vec<_>>().join(" · "),
                }
            })
            .collect(),
        None => vec![Block::Table { head: head.clone(), rows: body.to_vec() }],
    }
}

fn cells(row: &str) -> Vec<String> {
    row.trim().trim_matches('|').split('|').map(plain).collect()
}

/// Markdown markers, text bars and padding out.
fn plain(s: &str) -> String {
    s.replace("**", "").replace('`', "").chars().filter(|c| !matches!(c, '█' | '░' | '▓' | '▒')).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `73% rest` / `**73%** rest`: (73, rest).
fn leading_pct(s: &str) -> Option<(f64, &str)> {
    let t = s.trim_start().trim_start_matches("**");
    let end = t.find('%')?;
    let pct: f64 = t[..end].trim().parse().ok()?;
    let rest = t[end + 1..].trim_start_matches("**").trim();
    (!rest.is_empty()).then_some((pct, rest))
}

/// A value ending in `n%` (after stripping text bars): n.
fn trailing_pct(s: &str) -> Option<f64> {
    let t = plain(s);
    let t = t.trim().strip_suffix('%')?;
    let start = t.rfind(|c: char| !(c.is_ascii_digit() || c == '.')).map_or(0, |i| i + 1);
    t[start..].parse().ok()
}

/// `21.4k / 400k (5%)` → 5; `21.4k / 400k` → 5.35.
fn ratio(s: &str) -> Option<f64> {
    if let Some(open) = s.rfind('(')
        && let Some(p) = s[open + 1..].split('%').next().and_then(|n| n.trim().parse::<f64>().ok())
        && s[..open].contains(" / ")
    {
        return Some(p);
    }
    let (a, b) = s.split_once(" / ")?;
    let n = |x: &str| -> Option<f64> {
        let x = x.trim();
        let (num, mul) = match x.chars().last()? {
            'k' | 'K' => (&x[..x.len() - 1], 1e3),
            'M' => (&x[..x.len() - 1], 1e6),
            _ => (x, 1.),
        };
        Some(num.parse::<f64>().ok()? * mul)
    };
    let (a, b) = (n(a)?, n(b.split_whitespace().next()?)?);
    (b > 0.).then(|| a / b * 100.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_context_usage() {
        let md = "## Context Usage\n**Model:** claude-opus-5-5  \n**Tokens:** 21.4k / 400k (5%)\n### Estimated usage by category\n| Category | Tokens | Percentage |\n|----------|--------|------------|\n| System prompt | 1.6k | 0.4% |\n| Free space | 345.6k | 86.4% |\n";
        let b = parse(md);
        assert_eq!(b[0], Block::Title { level: 2, text: "Context Usage".into(), detail: String::new() });
        assert_eq!(b[1], Block::Field { key: "Model".into(), value: "claude-opus-5-5".into(), pct: None });
        assert_eq!(b[2], Block::Field { key: "Tokens".into(), value: "21.4k / 400k (5%)".into(), pct: Some(5.) });
        assert_eq!(b[4], Block::Bar { label: "System prompt".into(), pct: 0.4, detail: "1.6k".into() });
        assert_eq!(b[5], Block::Bar { label: "Free space".into(), pct: 86.4, detail: "345.6k".into() });
    }

    #[test]
    fn reads_usage_and_plain_text() {
        let md = "**Last 24h** · 112 requests · 5 sessions\n\n- **73%** Start fresh when you switch tasks · run /clear\n\n| MCP server | Usage |\n|:--|--:|\n| blackhole | `██░░░░` 11% |\n\n**Connected**\n- `kojiro`: 8 tools\n";
        let b = parse(md);
        assert_eq!(b[0], Block::Title { level: 4, text: "Last 24h".into(), detail: "112 requests · 5 sessions".into() });
        assert_eq!(b[1], Block::Bar { label: "Start fresh when you switch tasks · run /clear".into(), pct: 73., detail: String::new() });
        assert_eq!(b[2], Block::Bar { label: "blackhole".into(), pct: 11., detail: String::new() });
        assert_eq!(b[3], Block::Title { level: 4, text: "Connected".into(), detail: String::new() });
        assert_eq!(b[4], Block::Field { key: "kojiro".into(), value: "8 tools".into(), pct: None });
        let plain_text = "Last 24h · 112 requests\n  73%  Start fresh when you switch tasks\n  Top MCP servers: blackhole 11%\n";
        let b = parse(plain_text);
        assert_eq!(b[1], Block::Bar { label: "Start fresh when you switch tasks".into(), pct: 73., detail: String::new() });
        assert_eq!(b[2], Block::Field { key: "Top MCP servers".into(), value: "blackhole 11%".into(), pct: Some(11.) });
    }
}
