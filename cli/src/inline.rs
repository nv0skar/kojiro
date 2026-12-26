//! Images in the terminal for line-oriented output (`kojiro show`): display formulas typeset and
//! drawn, image attachments shown, through the inline-image protocol iTerm2 started (OSC 1337),
//! which WezTerm, iTerm2, Warp, VS Code's and Konsole's terminals read. The full-screen TUI keeps
//! Unicode math: its frames redraw every cell, which would race images placed beside them.

use std::io::IsTerminal as _;

use base64::Engine as _;
use latex_rust::{Color, MathFont, MathStyle, SvgOptions, layout, parse, render_svg_with_metrics};

/// Whether stdout is a terminal that draws inline images (`KOJIRO_INLINE_IMAGES=0` turns it off,
/// `=1` forces it for a terminal not recognised here).
pub fn supported() -> bool {
    match std::env::var("KOJIRO_INLINE_IMAGES").as_deref() {
        Ok("0") => return false,
        Ok("1") => return std::io::stdout().is_terminal(),
        _ => {}
    }
    let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
    std::io::stdout().is_terminal()
        && (matches!(program.as_str(), "WezTerm" | "iTerm.app" | "WarpTerminal" | "vscode") || std::env::var("LC_TERMINAL").is_ok_and(|t| t == "iTerm2") || std::env::var_os("KONSOLE_VERSION").is_some())
}

/// The escape that draws `png` at the cursor, `rows` text lines tall at most.
pub fn image(png: &[u8], rows: u32) -> String {
    format!("\x1b]1337;File=inline=1;size={};height={rows};preserveAspectRatio=1:{}\x07", png.len(), base64::engine::general_purpose::STANDARD.encode(png))
}

/// A display formula as a PNG: typeset in STIX Two Math, light ink on transparent, at a size that
/// reads beside terminal text.
pub fn formula(tex: &str) -> Option<Vec<u8>> {
    let font = MathFont::stix_two_math().ok()?;
    let opts = SvgOptions { display: true, color: Color::rgb(0xec, 0xee, 0xf2), ..SvgOptions::new() };
    let tree = layout(&parse(tex).ok()?, &font, MathStyle::Display).ok()?;
    let m = render_svg_with_metrics(&tree, &font, &opts).ok()?;
    // The same stroke the app gives formulas, so they match the weight of the text.
    let svg = m.svg.replace("fill=\"#eceef2\"", "fill=\"#eceef2\" stroke=\"#eceef2\" stroke-width=\"0.18\" stroke-linejoin=\"round\"");
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
    let scale = 4.0;
    let size = tree.size();
    let (w, h) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
    let mut pix = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1))?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pix.as_mut());
    pix.encode_png().ok()
}

/// Markdown with its display formulas drawn and its local images shown below their lines.
pub fn render(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut rest = md;
    while let Some(start) = rest.find("$$") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("$$") else { break };
        out += &images_in(&rest[..start]);
        let tex = after[..end].trim();
        let rows = (tex.matches("\\\\").count() as u32 + 1) * 2 + if tex.contains("\\frac") || tex.contains("\\sum") || tex.contains("\\int") { 1 } else { 0 };
        match formula(tex) {
            Some(png) => out += &format!("\n{}\n", image(&png, rows.min(12))),
            None => out += &format!("$${tex}$$"),
        }
        rest = &after[end + 2..];
    }
    out += &images_in(rest);
    out
}

/// Each line holding `![…](path)` of an image file that exists, followed by the image.
fn images_in(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        out += line;
        let Some(path) = line.split("](").nth(1).and_then(|r| r.split(')').next()).filter(|_| line.contains("![")) else { continue };
        let path = path.trim_start_matches("file://");
        let is_image = ["png", "jpg", "jpeg", "gif", "webp"].iter().any(|e| path.to_lowercase().ends_with(e));
        if is_image && let Ok(bytes) = std::fs::read(path) {
            out += &format!("{}\n", image(&bytes, 12));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn formulas_become_images() {
        let png = super::formula(r"\int_0^1 x^2\,dx = \frac{1}{3}").expect("typesets");
        assert_eq!(&png[1..4], b"PNG");
        let out = super::render("before\n$$a^2+b^2=c^2$$\nafter");
        assert!(out.starts_with("before\n") && out.contains("\x1b]1337;File=inline=1;") && out.trim_end().ends_with("after") && !out.contains("$$"));
    }
}
