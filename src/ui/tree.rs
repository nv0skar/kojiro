//! Conversation tree as a graph (gpui_universal's `views::tree`): each straight run of messages is
//! a card, forks fan out, and the branch on screen is drawn in the accent colour. Clicking a message
//! shows its branch.

use std::collections::HashSet;

use gpui_kit::{
    component::{ActiveTheme, h_flex, v_flex},
    *,
};
use gpui_universal::views::tree::{self, Node};
use uuid::Uuid;

use super::{Kojiro, plain};
use crate::store::{Msg, Role};

/// A message as a node of the graph.
struct N<'a>(&'a Msg);

impl Node for N<'_> {
    type Id = Uuid;
    fn id(&self) -> Uuid {
        self.0.id
    }
    fn parent(&self) -> Option<Uuid> {
        self.0.parent
    }
    fn label(&self) -> SharedString {
        plain(&self.0.text).into()
    }
    fn accent(&self) -> bool {
        self.0.role != Role::User
    }
}

pub fn panel(v: &Kojiro, cx: &mut Context<Kojiro>) -> impl IntoElement {
    let t = cx.theme().clone();
    let Some(chat) = v.chat() else {
        return v_flex().size_full().p_4().text_sm().text_color(t.colors.muted_foreground).child("No conversation yet.");
    };
    let path: HashSet<Uuid> = chat.thread().iter().map(|m| m.id).collect();
    let branches = chat.msgs.iter().filter(|m| chat.siblings(m).len() > 1).count();
    let nodes: Vec<N> = chat.msgs.iter().map(N).collect();
    let me = cx.entity().downgrade();
    let graph = tree::graph(&nodes, &path, chat.head, cx, move |id, _, cx| {
        me.update(cx, |v, cx| {
            let cur = v.cur.unwrap_or_default();
            v.update(cur, |c| c.head = Some(c.leaf(id)));
            v.rebuild(cx);
            // On a phone the tree is its own screen: go back to the chat, at the message.
            if v.form == super::form::Form::Phone {
                v.screen = super::form::Screen::Chat;
                if let Some(ix) = v.rows.iter().position(|r| r.msg.id == id) {
                    v.scroller.update(cx, |s, cx| s.scroll_to_item(ix, cx));
                }
            }
            cx.notify();
        })
        .ok();
    });
    v_flex()
        .size_full()
        .child(
            super::titlebar(h_flex().id("tree-strip").h(px(38.)).px_3().items_center().justify_between().text_size(px(11.)).text_color(t.colors.muted_foreground).window_control_area(WindowControlArea::Drag))
                .child("Conversation tree")
                .child(format!("{} msgs · {} branches", chat.msgs.len(), branches)),
        )
        .child(div().flex_1().min_h_0().child(graph))
}
