//! Code-block highlighting with tree-sitter: the grammars the app ships, each with its own
//! highlight query. Capture names (`keyword`, `string`, `function.method`…) are the scopes Helix
//! themes colour, so a block follows the TUI theme ([`crate::theme::Theme::syntax`]).

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};

use tree_sitter::{Language, Parser, Query, QueryCursor, StreamingIterator};

/// The scopes a theme gives colours to, most specific first where they overlap. A capture takes
/// the first slot it equals or starts with (`function.method` → `function`).
pub const SLOTS: [&str; 17] = [
    "comment",
    "string",
    "keyword",
    "function",
    "type",
    "constant.numeric",
    "constant.character.escape",
    "constant",
    "variable.builtin",
    "variable.parameter",
    "variable.other.member",
    "attribute",
    "tag",
    "operator",
    "punctuation",
    "label",
    "namespace",
];

/// The slot a capture paints with; `None` leaves the text in the code colour.
fn slot(capture: &str) -> Option<u8> {
    // Grammar queries use a few names Helix spells differently.
    let capture = match capture.split('.').next()? {
        "number" | "float" | "boolean" => "constant.numeric",
        "escape" => "constant.character.escape",
        "property" | "field" => "variable.other.member",
        "module" => "namespace",
        "constructor" => "type",
        "embedded" | "none" | "spell" => return None,
        _ => capture,
    };
    let mut c = capture;
    loop {
        if let Some(i) = SLOTS.iter().position(|s| *s == c) {
            return Some(i as u8);
        }
        c = &c[..c.rfind('.')?];
    }
}

struct Grammar {
    language: Language,
    query: Query,
    /// Each capture's slot, by capture index.
    slots: Vec<Option<u8>>,
}

fn grammar(name: &str) -> Option<(Language, String)> {
    let (lang, query): (Language, String) = match name {
        "rust" | "rs" => (tree_sitter_rust::LANGUAGE.into(), tree_sitter_rust::HIGHLIGHTS_QUERY.into()),
        "python" | "py" => (tree_sitter_python::LANGUAGE.into(), tree_sitter_python::HIGHLIGHTS_QUERY.into()),
        "javascript" | "js" | "jsx" | "mjs" => (tree_sitter_javascript::LANGUAGE.into(), format!("{}\n{}", tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY)),
        // TypeScript's query adds to JavaScript's.
        "typescript" | "ts" => (tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(), format!("{}\n{}", tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_typescript::HIGHLIGHTS_QUERY)),
        "tsx" => (tree_sitter_typescript::LANGUAGE_TSX.into(), format!("{}\n{}\n{}", tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY, tree_sitter_typescript::HIGHLIGHTS_QUERY)),
        "bash" | "sh" | "shell" | "zsh" | "console" => (tree_sitter_bash::LANGUAGE.into(), tree_sitter_bash::HIGHLIGHT_QUERY.into()),
        "c" | "h" => (tree_sitter_c::LANGUAGE.into(), tree_sitter_c::HIGHLIGHT_QUERY.into()),
        "cpp" | "c++" | "cc" | "cxx" | "hpp" => (tree_sitter_cpp::LANGUAGE.into(), format!("{}\n{}", tree_sitter_c::HIGHLIGHT_QUERY, tree_sitter_cpp::HIGHLIGHT_QUERY)),
        "go" | "golang" => (tree_sitter_go::LANGUAGE.into(), tree_sitter_go::HIGHLIGHTS_QUERY.into()),
        "json" | "jsonc" => (tree_sitter_json::LANGUAGE.into(), tree_sitter_json::HIGHLIGHTS_QUERY.into()),
        "toml" => (tree_sitter_toml_ng::LANGUAGE.into(), tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into()),
        "yaml" | "yml" => (tree_sitter_yaml::LANGUAGE.into(), tree_sitter_yaml::HIGHLIGHTS_QUERY.into()),
        "sql" => (tree_sitter_sequel::LANGUAGE.into(), tree_sitter_sequel::HIGHLIGHTS_QUERY.into()),
        "html" | "xml" | "svg" => (tree_sitter_html::LANGUAGE.into(), tree_sitter_html::HIGHLIGHTS_QUERY.into()),
        "css" => (tree_sitter_css::LANGUAGE.into(), tree_sitter_css::HIGHLIGHTS_QUERY.into()),
        "zig" => (tree_sitter_zig::LANGUAGE.into(), tree_sitter_zig::HIGHLIGHTS_QUERY.into()),
        "swift" => (tree_sitter_swift::LANGUAGE.into(), tree_sitter_swift::HIGHLIGHTS_QUERY.into()),
        "diff" | "patch" => (tree_sitter_diff::LANGUAGE.into(), tree_sitter_diff::HIGHLIGHTS_QUERY.into()),
        _ => return None,
    };
    Some((lang, query))
}

/// Grammars by fence name, built once each (a query takes milliseconds to compile).
static GRAMMARS: LazyLock<Mutex<HashMap<String, Option<Arc<Grammar>>>>> = LazyLock::new(Default::default);

fn load(lang: &str) -> Option<Arc<Grammar>> {
    let name = lang.split(|c: char| c.is_whitespace() || c == ',' || c == '{').next()?.to_ascii_lowercase();
    GRAMMARS
        .lock()
        .unwrap()
        .entry(name.clone())
        .or_insert_with(|| {
            let (language, source) = grammar(&name)?;
            let query = Query::new(&language, &source).ok()?;
            let slots = query.capture_names().iter().map(|c| slot(c)).collect();
            Some(Arc::new(Grammar { language, query, slots }))
        })
        .clone()
}

/// A line of code as runs of (text, slot).
pub type Line = Vec<(String, Option<u8>)>;

/// `code`'s lines, or `None` for a language without a grammar.
pub fn highlight(code: &str, lang: &str) -> Option<Vec<Line>> {
    let g = load(lang)?;
    let mut parser = Parser::new();
    parser.set_language(&g.language).ok()?;
    let tree = parser.parse(code, None)?;
    // One slot per byte: captures arrive outer node first, so inner ones (an escape inside a
    // string) overwrite; for the same node, the query's first pattern wins.
    let mut paint: Vec<Option<u8>> = vec![None; code.len()];
    let mut cursor = QueryCursor::new();
    let mut last = (usize::MAX, usize::MAX);
    let mut caps = cursor.captures(&g.query, tree.root_node(), code.as_bytes());
    while let Some((m, i)) = caps.next() {
        let c = m.captures()[*i];
        let r = (c.node.start_byte(), c.node.end_byte());
        if r == last {
            continue;
        }
        if let Some(s) = g.slots[c.index as usize] {
            last = r;
            paint[r.0..r.1.min(code.len())].fill(Some(s));
        }
    }
    let mut lines = vec![];
    let mut at = 0;
    for line in code.split('\n') {
        let mut runs: Line = vec![];
        for (j, ch) in line.char_indices() {
            let s = paint[at + j];
            match runs.last_mut() {
                Some((t, prev)) if *prev == s => t.push(ch),
                _ => runs.push((ch.to_string(), s)),
            }
        }
        lines.push(runs);
        at += line.len() + 1;
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot_of(lines: &[Line], text: &str) -> Option<&'static str> {
        lines.iter().flatten().find(|(t, _)| t.trim() == text).and_then(|(_, s)| s.map(|s| SLOTS[s as usize]))
    }

    #[test]
    fn highlights_with_the_grammar_queries() {
        let l = highlight("fn main() {\n    let s = \"hi\"; // greet\n}", "rust").unwrap();
        assert_eq!(l.len(), 3);
        assert_eq!(slot_of(&l, "fn"), Some("keyword"));
        assert_eq!(slot_of(&l, "main"), Some("function"));
        assert_eq!(slot_of(&l, "\"hi\""), Some("string"));
        assert_eq!(slot_of(&l, "// greet"), Some("comment"));
        let l = highlight("def f(x):\n    return 42", "py").unwrap();
        assert_eq!(slot_of(&l, "42"), Some("constant.numeric"));
        assert!(highlight("x", "brainfuck").is_none());
    }

    /// Every grammar's query compiles against its language (versions and query names match).
    #[test]
    fn every_grammar_loads() {
        for l in ["rust", "python", "js", "ts", "tsx", "bash", "c", "cpp", "go", "json", "toml", "yaml", "sql", "html", "css", "zig", "swift", "diff"] {
            let (language, source) = grammar(l).unwrap();
            Query::new(&language, &source).unwrap_or_else(|e| panic!("{l}: {e}"));
        }
    }

    #[test]
    fn captures_map_to_helix_scopes() {
        assert_eq!(slot("function.method.call").map(|s| SLOTS[s as usize]), Some("function"));
        assert_eq!(slot("number").map(|s| SLOTS[s as usize]), Some("constant.numeric"));
        assert_eq!(slot("constant.builtin").map(|s| SLOTS[s as usize]), Some("constant"));
        assert_eq!(slot("variable"), None);
    }
}
