//! TUI colours: kojiro's own dark palette, or any Helix theme read as it is (`inherits` and
//! `[palette]` resolved), mapped onto the handful of slots the TUI paints with.

use std::{path::PathBuf, sync::RwLock};

use iocraft::Color;
use toml::{Table, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub bg: Color,
    pub surface: Color,
    pub selected: Color,
    pub border: Color,
    pub keycap: Color,
    pub fg: Color,
    pub muted: Color,
    pub dim: Color,
    pub accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub err: Color,
    /// Code.
    pub code: Color,
    pub heading: Color,
    pub link: Color,
    pub math: Color,
    /// Code colours, one per [`crate::highlight::SLOTS`] scope.
    pub syntax: [Color; 17],
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

/// GitHub dark high-contrast, as siyuan-sync.
pub const KOJIRO: Theme = Theme {
    bg: rgb(10, 12, 16),
    surface: rgb(21, 27, 35),
    selected: rgb(30, 42, 58),
    border: rgb(61, 68, 77),
    keycap: rgb(39, 46, 56),
    fg: rgb(240, 243, 246),
    muted: rgb(158, 167, 179),
    dim: rgb(122, 130, 142),
    accent: rgb(113, 183, 255),
    ok: rgb(38, 205, 77),
    warn: rgb(240, 183, 47),
    err: rgb(255, 106, 105),
    code: rgb(203, 158, 255),
    heading: rgb(113, 183, 255),
    link: rgb(113, 183, 255),
    math: rgb(255, 160, 210),
    // comment, string, keyword, function, type, number, escape, constant, variable.builtin,
    // parameter, member, attribute, tag, operator, punctuation, label, namespace.
    syntax: [
        rgb(158, 167, 179),
        rgb(173, 220, 255),
        rgb(255, 148, 146),
        rgb(219, 183, 255),
        rgb(255, 183, 87),
        rgb(145, 203, 255),
        rgb(114, 240, 136),
        rgb(145, 203, 255),
        rgb(255, 183, 87),
        rgb(240, 243, 246),
        rgb(145, 203, 255),
        rgb(219, 183, 255),
        rgb(114, 240, 136),
        rgb(255, 148, 146),
        rgb(209, 215, 224),
        rgb(255, 183, 87),
        rgb(255, 183, 87),
    ],
};

/// Claude Code's dark theme: its orange, white text, grey secondary text, its green, red, yellow
/// and periwinkle signals, on the terminal's own background.
pub const CLAUDE_CODE: Theme = Theme {
    bg: Color::Reset,
    surface: rgb(38, 38, 38),
    selected: rgb(55, 55, 55),
    border: rgb(136, 136, 136),
    keycap: rgb(55, 55, 55),
    fg: rgb(255, 255, 255),
    muted: rgb(153, 153, 153),
    dim: rgb(117, 117, 117),
    accent: rgb(215, 119, 87),
    ok: rgb(78, 186, 101),
    warn: rgb(255, 193, 7),
    err: rgb(255, 107, 128),
    code: rgb(177, 185, 249),
    heading: rgb(215, 119, 87),
    link: rgb(177, 185, 249),
    math: rgb(235, 159, 127),
    // comment, string, keyword, function, type, number, escape, constant, variable.builtin,
    // parameter, member, attribute, tag, operator, punctuation, label, namespace.
    syntax: [
        rgb(117, 117, 117),
        rgb(78, 186, 101),
        rgb(215, 119, 87),
        rgb(177, 185, 249),
        rgb(255, 193, 7),
        rgb(235, 159, 127),
        rgb(72, 150, 140),
        rgb(235, 159, 127),
        rgb(215, 119, 87),
        rgb(230, 230, 230),
        rgb(177, 185, 249),
        rgb(255, 193, 7),
        rgb(215, 119, 87),
        rgb(200, 200, 200),
        rgb(153, 153, 153),
        rgb(255, 193, 7),
        rgb(177, 185, 249),
    ],
};

static THEME: RwLock<Theme> = RwLock::new(KOJIRO);

/// The current theme (a copy: cheap, and no lock held while painting).
pub fn t() -> Theme {
    *THEME.read().unwrap()
}

/// Bumped by every [`set`]: renders cached under an older theme are stale.
pub static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn set(theme: Theme) {
    *THEME.write().unwrap() = theme;
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Where Helix keeps themes; later folders win (the user's own last).
fn folders() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut out: Vec<PathBuf> = std::env::var_os("HELIX_RUNTIME").map(PathBuf::from).into_iter().collect();
    out.extend(["/opt/homebrew/opt/helix/libexec/runtime", "/usr/local/opt/helix/libexec/runtime", "/usr/lib/helix/runtime", "/usr/share/helix/runtime"].map(PathBuf::from));
    out.push(home.join(".config/helix/runtime"));
    let mut out: Vec<PathBuf> = out.into_iter().map(|r| r.join("themes")).collect();
    out.push(home.join(".config/helix/themes"));
    out
}

/// `kojiro`, then every Helix theme found, by name.
pub fn names() -> Vec<String> {
    let mut names: Vec<String> = folders()
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".toml").map(String::from))
        .collect();
    names.sort();
    names.dedup();
    names.retain(|n| n != "kojiro" && n != "claude-code");
    names.insert(0, "claude-code".into());
    names.insert(0, "kojiro".into());
    names
}

fn file(name: &str) -> Option<PathBuf> {
    folders().into_iter().rev().map(|d| d.join(format!("{name}.toml"))).find(|p| p.exists())
}

/// A theme by name; unknown names and unreadable files are kojiro's.
pub fn load(name: &str) -> Theme {
    match name {
        "kojiro" => return KOJIRO,
        "claude-code" => return CLAUDE_CODE,
        _ => {}
    }
    table(name, 0).map_or(KOJIRO, |t| from_table(&t))
}

/// The theme's table with `inherits` applied: the parent's keys, then the child's (palettes merge).
fn table(name: &str, depth: usize) -> Option<Table> {
    let mut t: Table = std::fs::read_to_string(file(name)?).ok()?.parse().ok()?;
    let Some(parent) = t.remove("inherits").and_then(|v| v.as_str().map(String::from)) else { return Some(t) };
    let mut base = if depth < 4 { table(&parent, depth + 1).unwrap_or_default() } else { Table::new() };
    if let (Some(Value::Table(p)), Some(Value::Table(mine))) = (base.get_mut("palette"), t.remove("palette")) {
        p.extend(mine);
    }
    base.extend(t);
    Some(base)
}

pub fn from_table(t: &Table) -> Theme {
    let palette = t.get("palette").and_then(Value::as_table);
    // A scope's colour (`fg` or `bg`), falling back to its parents: `ui.text.focus` → `ui.text`.
    let get = |scope: &str, part: &str| -> Option<Color> {
        let mut s = scope;
        loop {
            let v = t.get(s);
            let name = match (v, part) {
                (Some(Value::String(c)), "fg") => Some(c.as_str()),
                (Some(Value::Table(st)), _) => st.get(part).and_then(Value::as_str),
                _ => None,
            };
            if let Some(c) = name.and_then(|n| color(n, palette)) {
                return Some(c);
            }
            s = &s[..s.rfind('.')?];
        }
    };
    let first = |opts: &[(&str, &str)], or: Color| opts.iter().find_map(|(s, p)| get(s, p)).unwrap_or(or);
    let accent = first(&[("function", "fg"), ("ui.cursor.match", "fg")], KOJIRO.accent);
    Theme {
        bg: first(&[("ui.background", "bg")], KOJIRO.bg),
        surface: first(&[("ui.statusline", "bg"), ("ui.menu", "bg")], KOJIRO.surface),
        selected: first(&[("ui.selection", "bg"), ("ui.cursorline.primary", "bg"), ("ui.menu.selected", "bg")], KOJIRO.selected),
        border: first(&[("ui.window", "fg"), ("ui.linenr", "fg"), ("comment", "fg")], KOJIRO.border),
        keycap: first(&[("ui.menu", "bg"), ("ui.popup", "bg"), ("ui.statusline", "bg")], KOJIRO.keycap),
        fg: first(&[("ui.text", "fg")], KOJIRO.fg),
        muted: first(&[("ui.text.inactive", "fg"), ("ui.statusline", "fg"), ("comment", "fg")], KOJIRO.muted),
        dim: first(&[("comment", "fg"), ("ui.linenr", "fg")], KOJIRO.dim),
        accent,
        ok: first(&[("diff.plus", "fg"), ("string", "fg")], KOJIRO.ok),
        warn: first(&[("warning", "fg")], KOJIRO.warn),
        err: first(&[("error", "fg"), ("diff.minus", "fg")], KOJIRO.err),
        code: first(&[("markup.raw", "fg"), ("constant", "fg")], KOJIRO.code),
        heading: first(&[("markup.heading", "fg")], accent),
        link: first(&[("markup.link.url", "fg"), ("markup.link", "fg")], accent),
        math: first(&[("keyword", "fg"), ("constant.numeric", "fg")], KOJIRO.math),
        syntax: std::array::from_fn(|i| get(crate::highlight::SLOTS[i], "fg").unwrap_or(KOJIRO.syntax[i])),
    }
}

/// `#rrggbb`, a palette name, or one of Helix's terminal colour names.
fn color(name: &str, palette: Option<&Table>) -> Option<Color> {
    if let Some(hex) = name.strip_prefix('#') {
        let n = u32::from_str_radix(hex.get(..6)?, 16).ok()?;
        return Some(rgb((n >> 16) as u8, (n >> 8) as u8, n as u8));
    }
    if let Some(v) = palette.and_then(|p| p.get(name)).and_then(Value::as_str)
        && v != name
    {
        return color(v, None);
    }
    Some(match name {
        "black" => Color::Black,
        "red" => Color::DarkRed,
        "green" => Color::DarkGreen,
        "yellow" => Color::DarkYellow,
        "blue" => Color::DarkBlue,
        "magenta" => Color::DarkMagenta,
        "cyan" => Color::DarkCyan,
        "gray" => Color::Grey,
        "light-red" => Color::Red,
        "light-green" => Color::Green,
        "light-yellow" => Color::Yellow,
        "light-blue" => Color::Blue,
        "light-magenta" => Color::Magenta,
        "light-cyan" => Color::Cyan,
        "light-gray" => Color::Grey,
        "white" => Color::White,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_palette_and_fallbacks() {
        let t: Table = r##"
            "ui.background" = { bg = "base" }
            "ui.text" = "text"
            "markup.heading" = { fg = "#ff0000", modifiers = ["bold"] }
            "function" = "light-blue"
            [palette]
            base = "#101010"
            text = "#eeeeee"
        "##
        .parse()
        .unwrap();
        let th = from_table(&t);
        assert_eq!(th.bg, rgb(16, 16, 16));
        assert_eq!(th.fg, rgb(238, 238, 238));
        assert_eq!(th.heading, rgb(255, 0, 0));
        assert_eq!((th.accent, th.link), (Color::Blue, Color::Blue)); // link falls back to the accent
        assert_eq!(th.warn, KOJIRO.warn); // not in the theme
    }

    /// Every installed Helix theme loads (inherits included) without panicking.
    #[test]
    fn installed_themes_load() {
        for n in names() {
            load(&n);
        }
    }
}
