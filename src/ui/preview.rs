//! Artifact preview: gpui_universal's webview pane (wry) in the side pane, or its own screen on
//! phones. HTML and SVG render as-is, Mermaid through mermaid.js.

use gpui_kit::{
    component::{ActiveTheme, Sizable, h_flex, v_flex, button::{Button, ButtonVariants}},
    *,
};
pub use gpui_universal::webview::{Kind, Pane as Preview};

use super::{Kojiro, sf::sf};

impl Kojiro {
    pub(super) fn open_preview(&mut self, kind: Kind, code: &str, cx: &mut Context<Self>) {
        self.preview.show(kind, code, cx);
        self.open_side(super::SideTab::Preview); // the preview lives in the right-hand pane…
        if self.form == super::form::Form::Phone {
            self.screen = super::form::Screen::Side; // …or its own screen on phones
        }
        cx.notify();
    }

    pub(super) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.preview.close();
        self.close_side(cx);
    }

    /// Start of frame: assume hidden until the pane paints.
    pub(super) fn preview_begin_frame(&self) {
        self.preview.begin_frame();
    }

    /// End of frame: hide the native view if the pane wasn't painted.
    pub(super) fn preview_end_frame(&self) -> impl IntoElement {
        self.preview.end_frame()
    }

    pub(super) fn preview_pane(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let body = self.preview.element()?;
        let t = cx.theme().clone();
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
