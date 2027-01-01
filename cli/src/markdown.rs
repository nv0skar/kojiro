//! Markdown and TeX math for the terminal, as rows of styled spans (adapted from
//! index-knowledge's preview). Math becomes Unicode text (approximate, not typeset): `\frac{a}{b}`
//! reads `a/b`, `x^{2}` reads `x²`, `\mathbb{R}` reads `ℝ`. Citation links (`kojiro://doc/…`)
//! show their label only.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::{
    theme::t,
    tui::Styled,
};

pub type Row = Vec<Styled>;

/// Renders Markdown (with `$…$` and `$$…$$` math), wrapped to `width` columns.
/// Rendered messages by (text, width, theme generation): the TUI draws every frame, and a
/// message with code is parsed and highlighted once, not 60 times a second.
type Cache = std::collections::HashMap<(u64, usize, u64), Vec<Row>>;
static CACHE: std::sync::LazyLock<std::sync::Mutex<Cache>> = std::sync::LazyLock::new(Default::default);

pub fn render(src: &str, width: usize) -> Vec<Row> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let key = (BuildHasherDefault::<DefaultHasher>::default().hash_one(src), width, crate::theme::GENERATION.load(std::sync::atomic::Ordering::Relaxed));
    if let Some(rows) = CACHE.lock().unwrap().get(&key) {
        return rows.clone();
    }
    let rows = render_uncached(src, width);
    let mut cache = CACHE.lock().unwrap();
    if cache.len() >= 1024 {
        cache.clear();
    }
    cache.insert(key, rows.clone());
    rows
}

fn render_uncached(src: &str, width: usize) -> Vec<Row> {
    let opts = Options::ENABLE_MATH | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
    let mut r = Renderer { width, ..Renderer::default() };
    let src = table_bars(&one_line_display(&kojiro_commons::io::dollar_math(src)));
    for ev in Parser::new_ext(&src, opts) {
        r.event(ev);
    }
    r.finish().into_iter().flat_map(|(row, hang, code)| wrap_row(row, width.max(1), hang, code)).collect()
}

/// Joins each `$$ … $$` onto one line. Spread over lines, a formula's `=` or `-` lines read as
/// Markdown (a heading underline, a list item) before the math is seen, and split it.
fn one_line_display(src: &str) -> String {
    let (mut out, mut fenced) = (String::with_capacity(src.len()), false);
    // The lines of a display formula not closed yet; one that doesn't close within 40 lines was
    // a stray `$$`, and its lines go out untouched.
    let mut open: Vec<&str> = vec![];
    for line in src.split_inclusive('\n') {
        if open.is_empty() && line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let odd = !fenced && line.matches("$$").count() % 2 == 1;
        match (open.is_empty(), odd) {
            (true, false) => out.push_str(line),
            (true, true) => open.push(line),
            (false, false) if open.len() < 40 => open.push(line),
            (false, false) => {
                open.drain(..).for_each(|l| out.push_str(l));
                out.push_str(line);
            }
            (false, true) => {
                open.drain(..).for_each(|l| {
                    out.push_str(l.trim_end_matches('\n'));
                    out.push(' ');
                });
                out.push_str(line);
            }
        }
    }
    open.into_iter().for_each(|l| out.push_str(l));
    out
}

/// In table rows, `|` inside math would split the cell before the math is seen: absolute values
/// and norms become their Unicode forms (`|` → `∣`, `\\|` → `‖`), which read the same.
fn table_bars(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        if !line.trim_start().starts_with('|') {
            out.push_str(line);
            continue;
        }
        let mut math = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '$' => {
                    math = !math;
                    out.push(c);
                }
                '\\' if math && chars.peek() == Some(&'|') => {
                    chars.next();
                    out.push('‖');
                }
                '\\' => {
                    out.push(c);
                    out.extend(chars.next()); // an escaped character, `\\$` included
                }
                '|' if math => out.push('∣'),
                _ => out.push(c),
            }
        }
    }
    out
}

/// Inline style: what each open tag adds.
#[derive(Clone, Copy, Default)]
struct Style {
    color: Option<iocraft::Color>,
    bold: bool,
    italic: bool,
}

#[derive(Default)]
struct Renderer {
    /// Logical lines: the spans, the indent of their wrapped continuation, whether it is code.
    lines: Vec<(Row, usize, bool)>,
    spans: Row,
    hang: usize,
    styles: Vec<Style>,
    /// One entry per open list: `Some(n)` for ordered, `None` for bullets.
    lists: Vec<Option<u64>>,
    quote: usize,
    in_code: bool,
    /// The open code block's fence language and text, highlighted when it closes.
    code: (String, String),
    /// The open link's target: its text is clickable (OSC 8).
    link: Option<String>,
    /// The width rows are wrapped to (tables are laid out to fit it).
    width: usize,
    /// The open table: its rows of cells (each cell's spans); the first row is the header.
    table: Option<Vec<Vec<Row>>>,
}

impl Renderer {
    fn styled(&self, text: &str) -> Styled {
        let s = self.styles.iter().fold(Style::default(), |a, s| Style { color: s.color.or(a.color), bold: a.bold || s.bold, italic: a.italic || s.italic });
        let mut out = Styled::new(text, s.color.unwrap_or(t().fg));
        out.bold = s.bold;
        out.italic = s.italic;
        out.link = self.link.clone();
        out
    }

    fn text(&mut self, s: Styled) {
        // Inside a table: into the current cell.
        if let Some(cell) = self.table.as_mut().and_then(|t| t.last_mut()).and_then(|r| r.last_mut()) {
            cell.push(s);
            return;
        }
        if self.spans.is_empty() && self.quote > 0 {
            self.spans.push(Styled::new("▍ ".repeat(self.quote), t().dim));
            self.hang = 2 * self.quote;
        }
        self.spans.push(s);
    }

    /// Ends the current line.
    fn flush(&mut self) {
        if self.spans.is_empty() {
            return;
        }
        let spans = std::mem::take(&mut self.spans);
        self.lines.push((spans, std::mem::take(&mut self.hang), false));
    }

    fn push(&mut self, s: Styled, code: bool) {
        self.lines.push((vec![s], 0, code));
    }

    /// One blank line, unless the last line is already blank.
    fn blank(&mut self) {
        if self.lines.last().is_some_and(|(l, ..)| !l.is_empty()) {
            self.lines.push((vec![], 0, false));
        }
    }

    fn event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(end) => self.end(end),
            Event::Text(s) if self.in_code => self.code.1.push_str(&s),
            Event::Text(s) => {
                let st = self.styled(&s);
                self.text(st);
            }
            Event::Code(s) => self.text(Styled::new(s.to_string(), t().code)),
            Event::InlineMath(s) => self.text(Styled::new(tex_to_text(&s), t().math)),
            Event::DisplayMath(s) => {
                self.flush();
                self.blank();
                for l in tex_to_text(&s).lines().filter(|l| !l.trim().is_empty()) {
                    self.push(Styled::new(format!("    {}", l.trim()), t().math).bold(), false);
                }
                self.blank();
            }
            Event::SoftBreak => {
                let st = self.styled(" ");
                self.text(st);
            }
            Event::HardBreak => self.flush(),
            Event::Rule => {
                self.flush();
                self.blank();
                self.push(Styled::new("─".repeat(40), t().dim), true);
                self.blank();
            }
            Event::TaskListMarker(done) => self.text(if done { Styled::new("☑ ", t().ok) } else { Styled::new("☐ ", t().dim) }),
            Event::Html(s) | Event::InlineHtml(s) => self.text(Styled::new(s.trim_end().to_string(), t().dim)),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Heading { level, .. } => {
                self.flush();
                self.blank();
                let color = match level {
                    HeadingLevel::H1 | HeadingLevel::H2 => t().heading,
                    _ => t().accent,
                };
                let st = Style { color: Some(color), bold: true, italic: false };
                self.styles.push(st);
                let mark = self.styled(if level == HeadingLevel::H1 { "▌ " } else { "" });
                self.text(mark);
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.quote += 1;
                self.styles.push(Style { color: Some(t().muted), ..Style::default() });
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.blank();
                self.in_code = true;
                self.code = Default::default();
                if let CodeBlockKind::Fenced(lang) = kind
                    && !lang.is_empty()
                {
                    self.push(Styled::new(format!("  {lang}"), t().dim), true);
                    self.code.0 = lang.to_string();
                }
            }
            Tag::List(start) => {
                self.flush();
                self.lists.push(start);
            }
            Tag::Item => {
                self.flush();
                let depth = self.lists.len().saturating_sub(1);
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let s = format!("{n}. ");
                        *n += 1;
                        s
                    }
                    _ => "• ".to_string(),
                };
                let indent = "  ".repeat(depth);
                self.text(Styled::new(indent, t().fg));
                self.hang += 2 * depth + marker.chars().count();
                self.text(Styled::new(marker, t().accent));
            }
            Tag::Table(_) => {
                self.flush();
                self.blank();
                self.table = Some(vec![]);
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    t.push(vec![]);
                }
            }
            Tag::TableCell => {
                if let Some(r) = self.table.as_mut().and_then(|t| t.last_mut()) {
                    r.push(vec![]);
                }
            }
            Tag::Emphasis => self.styles.push(Style { italic: true, ..Style::default() }),
            Tag::Strong => self.styles.push(Style { bold: true, ..Style::default() }),
            Tag::Strikethrough => self.styles.push(Style { color: Some(t().dim), ..Style::default() }),
            Tag::Link { dest_url, .. } => {
                // Citations show `[n]`; other links their text, in the link colour.
                let cite = dest_url.starts_with("kojiro://");
                if !cite {
                    self.link = Some(dest_url.to_string());
                }
                if cite {
                    self.text(Styled::new("[", t().link));
                }
                self.styles.push(Style { color: Some(t().link), ..Style::default() });
                if cite {
                    self.styles.push(Style { color: Some(t().link), bold: true, italic: false });
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, end: TagEnd) {
        match end {
            TagEnd::Paragraph => {
                self.flush();
                if self.lists.is_empty() {
                    self.blank();
                }
            }
            TagEnd::Heading(_) => {
                self.flush();
                self.styles.pop();
                self.blank();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote -= 1;
                self.styles.pop();
                self.blank();
            }
            TagEnd::CodeBlock => {
                self.in_code = false;
                let (lang, code) = std::mem::take(&mut self.code);
                let code = code.strip_suffix('\n').unwrap_or(&code);
                let th = t();
                match crate::highlight::highlight(code, &lang) {
                    Some(lines) => {
                        for runs in lines {
                            let mut row = vec![Styled::new("  ", th.code)];
                            row.extend(runs.into_iter().map(|(text, slot)| Styled::new(text, slot.map_or(th.code, |s| th.syntax[s as usize]))));
                            self.lines.push((row, 2, true));
                        }
                    }
                    None => {
                        for l in code.split('\n') {
                            self.push(Styled::new(format!("  {l}"), th.code), true);
                        }
                    }
                }
                self.blank();
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.blank();
                }
            }
            TagEnd::Item => self.flush(),
            TagEnd::Table => {
                if let Some(rows) = self.table.take() {
                    for row in table(rows, self.width) {
                        self.lines.push((row, 0, true));
                    }
                }
                self.blank();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link => {
                self.link = None;
                // A citation pushed two styles and opened a bracket.
                if self.styles.len() >= 2 && self.styles[self.styles.len() - 1].bold && self.styles[self.styles.len() - 2].color == Some(t().link) && self.spans.iter().rev().any(|s| s.text == "[") {
                    self.styles.pop();
                    self.text(Styled::new("]", t().link));
                }
                self.styles.pop();
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<(Row, usize, bool)> {
        self.flush();
        while self.lines.last().is_some_and(|(l, ..)| l.is_empty()) {
            self.lines.pop();
        }
        self.lines
    }
}

/// Wraps a row of spans at spaces, keeping each piece's style; continuation rows are indented by
/// `hang`. Code is cut, not wrapped at words.
/// A table laid out to `width`: columns as wide as their widest cell, the widest shrunk (cells
/// cut with `…`) until the row fits; the header bold over a rule, columns split by `│`.
fn table(rows: Vec<Vec<Row>>, width: usize) -> Vec<Row> {
    let len = |cell: &Row| cell.iter().map(|s| s.text.chars().count()).sum::<usize>();
    let n = rows.iter().map(Vec::len).max().unwrap_or(0);
    if n == 0 {
        return vec![];
    }
    let mut cols: Vec<usize> = (0..n).map(|c| rows.iter().filter_map(|r| r.get(c)).map(len).max().unwrap_or(0).max(1)).collect();
    let sep = 3 * (n - 1);
    while cols.iter().sum::<usize>() + sep > width.max(n * 4 + sep) {
        let (i, w) = cols.iter().copied().enumerate().max_by_key(|(_, w)| *w).unwrap_or((0, 0));
        if w <= 3 {
            break;
        }
        cols[i] = w - 1;
    }
    let mut out = vec![];
    for (ri, r) in rows.iter().enumerate() {
        let mut line: Row = vec![];
        for (c, w) in cols.iter().enumerate() {
            if c > 0 {
                line.push(Styled::new(" │ ", t().dim));
            }
            let cell = r.get(c).cloned().unwrap_or_default();
            let (mut used, mut cut) = (0usize, false);
            for mut s in cell {
                let room = w - used;
                let k = s.text.chars().count();
                if k > room {
                    s.text = s.text.chars().take(room.saturating_sub(1)).collect::<String>() + "…";
                    cut = true;
                }
                used += s.text.chars().count();
                s.bold |= ri == 0;
                line.push(s);
                if cut {
                    break;
                }
            }
            if used < *w {
                line.push(Styled::new(" ".repeat(w - used), t().fg));
            }
        }
        out.push(line);
        if ri == 0 && rows.len() > 1 {
            out.push(vec![Styled::new(cols.iter().map(|w| "─".repeat(*w)).collect::<Vec<_>>().join("─┼─"), t().dim)]);
        }
    }
    out
}

pub fn wrap_row(row: Row, width: usize, hang: usize, code: bool) -> Vec<Row> {
    let len = |s: &str| s.chars().count();
    if row.iter().map(|s| len(&s.text)).sum::<usize>() <= width {
        return vec![row];
    }
    let hang = if hang * 2 > width { 0 } else { hang };
    let (mut out, mut cur, mut used) = (vec![], Row::new(), 0usize);
    for s in row {
        // Words with the space before them, so spacing survives the split.
        let pieces: Vec<String> = if code { s.text.chars().map(String::from).collect() } else { s.text.split_inclusive(' ').map(String::from).collect() };
        for mut p in pieces {
            loop {
                let n = len(p.trim_end());
                if used + n <= width {
                    used += len(&p);
                    piece(&mut cur, &s, p);
                    break;
                }
                if used <= hang {
                    // Nothing on this row yet and the word is wider than it: cut the word.
                    let room = width - used;
                    piece(&mut cur, &s, p.chars().take(room).collect());
                    p = p.chars().skip(room).collect();
                }
                out.push(std::mem::replace(&mut cur, vec![Styled::new(" ".repeat(hang), t().fg)]));
                used = hang;
                p = p.trim_start().to_string();
                if p.is_empty() {
                    break;
                }
            }
        }
    }
    if cur.iter().any(|s| !s.text.trim().is_empty()) {
        out.push(cur);
    }
    // The space a row broke after stays behind.
    for row in &mut out {
        if let Some(last) = row.last_mut() {
            last.text.truncate(last.text.trim_end().len());
        }
    }
    out
}

/// Appends text in `like`'s style, merging with the last span when the style matches.
fn piece(row: &mut Row, like: &Styled, text: String) {
    if let Some(last) = row.last_mut()
        && last.color == like.color
        && last.bold == like.bold
        && last.italic == like.italic
        && last.bg == like.bg
        && last.link == like.link
    {
        last.text.push_str(&text);
        return;
    }
    let mut s = like.clone();
    s.text = text;
    row.push(s);
}

/// TeX math to Unicode text: `\frac`, `\sqrt`, `\mathbb`, Greek and operator commands,
/// and `^`/`_` scripts (Unicode characters where they exist, `^(…)` otherwise).
pub fn tex_to_text(tex: &str) -> String {
    let chars: Vec<char> = tex.chars().collect();
    conv(&chars)
}

fn conv(c: &[char]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' => {
                i += 1;
                let start = i;
                if i < c.len() && c[i].is_ascii_alphabetic() {
                    while i < c.len() && c[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let name: String = c[start..i].iter().collect();
                    out.push_str(&command(&name, c, &mut i));
                } else if i < c.len() {
                    match c[i] {
                        '\\' => out.push('\n'),
                        ',' | ';' | ':' | '!' | ' ' => out.push(' '),
                        other => out.push(other),
                    }
                    i += 1;
                }
            }
            '^' | '_' => {
                let sup = c[i] == '^';
                i += 1;
                let arg = conv(group(c, &mut i));
                out.push_str(&script(&arg, sup));
            }
            '{' => out.push_str(&conv(group(c, &mut i))),
            '}' => i += 1,
            '~' => {
                out.push(' ');
                i += 1;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

/// The argument at `i`: a `{…}` group (contents returned) or one character. Advances `i`.
fn group<'a>(c: &'a [char], i: &mut usize) -> &'a [char] {
    while *i < c.len() && c[*i].is_whitespace() {
        *i += 1;
    }
    if *i >= c.len() {
        return &[];
    }
    if c[*i] == '\\' {
        // A command: `_\infty` takes the whole `\infty`.
        let start = *i;
        *i += 1;
        while *i < c.len() && c[*i].is_ascii_alphabetic() {
            *i += 1;
        }
        return &c[start..(*i).max(start + 2).min(c.len())];
    }
    if c[*i] != '{' {
        *i += 1;
        return &c[*i - 1..*i];
    }
    let start = *i + 1;
    let mut depth = 0;
    while *i < c.len() {
        match c[*i] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let inner = &c[start..*i];
                    *i += 1;
                    return inner;
                }
            }
            _ => {}
        }
        *i += 1;
    }
    &c[start..]
}

fn command(name: &str, c: &[char], i: &mut usize) -> String {
    match name {
        "frac" | "dfrac" | "tfrac" => {
            let a = conv(group(c, i));
            let b = conv(group(c, i));
            format!("{}/{}", wrap(&a), wrap(&b))
        }
        "sqrt" => format!("√{}", wrap(&conv(group(c, i)))),
        "text" | "textbf" | "textit" | "mbox" | "mathrm" | "mathit" | "mathbf" | "operatorname" | "mathcal"
        | "mathfrak" | "mathscr" => conv(group(c, i)),
        "mathbb" => conv(group(c, i)).chars().map(blackboard).collect(),
        "hat" => format!("{}\u{302}", conv(group(c, i))),
        "bar" => format!("{}\u{304}", conv(group(c, i))),
        "vec" => format!("{}\u{20d7}", conv(group(c, i))),
        "dot" => format!("{}\u{307}", conv(group(c, i))),
        "tilde" => format!("{}\u{303}", conv(group(c, i))),
        "left" | "right" | "big" | "Big" | "bigl" | "bigr" | "Bigl" | "Bigr" | "displaystyle" | "textstyle"
        | "limits" | "nolimits" => String::new(),
        "quad" => "  ".into(),
        "qquad" => "    ".into(),
        _ => symbol(name).map_or_else(|| name.to_string(), str::to_string),
    }
}

/// Parenthesises anything longer than one character.
fn wrap(s: &str) -> String {
    if s.chars().count() <= 1 {
        s.to_string()
    } else {
        format!("({s})")
    }
}

fn script(s: &str, sup: bool) -> String {
    let mapped: Option<String> = s.chars().map(|c| if sup { sup_char(c) } else { sub_char(c) }).collect();
    let marker = if sup { '^' } else { '_' };
    match mapped {
        Some(m) => m,
        None if s.chars().count() == 1 => format!("{marker}{s}"),
        None => format!("{marker}({s})"),
    }
}

fn sup_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' | '−' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'n' => 'ⁿ',
        'i' => 'ⁱ',
        _ => return None,
    })
}

fn sub_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' | '−' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        _ => return None,
    })
}

fn blackboard(c: char) -> char {
    match c {
        'R' => 'ℝ',
        'Z' => 'ℤ',
        'Q' => 'ℚ',
        'N' => 'ℕ',
        'C' => 'ℂ',
        'P' => 'ℙ',
        _ => c,
    }
}

fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" | "varpi" => "π",
        "rho" | "varrho" => "ρ",
        "sigma" | "varsigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "φ",
        "varphi" => "ϕ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "partial" => "∂",
        "nabla" => "∇",
        "infty" => "∞",
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "cdot" => "·",
        "div" => "÷",
        "leq" | "le" => "≤",
        "geq" | "ge" => "≥",
        "neq" | "ne" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "to" | "rightarrow" => "→",
        "leftarrow" | "gets" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "in" => "∈",
        "notin" => "∉",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "setminus" => "∖",
        "emptyset" | "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "neg" | "lnot" => "¬",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "circ" => "∘",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "ell" => "ℓ",
        "hbar" => "ℏ",
        "aleph" => "ℵ",
        "top" => "⊤",
        "perp" => "⊥",
        "mid" => "∣",
        "parallel" => "∥",
        "star" => "⋆",
        "bullet" => "•",
        "prime" => "′",
        "ldots" | "dots" | "dotsc" => "…",
        "cdots" | "dotsb" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|r| r.iter().map(|s| s.text.as_str()).collect()).collect()
    }

    #[test]
    fn tables_line_up_and_fit() {
        let md = "| Model | Tokens | Share |\n|---|---|---|\n| claude-opus-5-5 | 21.4k | 5% |\n| small | 1k | 0.2% |\n";
        let rows: Vec<String> = text(&render(md, 80)).into_iter().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert!(rows[1].contains("─┼─"), "{rows:?}");
        // Every row has its column separators at the same places.
        let bars = |l: &str| l.char_indices().filter(|(_, c)| *c == '│').map(|(i, _)| l[..i].chars().count()).collect::<Vec<_>>();
        assert_eq!(bars(&rows[0]), bars(&rows[2]));
        assert_eq!(bars(&rows[2]), bars(&rows[3]));
        // Narrow: cells are cut, rows still fit.
        for r in render(md, 24) {
            assert!(r.iter().map(|s| s.text.chars().count()).sum::<usize>() <= 24);
        }
    }

    #[test]
    fn renders_markdown_and_math() {
        let src = "# T\n\nA $\\frac{a}{b}$ **b** [1](kojiro://doc/x/3)\n\n- x\n\n$$\n\\sum_{i=1}^{n} i\n$$\n";
        let lines = text(&render(src, 80));
        assert!(lines.iter().any(|l| l.contains("▌ T")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("a/b") && l.contains("[1]") && !l.contains("kojiro://")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("• x")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains('∑')), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains('$')), "{lines:?}");
    }

    #[test]
    fn links_are_clickable() {
        let rows = render("see [the docs](https://example.com/a) and [1](kojiro://doc/x/3)", 80);
        let spans: Vec<&crate::tui::Styled> = rows.iter().flatten().collect();
        assert!(spans.iter().any(|s| s.text.contains("the docs") && s.link.as_deref() == Some("https://example.com/a")));
        assert!(spans.iter().all(|s| !s.link.as_deref().is_some_and(|l| l.starts_with("kojiro://"))), "citations stay kojiro's");
    }

    #[test]
    fn wraps_keeping_styles_and_hanging_indent() {
        let rows = render("- **alpha** beta gamma delta epsilon", 14);
        let lines = text(&rows);
        assert!(lines.iter().all(|l| l.chars().count() <= 14), "{lines:?}");
        assert_eq!(lines[0], "• alpha beta");
        assert!(lines[1].starts_with("  ") && !lines[1].starts_with("   "), "{lines:?}");
        assert!(rows[0].iter().any(|s| s.bold && s.text.contains("alpha")));
        // A word longer than the row is cut, never overflowing.
        assert!(text(&render(&"x".repeat(30), 10)).iter().all(|l| l.chars().count() <= 10));
    }

    /// Math however models write it; prices stay text.
    #[test]
    fn finds_math_in_every_notation() {
        let math = |src: &str| -> String { render(src, 80).iter().flatten().filter(|s| s.color == t().math).map(|s| s.text.trim().to_string()).collect::<Vec<_>>().join("|") };
        assert_eq!(math("a \\(x^2\\) b"), "x²");
        assert_eq!(math("\\[\n\\sum_i i\n\\]"), "∑ᵢ i");
        assert_eq!(math("a $ x^2 $ b"), "x²");
        assert_eq!(math("costs $5 and $6"), "");
        // Bars inside math don't split a table cell.
        assert_eq!(math("| norma | $\\|A\\|_1 = \\max_j \\sum_i |a_{ij}|$ |\n|---|---|\n| x | y |"), "‖A‖₁ = maxⱼ ∑ᵢ ∣aᵢⱼ∣");
        // Several formulas on a line (a table row) pair up in order.
        assert_eq!(math("| $a$ | $ b^2 $ | $c$ |\n|---|---|---|\n| 1 | 2 | 3 |"), "a|b²|c");
        // A row break with spacing inside a matrix is not a delimiter.
        assert!(math("\\[\n\\begin{pmatrix} a\\\\[2pt] b \\end{pmatrix}\n\\]").contains("[2pt]"));
        // `=` and `-` lines inside display math stay math (not a heading underline or a list).
        assert_eq!(math("\\[\n-\\frac14 a\n=\n-\\frac14 b\n\\]"), "-1/4 a = -1/4 b");
        // A stray `$$` doesn't swallow what follows.
        assert_eq!(math(&format!("price $$\n{}\n$x^2$", "line\n".repeat(45))), "x²");
        assert_eq!(math("```\n\\(not math\\)\n```"), "");
    }

    #[test]
    fn converts_common_tex() {
        assert_eq!(tex_to_text(r"\frac{a}{b}"), "a/b");
        assert_eq!(tex_to_text(r"\frac{a+1}{b}"), "(a+1)/b");
        assert_eq!(tex_to_text(r"x^{2}+\alpha_n"), "x²+αₙ");
        assert_eq!(tex_to_text(r"x^{i+k}"), "x^(i+k)");
        assert_eq!(tex_to_text(r"\mathbb{R}^n"), "ℝⁿ");
        assert_eq!(tex_to_text(r"v_\infty"), "v_∞");
    }
}


#[cfg(test)]
mod audit {
    use super::*;

    /// `KJ_EXPORT=/tmp/kj-all.json cargo test -p kojiro-cli audit -- --ignored --nocapture`
    /// (export with `kojiro export --json`): messages whose TeX still renders as plain text;
    /// `KJ_SRC=1` also prints the rows.
    #[test]
    #[ignore = "reads an export of the real archive"]
    fn tex_left_as_text() {
        let path = std::env::var("KJ_EXPORT").unwrap();
        let chats: Vec<kojiro_commons::store::Chat> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let (mut with_tex, mut missed) = (0, vec![]);
        for c in &chats {
            for m in &c.msgs {
                if !m.text.contains("\\frac") && !m.text.contains("\\alpha") && !m.text.contains("\\mathbb") && !m.text.contains("\\sum") {
                    continue;
                }
                with_tex += 1;
                let rows = render(&m.text, 100);
                let leaked: Vec<String> = rows.iter().flatten().filter(|s| s.color != t().math && s.color != t().code && (s.text.contains("\\frac") || s.text.contains("\\alpha") || s.text.contains("\\mathbb") || s.text.contains("\\sum"))).map(|s| s.text.clone()).collect();
                if !leaked.is_empty() {
                    if std::env::var("KJ_SRC").is_ok() && m.role != kojiro_commons::store::Role::User {
                        for r in rows.iter().filter(|r| r.iter().any(|x| x.color != t().math && x.color != t().code && x.text.contains('\\'))).take(2) {
                            println!("ROW {}", r.iter().map(|x| if x.color == t().math { format!("«{}»", x.text) } else { x.text.clone() }).collect::<String>().chars().take(150).collect::<String>());
                        }
                    }
                    let who = if m.role == kojiro_commons::store::Role::User { "you" } else { "model" };
                    missed.push((format!("[{who}] {}", c.title), leaked[0].chars().take(110).collect::<String>()));
                }
            }
        }
        println!("messages with TeX: {with_tex}; with TeX left as text: {}", missed.len());
        missed.sort();
        missed.dedup_by(|a, b| a.1 == b.1);
        println!("distinct: {}", missed.len());
        let mine = missed.iter().filter(|(t, _)| t.starts_with("[you]")).count();
        println!("typed by you: {mine}; by a model: {}", missed.len() - mine);
        for (t, l) in missed.iter().filter(|(t, _)| t.starts_with("[model]")).take(40) {
            println!("  {t}: {l}");
        }
    }
}

#[cfg(test)]
mod bench {
    /// A long reply with code renders once; later frames take it from the cache.
    #[test]
    fn code_is_highlighted_once() {
        let block = "```rust\nfn main() {\n    let v: Vec<u32> = (0..10).map(|x| x * 2).collect();\n    println!(\"{v:?}\");\n}\n```\n\n";
        let src = format!("# Title\n\n{}", block.repeat(200));
        let t0 = std::time::Instant::now();
        let a = super::render(&src, 100);
        let cold = t0.elapsed();
        let t1 = std::time::Instant::now();
        let b = super::render(&src, 100);
        let warm = t1.elapsed();
        assert_eq!(a.len(), b.len());
        eprintln!("1000 lines of code: cold {cold:?}, cached {warm:?}");
        assert!(warm < cold);
    }
}
