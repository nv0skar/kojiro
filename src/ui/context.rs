//! Context breakdown: what the next request will carry, in a floating panel you can drag around.
//! The panel is its own entity so dragging repaints only the panel; numbers are recomputed when the
//! thread changes, not per frame. Token counts are estimates (≈ chars / 4, flat cost per image).

use crate::ui::sf::sf;
use gpui_kit::{
    component::{ActiveTheme, Icon, Sizable, h_flex, v_flex},
    prelude::FluentBuilder,
    *,
};

use super::Kojiro;
use crate::store::Role;

const IMAGE_TOKENS: usize = 765;

fn est(chars: usize) -> usize {
    chars.div_ceil(4)
}

pub fn fmt(n: usize) -> String {
    if n >= 1000 { format!("{:.1}k", n as f32 / 1000.) } else { n.to_string() }
}

/// What the agent itself reports about the session's context window.
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub used: u64,
    pub size: u64,
    pub cost: Option<(f64, String)>,
    /// The last turn's tokens, and the sum over the turns seen this session.
    pub turn: Option<crate::llm::Tokens>,
    pub total: crate::llm::Tokens,
    pub turns: usize,
}

#[derive(Clone, PartialEq)]
pub struct Part {
    pub label: &'static str,
    pub tokens: usize,
    pub count: Option<usize>,
}

impl Kojiro {
    /// What the next request carries: system prompt, current branch, quotes, attachments, draft.
    pub(super) fn breakdown(&self, cx: &App) -> Vec<Part> {
        let thread = self.chat().map(|c| c.thread()).unwrap_or_default();
        let by = |role: Role| thread.iter().filter(move |m| m.role == role);
        let quotes: usize = thread.iter().filter_map(|m| m.reply_to.and_then(|r| self.chat()?.get(r)).map(|q| q.text.len())).sum();
        let files: Vec<&crate::store::Attachment> = thread.iter().flat_map(|m| m.files.iter()).chain(self.files.iter()).collect();
        let (imgs, docs): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| f.is_image());
        let doc_chars: usize = docs.iter().map(|f| std::fs::metadata(&f.path).map_or(0, |m| m.len() as usize)).sum();
        vec![
            Part { label: "System prompt", tokens: est(self.set.system_prompt.len()), count: None },
            Part { label: "Your messages", tokens: est(by(Role::User).map(|m| m.text.len()).sum()), count: Some(by(Role::User).count()) },
            Part { label: "Assistant", tokens: est(by(Role::Assistant).map(|m| m.text.len()).sum()), count: Some(by(Role::Assistant).count()) },
            Part { label: "Quoted replies", tokens: est(quotes), count: None },
            Part { label: "Documents", tokens: est(doc_chars), count: Some(docs.len()) },
            Part { label: "Images", tokens: imgs.len() * IMAGE_TOKENS, count: Some(imgs.len()) },
            Part { label: "Draft", tokens: est(self.input.read(cx).value().len()), count: None },
        ]
    }

    /// Recompute the cached breakdown (thread change, attachment, panel open).
    pub(super) fn refresh_context(&mut self, cx: &mut Context<Self>) {
        let parts = self.breakdown(cx);
        let usage = self.cur.and_then(|c| self.usage.get(&c)).cloned();
        self.ctx_total = usage.as_ref().map_or_else(|| parts.iter().map(|p| p.tokens).sum(), |u| u.used as usize);
        if let Some(p) = &self.ctx {
            let mcp = self.set.mcp_servers.len();
            p.update(cx, |v, cx| {
                if v.parts != parts || v.mcp != mcp || v.usage != usage {
                    (v.parts, v.mcp, v.usage) = (parts, mcp, usage);
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn toggle_context(&mut self, cx: &mut Context<Self>) {
        if self.ctx.take().is_none() {
            let app = cx.entity().downgrade();
            self.ctx = Some(cx.new(|_| CtxView { app, parts: vec![], usage: None, mcp: 0, pos: point(px(460.), px(90.)), drag: None }));
            self.refresh_context(cx);
        }
        cx.notify();
    }
}

pub struct CtxView {
    app: WeakEntity<Kojiro>,
    parts: Vec<Part>,
    usage: Option<Usage>,
    mcp: usize,
    pos: Point<Pixels>,
    /// Pointer offset from the panel origin while dragging.
    drag: Option<Point<Pixels>>,
}

impl Render for CtxView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        // With agent-reported usage, whatever the conversation estimate doesn't explain is the
        // agent's own context (system prompt, tool schemas, memory files): an explicit row.
        let mut parts = self.parts.clone();
        if let Some(u) = &self.usage {
            let est: usize = parts.iter().map(|p| p.tokens).sum();
            parts.insert(0, Part { label: "Agent overhead", tokens: (u.used as usize).saturating_sub(est), count: None });
        }
        let total = parts.iter().map(|p| p.tokens).sum::<usize>();
        let palette = [t.colors.muted_foreground, t.colors.primary, t.colors.foreground.opacity(0.7), t.colors.primary.opacity(0.5), t.colors.sidebar_accent, t.colors.selection, t.colors.border];
        let bar = h_flex().h(px(6.)).w_full().rounded_full().overflow_hidden().bg(t.colors.background).children(
            parts.iter().zip(palette).filter(|(p, _)| p.tokens > 0).map(|(p, c)| div().h_full().w(relative(p.tokens as f32 / total.max(1) as f32)).bg(c)),
        );
        let window = self.usage.as_ref().map(|u| {
            let pct = u.used as f32 / u.size.max(1) as f32;
            let hot = if pct > 0.8 { t.colors.danger } else if pct > 0.6 { t.colors.warning } else { t.colors.primary };
            v_flex().gap_1()
                .child(h_flex().text_size(px(12.))
                    .child(div().flex_1().child("Context window"))
                    .child(div().font_family(t.mono_font_family.clone()).child(format!("{} / {} · {:.0}%", fmt(u.used as usize), fmt(u.size as usize), pct * 100.))))
                .child(div().h(px(6.)).w_full().rounded_full().overflow_hidden().bg(t.colors.background)
                    .child(div().h_full().w(relative(pct.min(1.))).bg(hot)))
                .children(u.cost.as_ref().map(|(a, cur)| h_flex().text_size(px(12.)).text_color(t.colors.muted_foreground)
                    .child(div().flex_1().child("Session cost"))
                    .child(div().font_family(t.mono_font_family.clone()).child(format!("{a:.2} {cur}")))))
                .children(u.turn.map(|k| {
                    // Tokens: the last turn and this session's turns, with the prompt cache's share.
                    let line = |label: &'static str, a: u64, b: u64| h_flex().text_size(px(11.5)).text_color(t.colors.muted_foreground)
                        .child(div().flex_1().child(label))
                        .child(div().w(px(64.)).text_right().font_family(t.mono_font_family.clone()).child(fmt(a as usize)))
                        .child(div().w(px(64.)).text_right().font_family(t.mono_font_family.clone()).child(fmt(b as usize)));
                    let s = u.total;
                    let hit = |k: &crate::llm::Tokens| format!("{:.0}%", k.hit_rate() * 100.);
                    v_flex().pt_1().gap_0p5()
                        .child(h_flex().text_size(px(10.5)).text_color(t.colors.muted_foreground)
                            .child(div().flex_1().child("Tokens"))
                            .child(div().w(px(64.)).text_right().child("last turn"))
                            .child(div().w(px(64.)).text_right().child(format!("{} turns", u.turns))))
                        .child(h_flex().text_size(px(12.))
                            .child(div().flex_1().child("Cache hits"))
                            .child(div().w(px(64.)).text_right().font_family(t.mono_font_family.clone()).text_color(t.colors.success).child(hit(&k)))
                            .child(div().w(px(64.)).text_right().font_family(t.mono_font_family.clone()).text_color(t.colors.success).child(hit(&s))))
                        .child(line("Cache read", k.cache_read, s.cache_read))
                        .child(line("Cache write", k.cache_write, s.cache_write))
                        .child(line("Fresh input", k.input, s.input))
                        .child(line("Output", k.output, s.output))
                        .when(s.thought > 0, |d| d.child(line("Reasoning", k.thought, s.thought)))
                }))
        });
        let rows = parts.iter().zip(palette).map(|(p, c)| {
            h_flex().gap_2().items_center().py_0p5().text_size(px(12.))
                .when(p.tokens == 0, |d| d.opacity(0.45))
                .child(div().size(px(8.)).rounded_sm().bg(c))
                .child(div().flex_1().child(p.label))
                .children(p.count.map(|n| div().text_color(t.colors.muted_foreground).child(n.to_string())))
                .child(div().w(px(56.)).text_right().font_family(t.mono_font_family.clone()).child(fmt(p.tokens)))
        });
        let dragging = self.drag.is_some();
        let me = cx.entity().downgrade();
        v_flex()
            .id("ctx-panel")
            .absolute()
            .left(self.pos.x)
            .top(self.pos.y)
            .w(px(300.))
            .rounded_xl()
            .border_1()
            .border_color(t.colors.border)
            .bg(t.colors.muted)
            .shadow_lg()
            .occlude()
            // While dragging, follow the pointer anywhere in the window (not just over the panel).
            .when(dragging, |d| {
                d.child(canvas(|_, _, _| (), move |_, _, window, _| {
                    let (m1, m2) = (me.clone(), me.clone());
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            m1.update(cx, |v, cx| {
                                if let Some(off) = v.drag {
                                    v.pos = e.position - off;
                                    cx.notify();
                                }
                            })
                            .ok();
                        }
                    });
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            m2.update(cx, |v, cx| { v.drag = None; cx.notify() }).ok();
                        }
                    });
                }).absolute().size_0())
            })
            .child(
                h_flex()
                    .id("ctx-handle")
                    .h(px(32.))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .cursor(if dragging { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
                    .border_b_1()
                    .border_color(t.colors.border)
                    .text_size(px(12.))
                    .text_color(t.colors.muted_foreground)
                    .child(div().flex_1().child("Context"))
                    .child(div().font_family(t.mono_font_family.clone()).text_color(t.colors.foreground).child(match &self.usage {
                        Some(u) => format!("{} / {}", fmt(u.used as usize), fmt(u.size as usize)),
                        None => format!("≈{}", fmt(total)),
                    }))
                    .child(
                        div().id("ctx-close").p_0p5().rounded_sm().cursor_pointer().hover(|s| s.bg(t.colors.border)).child(Icon::new(sf("xmark")).with_size(px(15.)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, _, cx| { v.app.update(cx, |a, cx| a.toggle_context(cx)).ok(); })),
                    )
                    .on_mouse_down(MouseButton::Left, cx.listener(|v, e: &MouseDownEvent, _, cx| {
                        v.drag = Some(e.position - v.pos);
                        cx.notify();
                    })),
            )
            .child(
                v_flex().p_3().gap_3().children(window).child(v_flex().gap_2()
                    .child(div().text_size(px(11.)).text_color(t.colors.muted_foreground).child("Composition"))
                    .child(bar).child(v_flex().children(rows))).child(
                    div().text_size(px(11.)).text_color(t.colors.muted_foreground).child(if self.usage.is_some() {
                        format!("Totals reported by the agent; the split is estimated (≈4 chars/token, {IMAGE_TOKENS}/image).")
                    } else {
                        format!(
                            "Estimates (≈4 chars/token, {IMAGE_TOKENS}/image). Agents that report usage replace this with exact totals after their first reply.{}",
                            if self.mcp > 0 { format!(" Plus tool schemas from {} MCP server(s).", self.mcp) } else { String::new() }
                        )
                    }),
                ),
            )
    }
}
