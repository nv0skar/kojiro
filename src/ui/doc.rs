//! The document pane: a cited page (`kojiro://doc/<id>/<page>` links in replies), rendered with
//! hayro beside the text kojiro read from it.

use std::sync::Arc;

use gpui_kit::{
    component::{ActiveTheme, Sizable, button::{Button, ButtonVariants}, h_flex, text::{TextView, TextViewState}, v_flex},
    *,
};
use kojiro_commons::proto::{Req, Resp};
use uuid::Uuid;

use super::{Kojiro, RT, SideTab, ask, sf::sf};

pub(super) struct DocView {
    path: String,
    page: usize,
    text: Entity<TextViewState>,
    /// The rendered page, and its width / height (the PNG is at screen density: sized by ratio).
    image: Option<(Arc<Image>, f32)>,
}

/// Message links: `kojiro://doc/<id>/<page>` opens the document pane, anything else the browser.
pub(super) fn on_link(me: WeakEntity<Kojiro>) -> impl Fn(&SharedString, &ClickEvent, &mut Window, &mut App) + Send + Sync + 'static {
    move |url, _, _, cx| match kojiro_commons::store::Ref::links(url).pop() {
        Some((kind, id, _)) if kind == "chat" => drop(me.update(cx, |v, cx| {
            v.open(Some(id), cx);
            cx.notify()
        })),
        Some((_, doc, page)) => drop(me.update(cx, |v, cx| v.open_doc(doc, page.max(1), cx))),
        None => cx.open_url(url),
    }
}

impl Kojiro {
    pub(super) fn open_doc(&mut self, doc: Uuid, page: usize, cx: &mut Context<Self>) {
        let Some(Resp::Text(path)) = ask(Req::DocPath(doc)) else { return self.flash("That document isn't indexed anymore".into(), cx) };
        let text = match ask(Req::Page { doc, page }) {
            Some(Resp::Text(t)) => t,
            _ => String::new(),
        };
        let text = cx.new(|cx| TextViewState::markdown(&super::tex(&text), cx));
        self.doc_view = Some(DocView { path: path.clone(), page, text, image: None });
        self.open_side(SideTab::Doc);
        if path.to_lowercase().ends_with(".pdf") {
            // Rendering a page takes a moment: off the UI thread.
            let job = RT.spawn_blocking(move || {
                let bytes = std::fs::read(&path)?;
                kojiro_commons::docs::render(Arc::new(bytes), page, 2.0)
            });
            cx.spawn(async move |this, cx| {
                if let Ok(Ok(png)) = job.await {
                    this.update(cx, |v, cx| {
                        if let Some(d) = v.doc_view.as_mut().filter(|d| d.page == page) {
                            // PNG header: width and height, big-endian, at bytes 16..24.
                            let dim = |i: usize| png.get(i..i + 4).map_or(1., |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f32);
                            let ratio = dim(16) / dim(20).max(1.);
                            d.image = Some((Arc::new(Image::from_bytes(ImageFormat::Png, png)), ratio));
                            cx.notify();
                        }
                    })
                    .ok();
                }
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn doc_pane(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.doc_view.as_ref()?;
        let t = cx.theme().clone();
        let name = std::path::Path::new(&d.path).file_name().map_or(d.path.clone(), |n| n.to_string_lossy().into_owned());
        let path = d.path.clone();
        let header = super::titlebar(h_flex().id("doc-strip").h(px(38.)).px_3().gap_2().items_center().text_size(px(11.)).text_color(t.colors.muted_foreground))
            .child(div().flex_1().truncate().child(format!("{name} · p.{}", d.page)))
            .child(Button::new("doc-open").small().ghost().label("Open").tooltip("Open in the system viewer").on_click(move |_, _, cx| cx.open_with_system(std::path::Path::new(&path))))
            .child(Button::new("doc-close").ghost().with_size(px(22.)).icon(sf("xmark")).on_click(cx.listener(|v, _, _, cx| {
                v.doc_view = None;
                v.close_side(cx);
            })));
        Some(
            v_flex()
                .size_full()
                .child(header)
                .child(
                    div().id("doc-body").flex_1().min_h_0().overflow_y_scroll().p_3().gap_3().flex().flex_col()
                        .children(d.image.clone().map(|(img, ratio)| div().w_full().flex_none().rounded_md().overflow_hidden().border_1().border_color(t.colors.border).child(
                            // The box carries the page's proportions; the image fills it (left to
                            // itself it would size by pixels, not points).
                            div().w_full().aspect_ratio(ratio).child(gpui_kit::img(img).size_full().object_fit(ObjectFit::Contain)),
                        )))
                        .child(div().text_size(px(13.)).child(TextView::new(&d.text).selectable(true).plugin(super::math::Inline).plugin(super::math::Block))),
                )
                .into_any_element(),
        )
    }
}
