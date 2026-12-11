//! TeX → SVG (latex-rust) as TextView plugins: `$…$` inline, `$$…$$` as a centred block.

use std::sync::{Arc, LazyLock};

use gpui_kit::{
    base::text::{InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node},
    *,
};
use latex_rust::{Color, Dim, MathFont, MathStyle, SvgOptions, layout, parse, render_svg_with_metrics};

/// Glyph colour (0xRRGGBB), kept in sync with the palette text colour by `apply_theme`.
pub static INK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0xe1e4ec);

static FONT: LazyLock<Option<MathFont>> = LazyLock::new(|| MathFont::stix_two_math().ok());

/// Rendered TeX: image plus width, height and ascent (top → baseline), all in em.
struct Tex {
    img: Arc<Image>,
    w: f32,
    h: f32,
    ascent: f32,
}

fn svg(tex: &str, display: bool) -> Option<Tex> {
    let font = FONT.as_ref()?;
    let style = if display { MathStyle::Display } else { MathStyle::Text };
    let opts = SvgOptions { display, color: { let c = INK.load(std::sync::atomic::Ordering::Relaxed); Color::rgb((c >> 16) as u8, (c >> 8) as u8, c as u8) }, ..SvgOptions::new() };
    let tree = layout(&parse(tex).ok()?, font, style).ok()?;
    let m = render_svg_with_metrics(&tree, font, &opts).ok()?;
    let em = |d: &Dim| f32::from_bits(d.to_ieee32_bits()) / 12.; // pt at a 12 pt em
    Some(Tex {
        w: em(&m.width_pt),
        h: em(&m.height_pt),
        ascent: em(&m.baseline_pt),
        img: Arc::new(Image::from_bytes(ImageFormat::Svg, m.svg.into_bytes())),
    })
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
