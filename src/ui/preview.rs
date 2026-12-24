//! Artifact preview: a native WKWebView (wry) embedded in a gpui pane.
//!
//! gpui's `Window` implements `HasWindowHandle`, so wry attaches the webview as a child of the
//! window's view. A canvas in the pane reports its laid-out bounds every frame and the webview is
//! pinned to them; when the pane isn't painted the webview is hidden. HTML and SVG render as-is,
//! Mermaid through mermaid.js.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{
    component::{ActiveTheme, Sizable, h_flex, v_flex, button::{Button, ButtonVariants}},
    *,
};

use super::{Kojiro, sf::sf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Html,
    Svg,
    Mermaid,
}

impl Kind {
    pub fn of(lang: &str) -> Option<Self> {
        match lang.to_ascii_lowercase().as_str() {
            "html" | "htm" => Some(Self::Html),
            "svg" | "xml" => Some(Self::Svg),
            "mermaid" | "mmd" => Some(Self::Mermaid),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Preview {
    /// Page currently requested, and the one the webview has loaded.
    pub html: Option<String>,
    loaded: Rc<RefCell<Option<String>>>,
    view: Rc<RefCell<Option<wry::WebView>>>,
    /// Painted this frame (else hidden at the end of the frame).
    shown: Rc<std::cell::Cell<bool>>,
}

pub(super) fn page(kind: Kind, code: &str, bg: &str, fg: &str) -> String {
    let body = match kind {
        Kind::Html => return code.to_string(),
        Kind::Svg => code.to_string(),
        Kind::Mermaid => format!(
            r#"<pre class="mermaid">{}</pre>
<script type="module">
  import mermaid from 'https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs';
  mermaid.initialize({{ startOnLoad: true, theme: 'dark', fontFamily: 'Helvetica Neue, Helvetica, Arial, sans-serif', htmlLabels: false, flowchart: {{ htmlLabels: false }} }});
</script>"#,
            code.replace('&', "&amp;").replace('<', "&lt;")
        ),
    };
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{{margin:0;height:100%;background:{bg};color:{fg};font:13px -apple-system,sans-serif}}
body{{display:flex;align-items:center;justify-content:center;padding:16px;box-sizing:border-box}}
svg{{max-width:100%;height:auto}}
</style></head><body>{body}</body></html>"#
    )
}

pub(super) fn css(c: Hsla) -> String {
    let c = c.to_rgb();
    format!("rgb({},{},{})", (c.r * 255.) as u8, (c.g * 255.) as u8, (c.b * 255.) as u8)
}

impl Kojiro {
    pub(super) fn open_preview(&mut self, kind: Kind, code: &str, cx: &mut Context<Self>) {
        let t = cx.theme();
        self.preview.html = Some(page(kind, code, &css(t.colors.background), &css(t.colors.foreground)));
        self.open_side(super::SideTab::Preview); // the preview lives in the right-hand pane…
        if self.form == super::form::Form::Phone {
            self.screen = super::form::Screen::Side; // …or its own screen on phones
        }
        cx.notify();
    }

    pub(super) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.preview.html = None;
        if let Some(v) = self.preview.view.borrow().as_ref() {
            v.set_visible(false).ok();
        }
        self.close_side(cx);
    }

    /// Start of frame: assume hidden until the pane paints.
    pub(super) fn preview_begin_frame(&self) {
        self.preview.shown.set(false);
    }

    /// End of frame: hide the native view if the pane wasn't painted.
    pub(super) fn preview_end_frame(&self) -> impl IntoElement {
        let (shown, view) = (self.preview.shown.clone(), self.preview.view.clone());
        canvas(|_, _, _| (), move |_, _, _, _| {
            if !shown.get() && let Some(v) = view.borrow().as_ref() {
                v.set_visible(false).ok();
            }
        })
        .absolute()
        .size_0()
    }

    pub(super) fn preview_pane(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let html = self.preview.html.clone()?;
        let t = cx.theme().clone();
        let (view, loaded, shown) = (self.preview.view.clone(), self.preview.loaded.clone(), self.preview.shown.clone());
        let body = canvas(|_, _, _| (), move |bounds, _, window, _| {
            shown.set(true);
            let rect = wry::Rect {
                position: wry::dpi::LogicalPosition::new(f32::from(bounds.origin.x) as f64, f32::from(bounds.origin.y) as f64).into(),
                size: wry::dpi::LogicalSize::new(f32::from(bounds.size.width) as f64, f32::from(bounds.size.height) as f64).into(),
            };
            let mut slot = view.borrow_mut();
            if slot.is_none() {
                match wry::WebViewBuilder::new().with_bounds(rect).with_html(html.clone()).build_as_child(&*window) {
                    Ok(v) => {
                        *slot = Some(v);
                        *loaded.borrow_mut() = Some(html.clone());
                    }
                    Err(e) => eprintln!("webview: {e}"),
                }
            }
            if let Some(v) = slot.as_ref() {
                if loaded.borrow().as_deref() != Some(html.as_str()) {
                    v.load_html(&html).ok();
                    *loaded.borrow_mut() = Some(html.clone());
                }
                v.set_bounds(rect).ok();
                v.set_visible(true).ok();
            }
        })
        .flex_1()
        .size_full();
        Some(
            v_flex()
                .size_full()
                .bg(t.colors.background)
                .child(
                    super::titlebar(h_flex().id("preview-strip").h(px(38.)).px_3().gap_2().items_center().text_size(px(11.)).text_color(t.colors.muted_foreground))
                        .child(div().flex_1().child("Preview"))
                        .child(Button::new("preview-close").ghost().with_size(px(24.)).icon(sf("xmark")).on_click(cx.listener(|v, _, _, cx| v.close_preview(cx)))),
                )
                .child(div().flex_1().min_h_0().border_t_1().border_color(t.colors.border).child(body))
                .into_any_element(),
        )
    }
}
