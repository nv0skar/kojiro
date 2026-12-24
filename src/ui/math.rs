//! TeX → SVG (latex-rust) as TextView plugins: `$…$` inline, `$$…$$` as a centred block.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};

use gpui_kit::{
    base::text::{InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node},
    *,
};
use latex_rust::{Color, Dim, MathFont, MathStyle, SvgOptions, layout, parse, render_svg_with_metrics};

/// Glyph colour (0xRRGGBB), kept in sync with the palette text colour by `apply_theme`.
pub static INK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0xe1e4ec);
/// The prose's font weight (`apply_theme`): STIX math strokes are thin, so formulas get a stroke
/// in the ink colour that brings them to the weight (and so the apparent colour) of the text.
pub static WEIGHT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(400);

static FONT: LazyLock<Option<MathFont>> = LazyLock::new(|| MathFont::stix_two_math().ok());

/// Rendered TeX: image plus width, height and ascent (top → baseline), all in em.
#[derive(Clone)]
struct Tex {
    img: Arc<Image>,
    w: f32,
    h: f32,
    ascent: f32,
}

/// Typeset formulas by (TeX, display, ink). Rows re-render on every frame while scrolling;
/// without this each frame re-typesets every visible formula and hands gpui a new image, which
/// it then rasterizes again. Cleared wholesale when it gets big (a theme change also misses).
/// Typeset formulas by (TeX, display, ink).
type Cache = HashMap<(String, bool, u32), Option<Tex>>;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

fn svg(tex: &str, display: bool) -> Option<Tex> {
    let ink = INK.load(std::sync::atomic::Ordering::Relaxed);
    let weight = WEIGHT.load(std::sync::atomic::Ordering::Relaxed);
    let key = (tex.to_string(), display, ink ^ (weight << 24));
    if let Some(t) = CACHE.lock().unwrap().get(&key) {
        return t.clone();
    }
    let t = typeset(tex, display, ink, weight);
    let mut cache = CACHE.lock().unwrap();
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(key, t.clone());
    t
}

fn typeset(tex: &str, display: bool, c: u32, weight: u32) -> Option<Tex> {
    let font = FONT.as_ref()?;
    let style = if display { MathStyle::Display } else { MathStyle::Text };
    let opts = SvgOptions { display, color: Color::rgb((c >> 16) as u8, (c >> 8) as u8, c as u8), ..SvgOptions::new() };
    let tree = layout(&parse(tex).ok()?, font, style).ok()?;
    let m = render_svg_with_metrics(&tree, font, &opts).ok()?;
    let em = |d: &Dim| f32::from_bits(d.to_ieee32_bits()) / 12.; // pt at a 12 pt em
    Some(Tex {
        w: em(&m.width_pt),
        h: em(&m.height_pt),
        ascent: em(&m.baseline_pt),
        img: Arc::new(Image::from_bytes(ImageFormat::Svg, embolden(m.svg, c, weight).into_bytes())),
    })
}

/// A stroke on every filled glyph: about 0.18 pt at regular weight (STIX is lighter than most
/// text faces), more as the prose gets heavier, none for thin text.
fn embolden(svg: String, c: u32, weight: u32) -> String {
    let w = (0.18 + (weight as f32 - 400.) / 300. * 0.25).clamp(0., 0.6);
    if w <= 0.01 {
        return svg;
    }
    let fill = format!("fill=\"#{c:06x}\"");
    svg.replace(&fill, &format!("{fill} stroke=\"#{c:06x}\" stroke-width=\"{w:.2}\" stroke-linejoin=\"round\""))
}

pub struct Inline;
pub struct Block;

impl MarkdownPlugin for Inline {
    fn name(&self) -> &str { "math-inline" }
    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::InlineMath(m) = node else { return None };
        Some(MarkdownNode::new("math-inline", ()).text(m.value.clone()))
    }
    fn render_inline(&self, node: &MarkdownNode, cx: &InlineRenderContext, _: &mut Window, _: &mut App) -> Option<InlineElement> {
        let t = svg(node.as_text(), false)?;
        let em = cx.font_size();
        Some(InlineElement::new(img(t.img).w(em * t.w).h(em * t.h)).with_baseline(em * t.ascent))
    }
}

impl MarkdownPlugin for Block {
    fn is_block(&self) -> bool { true }
    fn name(&self) -> &str { "math-block" }
    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Math(m) = node else { return None };
        Some(MarkdownNode::new("math-block", ()).text(m.value.clone()))
    }
    fn render(&self, node: &MarkdownNode, window: &mut Window, _: &mut App) -> impl IntoElement {
        let tex = node.as_text().to_string();
        let em = window.rem_size() * 1.2;
        div().w_full().flex().justify_center().py_2().child(match svg(&tex, true) {
            Some(t) => img(t.img).w(em * t.w).h(em * t.h).into_any_element(),
            None => div().font_family("monospace").child(tex).into_any_element(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A formula is typeset once: later frames get the same image (so gpui keeps its raster).
    #[::core::prelude::v1::test]
    fn formulas_are_typeset_once() {
        let tex = r"\sum_{i=1}^{n} \frac{x_i^2}{\sqrt{1+\varphi(i)}} = \int_0^1 f(t)\,dt";
        let t0 = std::time::Instant::now();
        let a = svg(tex, true).expect("typesets");
        let cold = t0.elapsed();
        let t1 = std::time::Instant::now();
        let b = svg(tex, true).unwrap();
        let warm = t1.elapsed();
        assert!(Arc::ptr_eq(&a.img, &b.img));
        println!("typeset {cold:?}, cached {warm:?}");
    }
}
