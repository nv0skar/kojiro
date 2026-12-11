//! Conversation tree: every branch of the current chat as a compact graph. Linear runs stay flat;
//! indentation only happens at a fork, so a long chat with two edits is three columns, not fifty.

use std::collections::{HashMap, HashSet};

use gpui_kit::{
    component::{ActiveTheme, h_flex, v_flex},
    *,
};
use gpui_kit::prelude::FluentBuilder;
use uuid::Uuid;

use super::{Kojiro, plain};
use crate::store::{Chat, Msg, Role};

struct Node<'a> {
    msg: &'a Msg,
    depth: usize,
    /// First message of a branch (its parent has siblings for it).
    fork: bool,
}

fn layout<'a>(chat: &'a Chat) -> Vec<Node<'a>> {
    let mut kids: HashMap<Option<Uuid>, Vec<&'a Msg>> = HashMap::new();
    for m in &chat.msgs {
        kids.entry(m.parent).or_default().push(m);
    }
    let mut out = vec![];
    // Explicit stack instead of recursion: chats can be thousands of turns deep.
    let mut stack: Vec<(&'a Msg, usize, bool)> = vec![];
    let push_children = |stack: &mut Vec<(&'a Msg, usize, bool)>, parent: Option<Uuid>, depth: usize| {
        let c = kids.get(&parent).map(Vec::as_slice).unwrap_or_default();
        let branch = c.len() > 1;
        for m in c.iter().rev() {
            stack.push((m, if branch { depth + 1 } else { depth }, branch));
        }
    };
    push_children(&mut stack, None, 0);
    while let Some((msg, depth, fork)) = stack.pop() {
        out.push(Node { msg, depth, fork });
        push_children(&mut stack, Some(msg.id), depth);
    }
    out
}

pub fn panel(v: &Kojiro, cx: &mut Context<Kojiro>) -> impl IntoElement {
    let t = cx.theme().clone();
    let Some(chat) = v.chat() else {
        return v_flex().size_full().p_4().text_sm().text_color(t.colors.muted_foreground).child("No conversation yet.");
    };
    let path: HashSet<Uuid> = chat.thread().iter().map(|m| m.id).collect();
    let branches = chat.msgs.iter().filter(|m| chat.siblings(m).len() > 1).count();
    let rows = layout(chat).into_iter().map(|n| {
        let (id, on) = (n.msg.id, path.contains(&n.msg.id));
        let head = chat.head == Some(id);
        let dot = match n.msg.role {
            Role::User => t.colors.muted_foreground,
            Role::Assistant => t.colors.primary,
        };
        h_flex()
            .id(SharedString::from(format!("node-{id}")))
            .w_full()
            .gap_2()
            .pl(px(8. + 14. * n.depth as f32))
            .pr_2()
            .py_1()
            .rounded_md()
            .text_xs()
            .cursor_pointer()
            .when(n.fork, |d| d.mt_1())
            .text_color(if on { t.colors.foreground } else { t.colors.muted_foreground })
            .when(head, |d| d.bg(t.colors.muted))
            .hover(|s| s.bg(t.colors.sidebar_accent))
            .child(div().size(px(7.)).flex_none().rounded_full().when(on, |d| d.bg(dot)).border_1().border_color(dot))
            .child(div().flex_1().truncate().child(plain(&n.msg.text)))
            .on_click(cx.listener(move |v, _, _, cx| {
                let cur = v.cur.unwrap_or_default();
                v.update(cur, |c| c.head = Some(c.leaf(id)));
                v.rebuild(cx);
            }))
    });
    v_flex()
        .size_full()
        .child(
            super::titlebar(h_flex().id("tree-strip").h(px(38.)).px_3().items_center().justify_between().text_size(px(11.)).text_color(t.colors.muted_foreground).window_control_area(WindowControlArea::Drag))
                .child("Conversation tree")
                .child(format!("{} msgs · {} branches", chat.msgs.len(), branches)),
        )
        .child(div().id("tree-scroll").flex_1().min_h_0().overflow_y_scroll().px_1().pb_2().children(rows))
}
