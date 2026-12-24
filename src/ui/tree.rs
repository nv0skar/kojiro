//! Conversation tree as a graph, top-down like a mermaid flowchart: each straight run of messages
//! is a card (long runs show their ends), forks fan out with orthogonal connectors, and the branch
//! on screen is drawn in the accent colour. Clicking a message shows its branch.

use std::collections::{HashMap, HashSet};

use gpui_kit::{
    component::{ActiveTheme, h_flex, v_flex},
    prelude::FluentBuilder,
    *,
};
use uuid::Uuid;

use super::{Kojiro, plain};
use crate::store::{Chat, Msg, Role};

const W: f32 = 210.;
const HGAP: f32 = 18.;
const VGAP: f32 = 30.;
const ROW: f32 = 19.;
const PAD: f32 = 12.;
/// Runs longer than this show their first and last two messages.
const FULL: usize = 5;

/// A straight run of messages and the runs that fork from its end.
struct Seg<'a> {
    msgs: Vec<&'a Msg>,
    kids: Vec<usize>,
    /// Laid out: centre x (in slots), top y (px).
    x: f32,
    y: f32,
}

impl Seg<'_> {
    fn rows(&self) -> usize {
        self.msgs.len().min(FULL)
    }
    fn h(&self) -> f32 {
        self.rows() as f32 * ROW + 10.
    }
}

/// The runs of `chat`, laid out (index 0 is a virtual root when the chat starts with a fork).
fn layout(chat: &Chat) -> Vec<Seg<'_>> {
    let mut kids: HashMap<Option<Uuid>, Vec<&Msg>> = HashMap::new();
    for m in &chat.msgs {
        kids.entry(m.parent).or_default().push(m);
    }
    let mut segs: Vec<Seg> = vec![Seg { msgs: vec![], kids: vec![], x: 0., y: 0. }];
    // (segment to fill, its first message); a loop, not recursion, along a run.
    let mut todo: Vec<(usize, &Msg)> = vec![];
    for m in kids.get(&None).into_iter().flatten() {
        segs.push(Seg { msgs: vec![], kids: vec![], x: 0., y: 0. });
        let i = segs.len() - 1;
        segs[0].kids.push(i);
        todo.push((i, m));
    }
    while let Some((i, start)) = todo.pop() {
        let mut cur = start;
        loop {
            segs[i].msgs.push(cur);
            match kids.get(&Some(cur.id)).map(Vec::as_slice).unwrap_or_default() {
                [one] => cur = one,
                many => {
                    for m in many {
                        segs.push(Seg { msgs: vec![], kids: vec![], x: 0., y: 0. });
                        let j = segs.len() - 1;
                        segs[i].kids.push(j);
                        todo.push((j, m));
                    }
                    break;
                }
            }
        }
    }
    let mut next_slot = 0.;
    place(&mut segs, 0, -VGAP, &mut next_slot);
    segs
}

/// Leaves take consecutive slots; a parent sits over the middle of its children.
fn place(segs: &mut [Seg], i: usize, y: f32, slot: &mut f32) {
    segs[i].y = y;
    let below = y + if segs[i].msgs.is_empty() { 0. } else { segs[i].h() } + VGAP;
    let kids = segs[i].kids.clone();
    if kids.is_empty() {
        segs[i].x = *slot;
        *slot += 1.;
        return;
    }
    for &k in &kids {
        place(segs, k, below, slot);
    }
    segs[i].x = (segs[kids[0]].x + segs[*kids.last().unwrap()].x) / 2.;
}

pub fn panel(v: &Kojiro, cx: &mut Context<Kojiro>) -> impl IntoElement {
    let t = cx.theme().clone();
    let Some(chat) = v.chat() else {
        return v_flex().size_full().p_4().text_sm().text_color(t.colors.muted_foreground).child("No conversation yet.");
    };
    let path: HashSet<Uuid> = chat.thread().iter().map(|m| m.id).collect();
    let head = chat.head;
    let branches = chat.msgs.iter().filter(|m| chat.siblings(m).len() > 1).count();
    let segs = layout(chat);
    let cx_of = |s: &Seg| PAD + s.x * (W + HGAP) + W / 2.;
    let width = segs.iter().map(|s| cx_of(s) + W / 2. + PAD).fold(0., f32::max);
    let height = segs.iter().map(|s| s.y + s.h() + PAD).fold(0., f32::max);
    let on = |s: &Seg| s.msgs.first().is_some_and(|m| path.contains(&m.id));
    let line = |x: f32, y: f32, w: f32, h: f32, color: Hsla| div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h)).bg(color);
    let mut canvas = div().relative().w(px(width.max(W + 2. * PAD))).h(px(height));
    // Connectors: down from the parent, across its children, down into each child.
    for s in &segs {
        if s.kids.is_empty() {
            continue;
        }
        let from_y = if s.msgs.is_empty() { s.y + VGAP / 2. } else { s.y + s.h() };
        let mid = from_y + VGAP / 2.;
        let parent_on = s.msgs.is_empty() || on(s);
        if !s.msgs.is_empty() {
            canvas = canvas.child(line(cx_of(s) - 0.75, from_y, 1.5, VGAP / 2., if parent_on { t.colors.primary } else { t.colors.border }));
        }
        let xs: Vec<f32> = s.kids.iter().map(|&k| cx_of(&segs[k])).collect();
        let (lo, hi) = (xs.iter().cloned().fold(f32::MAX, f32::min).min(cx_of(s)), xs.iter().cloned().fold(f32::MIN, f32::max).max(cx_of(s)));
        if s.kids.len() > 1 {
            canvas = canvas.child(line(lo, mid - 0.75, hi - lo, 1.5, t.colors.border));
        }
        for &k in &s.kids {
            let c = &segs[k];
            let color = if parent_on && on(c) { t.colors.primary } else { t.colors.border };
            canvas = canvas.child(line(cx_of(c) - 0.75, mid, 1.5, c.y - mid, color));
            // The fork's arrowhead.
            canvas = canvas.child(div().absolute().left(px(cx_of(c) - 3.5)).top(px(c.y - 5.)).size(px(7.)).rounded_full().bg(color));
        }
    }
    let me = cx.entity().downgrade();
    for (si, s) in segs.iter().enumerate() {
        if s.msgs.is_empty() {
            continue;
        }
        let active = on(s);
        let n = s.msgs.len();
        let shown: Vec<Option<&Msg>> = if n <= FULL { s.msgs.iter().map(|m| Some(*m)).collect() } else { vec![Some(s.msgs[0]), Some(s.msgs[1]), None, Some(s.msgs[n - 2]), Some(s.msgs[n - 1])] };
        let card = v_flex()
            .absolute()
            .left(px(cx_of(s) - W / 2.))
            .top(px(s.y))
            .w(px(W))
            .h(px(s.h()))
            .py(px(5.))
            .px_1()
            .rounded_lg()
            .border_1()
            .border_color(if active { t.colors.primary.opacity(0.7) } else { t.colors.border })
            .bg(if active { t.colors.primary.opacity(0.06) } else { t.colors.background })
            .text_size(px(11.5))
            .children(shown.into_iter().enumerate().map(|(ri, m)| {
                let Some(m) = m else {
                    return h_flex().id(("more", si * 8 + ri)).h(px(ROW)).px_1().text_color(t.colors.muted_foreground).child(format!("⋯ {} more", n - 4)).into_any_element();
                };
                let (id, user) = (m.id, m.role == Role::User);
                let dot = if user { t.colors.muted_foreground } else { t.colors.primary };
                let lit = path.contains(&id);
                let me = me.clone();
                h_flex()
                    .id(SharedString::from(format!("node-{id}")))
                    .h(px(ROW))
                    .px_1()
                    .gap_1p5()
                    .items_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(Some(id) == head, |d| d.bg(t.colors.muted))
                    .hover(|d| d.bg(t.colors.muted))
                    .text_color(if lit { t.colors.foreground } else { t.colors.muted_foreground })
                    .child(div().size(px(6.)).flex_none().rounded_full().when(lit, |d| d.bg(dot)).border_1().border_color(dot))
                    .child(div().flex_1().min_w_0().truncate().child(Some(plain(&m.text)).filter(|p| !p.is_empty()).unwrap_or_else(|| "(empty)".into())))
                    .on_click(move |_, _, cx| {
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
                    })
                    .into_any_element()
            }));
        canvas = canvas.child(card);
    }
    v_flex()
        .size_full()
        .child(
            super::titlebar(h_flex().id("tree-strip").h(px(38.)).px_3().items_center().justify_between().text_size(px(11.)).text_color(t.colors.muted_foreground).window_control_area(WindowControlArea::Drag))
                .child("Conversation tree")
                .child(format!("{} msgs · {} branches", chat.msgs.len(), branches)),
        )
        .child(div().id("tree-graph").flex_1().min_h_0().overflow_scroll().child(canvas))
}

#[cfg(test)]
mod tests {
    use super::{Chat, Role, layout};

    #[test]
    fn forks_become_side_by_side_runs() {
        let mut c = Chat::new();
        let u = c.push(None, Role::User, "q".into(), vec![], None);
        let a1 = c.push(Some(u), Role::Assistant, "a1".into(), vec![], None);
        c.push(Some(u), Role::Assistant, "a2".into(), vec![], None);
        c.push(Some(a1), Role::User, "q2".into(), vec![], None);
        let segs = layout(&c);
        // Root, the run [q], and its two branches [a1, q2] and [a2] side by side.
        assert_eq!(segs.len(), 4);
        let run = &segs[segs[0].kids[0]];
        assert_eq!(run.msgs.len(), 1);
        let (l, r) = (&segs[run.kids[0]], &segs[run.kids[1]]);
        assert_eq!(l.y, r.y);
        assert_ne!(l.x, r.x);
        assert_eq!(run.x, (l.x + r.x) / 2.);
    }
}
