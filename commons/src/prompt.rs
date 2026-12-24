//! The prompt's live rendering, shared by the app and the TUI: which parts of what is being
//! typed show as tokens. `@[label](kojiro://chat/<id>)` references, a leading known `/command`,
//! and finished inline markdown (`code`, **bold**, *italic*, ~~strike~~, [links](…)); markdown
//! still being typed (holding or touching the caret) stays raw.

use std::ops::Range;

use uuid::Uuid;

/// A token of the prompt: its byte range, its id (`chat:<uuid>`, `doc:<uuid>`, `cmd`, `md:<kind>`)
/// and what it shows.
#[derive(Debug, PartialEq)]
pub struct Span {
    pub range: Range<usize>,
    pub id: String,
    pub label: String,
}

/// The tokens of `text`. Markdown spans that hold or touch `caret` stay raw (being typed);
/// `command` says whether a leading `/name` is a known command.
pub fn spans(text: &str, caret: usize, command: &dyn Fn(&str) -> bool) -> Vec<Span> {
    let mut out = vec![];
    if let Some(rest) = text.strip_prefix('/') {
        let name: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
        if !name.is_empty() && rest.len() > name.len() && command(&name) {
            out.push(Span { range: 0..1 + name.len(), id: "cmd".into(), label: format!("/{name}") });
        }
    }
    let b = text.as_bytes();
    let mut i = out.first().map_or(0, |s| s.range.end);
    // The end of the inline span opened at `i` by `open` and closed by `close`: on the same line,
    // not empty, not padded with spaces.
    let close_at = |i: usize, open: &str, close: &str| -> Option<usize> {
        let from = i + open.len();
        let line_end = text[from..].find('\n').map_or(text.len(), |n| from + n);
        let inner_end = from + text[from..line_end].find(close)?;
        let inner = &text[from..inner_end];
        (!inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ')).then_some(inner_end + close.len())
    };
    while i < b.len() {
        let rest = &text[i..];
        let found: Option<(usize, String, String)> = if rest.starts_with("@[") {
            link(text, i + 1).filter(|(_, _, url)| url.starts_with("kojiro://")).and_then(|(end, label, url)| {
                let (kind, id, _) = crate::store::Ref::links(&url).pop()?;
                Some((end, format!("{kind}:{id}"), label))
            })
        } else if rest.starts_with('`') && !rest.starts_with("``") {
            close_at(i, "`", "`").map(|e| (e, "md:code".into(), text[i + 1..e - 1].into()))
        } else if rest.starts_with("**") {
            close_at(i, "**", "**").map(|e| (e, "md:bold".into(), text[i + 2..e - 2].into()))
        } else if rest.starts_with("~~") {
            close_at(i, "~~", "~~").map(|e| (e, "md:strike".into(), text[i + 2..e - 2].into()))
        } else if (rest.starts_with('*') || rest.starts_with('_')) && (i == 0 || !text[..i].ends_with(|c: char| c.is_alphanumeric())) {
            let m = &rest[..1];
            close_at(i, m, m).filter(|e| !text[*e..].starts_with(|c: char| c.is_alphanumeric() || c == '*')).map(|e| (e, "md:italic".into(), text[i + 1..e - 1].into()))
        } else if rest.starts_with('[') {
            link(text, i).map(|(end, label, _)| (end, "md:link".into(), label))
        } else {
            None
        };
        match found {
            Some((end, id, label)) => {
                let raw = id.starts_with("md:") && (i..=end).contains(&caret);
                if !raw && !label.trim().is_empty() {
                    out.push(Span { range: i..end, id, label });
                }
                i = end;
            }
            None => i += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    out
}

/// `[label](url)` at `i`: (end, label, url).
fn link(text: &str, i: usize) -> Option<(usize, String, String)> {
    let rest = text[i..].strip_prefix('[')?;
    let close = rest.find(']')?;
    let label = &rest[..close];
    let after = rest[close + 1..].strip_prefix('(')?;
    let end = after.find(')')?;
    let url = &after[..end];
    if label.is_empty() || label.contains('\n') || url.is_empty() || url.contains(char::is_whitespace) {
        return None;
    }
    Some((i + 1 + close + 2 + end + 1, label.to_string(), url.to_string()))
}

/// The markdown for a reference to `label`: brackets and parentheses would end the link early.
pub fn reference(kind: &str, id: Uuid, label: &str) -> String {
    let label: String = label.chars().filter(|c| !matches!(c, '[' | ']' | '(' | ')') && !c.is_control()).collect();
    format!("@[{}](kojiro://{kind}/{id})", if label.trim().is_empty() { kind } else { label.trim() })
}

#[cfg(test)]
mod tests {
    use super::{Uuid, reference, spans};

    fn ids(text: &str, caret: usize) -> Vec<(String, String)> {
        spans(text, caret, &|n| n == "compact").into_iter().map(|s| (s.id, s.label)).collect()
    }

    #[test]
    fn prompt_tokens() {
        let id = Uuid::nil();
        let text = format!("/compact see {} and `x` **b** *i* ~~s~~ [l](https://a.b) end", reference("chat", id, "My [chat]"));
        let got = ids(&text, text.len());
        let want: Vec<(String, String)> = [("cmd", "/compact"), ("chat:00000000-0000-0000-0000-000000000000", "My chat"), ("md:code", "x"), ("md:bold", "b"), ("md:italic", "i"), ("md:strike", "s"), ("md:link", "l")]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn spans_being_typed_stay_raw() {
        // The caret right after `**b**` (still typing): raw; one step later: styled.
        assert!(ids("a **b**", 7).is_empty());
        assert_eq!(ids("a **b** ", 8), vec![("md:bold".into(), "b".into())]);
        // Unknown commands, a command not yet ended, snake_case and padded spans: plain text.
        assert!(ids("/nope x", 7).is_empty());
        assert!(ids("/compact", 8).is_empty());
        assert!(ids("snake_case_name x", 17).is_empty());
        assert!(ids("a * b * c", 9).is_empty());
    }
}
