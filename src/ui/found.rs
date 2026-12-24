//! Review pane for conversations found by the Claude Code / octomind scan: preview each one,
//! import individually or all at once. Already-imported ones are patched in the background.

use gpui_kit::{
    component::{ActiveTheme, Sizable, h_flex, v_flex, button::{Button, ButtonVariants}, text::{TextView, TextViewState}},
    *,
};
use uuid::Uuid;

use super::{Kojiro, form, sf::sf, tex};

impl Kojiro {
    pub(super) fn review_found(&mut self, cx: &mut Context<Self>) {
        self.reviewing = true;
        self.open_side(super::SideTab::Found);
        if self.form == form::Form::Phone {
            self.screen = form::Screen::Side;
        }
        cx.notify();
    }

    pub(super) fn preview_found(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(c) = self.found.as_ref().and_then(|(f, _)| f.iter().find(|c| c.id == id)) else { return };
        let mut md = format!("### {}\n", c.title);
        for m in c.thread() {
            md += if m.role == crate::store::Role::User { "\n---\n\n**You**\n\n" } else { "\n**Assistant**\n\n" };
            md += m.text.trim();
            md += "\n";
            if md.len() > 60_000 {
                md += "\n\n*…truncated preview; the import has everything.*";
                break;
            }
        }
        self.found_preview = Some((id, cx.new(|cx| TextViewState::markdown(&tex(&md), cx))));
        cx.notify();
    }

    fn import_one(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some((list, _)) = &mut self.found else { return };
        let Some(i) = list.iter().position(|c| c.id == id) else { return };
        let c = list.remove(i);
        let done = list.is_empty();
        if done {
            self.found = None;
            self.reviewing = false;
        }
        if self.found_preview.as_ref().is_some_and(|(p, _)| *p == id) {
            self.found_preview = None;
        }
        let title = c.title.clone();
        super::tell(kojiro_commons::proto::Req::Import(vec![c.id]));
        self.flash(format!("Imported “{title}”"), cx);
        if done {
            self.close_side(cx);
        }
    }

    pub(super) fn found_pane(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.reviewing {
            return None;
        }
        let (list, _) = self.found.as_ref()?;
        let t = cx.theme().clone();
        let header = super::titlebar(h_flex().id("found-strip").h(px(38.)).px_3().gap_2().items_center().text_size(px(11.)).text_color(t.colors.muted_foreground))
            .child(div().flex_1().child(format!("Found · {}", list.len())))
            .child(Button::new("found-all").small().ghost().label("Import all").on_click(cx.listener(|v, _, _, cx| { v.reviewing = false; v.import_found(cx); v.close_side(cx) })))
            .child(Button::new("found-close").ghost().with_size(px(22.)).icon(sf("xmark")).on_click(cx.listener(|v, _, _, cx| { v.reviewing = false; v.found_preview = None; v.close_side(cx) })));
        let body = if let Some((id, view)) = &self.found_preview {
            let id = *id;
            v_flex().flex_1().min_h_0()
                .child(h_flex().px_2().py_1().gap_1().border_t_1().border_color(t.colors.border)
                    .child(Button::new("found-back").ghost().with_size(px(22.)).icon(sf("chevron.left")).on_click(cx.listener(|v, _, _, cx| { v.found_preview = None; cx.notify() })))
                    .child(div().flex_1())
                    .child(Button::new("found-imp1").small().primary().label("Import").on_click(cx.listener(move |v, _, _, cx| v.import_one(id, cx)))))
                .child(div().id("found-prev").flex_1().min_h_0().overflow_y_scroll().p_3().text_size(px(13.)).child(TextView::new(view).selectable(true)))
                .into_any_element()
        } else {
            let rows = list.iter().map(|c| {
                let id = c.id;
                h_flex().id(SharedString::from(format!("f-{id}"))).px_3().py_1p5().gap_2().items_center().cursor_pointer()
                    .hover(|s| s.bg(t.colors.sidebar_accent.opacity(0.5)))
                    .on_click(cx.listener(move |v, _, _, cx| v.preview_found(id, cx)))
                    .child(v_flex().flex_1().min_w_0()
                        .child(div().truncate().text_size(px(12.5)).child(c.title.clone()))
                        .child(div().text_size(px(10.5)).text_color(t.colors.muted_foreground)
                            .child(format!("{} · {} messages", c.folder.clone().unwrap_or_default(), c.msgs.len()))))
                    .child(Button::new(SharedString::from(format!("fi-{id}"))).ghost().with_size(px(22.)).icon(sf("tray.and.arrow.down")).tooltip("Import")
                        .on_click(cx.listener(move |v, _, _, cx| { cx.stop_propagation(); v.import_one(id, cx) })))
            });
            div().id("found-list").flex_1().min_h_0().overflow_y_scroll().border_t_1().border_color(t.colors.border).children(rows).into_any_element()
        };
        Some(v_flex().size_full().child(header).child(body).into_any_element())
    }
}
