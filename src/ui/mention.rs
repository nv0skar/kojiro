//! The composer's live rendering and `@` references.
//!
//! The prompt stays plain markdown; parts of it are shown as atomic inline tokens:
//! `@[label](kojiro://chat/<id>)` references as chips, a leading known `/command`, and finished
//! inline markdown (`code`, **bold**, *italic*, ~~strike~~, [links](…)) styled once the caret has
//! left them. Backspace or a click turns a markdown token back into its raw text.

use std::ops::Range;

use gpui_kit::{
    base::input::{InlineToken, InlineTokenClickEvent, InlineTokenContext, InlineTokenSpan, InputContent},
    component::{ActiveTheme, Sizable, h_flex, v_flex},
    prelude::FluentBuilder,
    *,
};
use uuid::Uuid;

use super::{Kojiro, sf::sf};

pub use kojiro_commons::prompt::{reference, spans};

/// One `@` completion.
pub struct Item {
    pub kind: &'static str,
    pub id: Uuid,
    pub label: String,
    pub detail: String,
}

impl Kojiro {
    /// The `@query` before the caret: (byte where `@` is, query).
    fn mention_query(&self, cx: &App) -> Option<(usize, String)> {
        let s = self.input.read(cx);
        let (text, caret) = (s.value(), s.cursor());
        let before = text.get(..caret)?;
        let at = before.rfind('@')?;
        let q = &before[at + 1..];
        let starts_word = at == 0 || before[..at].ends_with(char::is_whitespace);
        (starts_word && !q.contains(char::is_whitespace) && !q.starts_with('[')).then(|| (at, q.to_lowercase()))
    }

    /// Chats and indexed documents matching the `@query`, best first (at most 30).
    pub(super) fn mention_items(&self, cx: &App) -> Vec<Item> {
        let Some((_, q)) = self.mention_query(cx) else { return vec![] };
        let chats = self.chats.iter().filter(|c| Some(c.id) != self.cur).map(|c| Item { kind: "chat", id: c.id, label: c.title.clone(), detail: "chat".into() });
        let docs = self.files_view.docs().map(|(root, f)| {
            let name = f.rel.rsplit('/').next().unwrap_or(&f.rel).to_string();
            Item { kind: "doc", id: f.id, label: name, detail: format!("{root}/{}", f.rel) }
        });
        let mut v: Vec<(usize, Item)> = chats
            .chain(docs)
            .filter_map(|it| {
                let l = it.label.to_lowercase();
                let score = if q.is_empty() { 1 } else if l.starts_with(&q) { 0 } else if l.contains(&q) { 1 } else if it.detail.to_lowercase().contains(&q) { 2 } else { return None };
                Some((score, it))
            })
            .collect();
        v.sort_by_key(|(s, _)| *s);
        v.into_iter().take(30).map(|(_, it)| it).collect()
    }

    /// Re-reads the `@` popup's state after an edit (and the file list, once it's needed).
    pub(super) fn mention_changed(&mut self, cx: &mut Context<Self>) {
        let open = self.mention_query(cx).is_some();
        if open && !self.mention_open {
            self.files_view.refresh(false, cx);
        }
        if open != self.mention_open || open {
            self.mention_open = open;
            self.mention_sel = 0;
            cx.notify();
        }
    }

    /// Replaces the `@query` with a reference chip.
    pub(super) fn complete_mention(&mut self, kind: &str, id: Uuid, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((at, _)) = self.mention_query(cx) else { return };
        let md = reference(kind, id, label);
        let token = InlineToken::new(format!("{kind}:{id}"), md.clone()).with_label(label.to_string());
        self.input.update(cx, |s, cx| {
            let caret = s.cursor();
            if s.replace_range_with_token(at..caret, token, window, cx).is_ok() {
                s.insert(" ", window, cx);
            }
            s.focus(window, cx);
        });
        self.mention_open = false;
        self.decorate(window, cx);
        cx.notify();
    }

    /// A reference to a document in the next message (Files panel menu).
    pub(super) fn reference_doc(&mut self, id: Uuid, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let md = reference("doc", id, label);
        let token = InlineToken::new(format!("doc:{id}"), md).with_label(label.to_string());
        self.input.update(cx, |s, cx| {
            let text = s.value();
            if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                let end = text.len();
                s.set_selected_range(end..end, cx);
                s.insert(" ", window, cx);
            }
            s.replace_with_token(token, window, cx).ok();
            s.insert(" ", window, cx);
            s.focus(window, cx);
        });
        self.decorate(window, cx);
        cx.notify();
    }

    /// Tab / Enter / ↑ / ↓ / Esc while the `@` popup is open.
    pub(super) fn mention_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.mention_open {
            return false;
        }
        let items = self.mention_items(cx);
        if items.is_empty() {
            return false;
        }
        match key {
            "down" => self.mention_sel = (self.mention_sel + 1) % items.len(),
            "up" => self.mention_sel = (self.mention_sel + items.len() - 1) % items.len(),
            "tab" | "enter" => {
                let it = &items[self.mention_sel.min(items.len() - 1)];
                let (kind, id, label) = (it.kind, it.id, it.label.clone());
                self.complete_mention(kind, id, &label, window, cx);
            }
            "escape" => self.mention_open = false,
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Re-derives the prompt's tokens after an edit; a markdown token removed whole (backspace)
    /// comes back as its raw text minus the last character, so it can be edited.
    pub(super) fn decorate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.decorating {
            return;
        }
        self.decorating = true;
        let (text, caret) = { let s = self.input.read(cx); (s.value().to_string(), s.cursor()) };
        let (prev_text, prev) = std::mem::take(&mut self.composer_prev);
        let unwrapped = prev.iter().filter(|p| p.token().id().starts_with("md:")).find_map(|p| {
            let r = p.range();
            (caret == r.start && prev_text.len() == text.len() + r.len() && text.get(..r.start) == prev_text.get(..r.start) && text.get(r.start..) == prev_text.get(r.end..)).then(|| {
                let raw = &prev_text[r.clone()];
                let raw = &raw[..raw.len() - raw.chars().last().map_or(0, char::len_utf8)];
                (format!("{}{raw}{}", &prev_text[..r.start], &prev_text[r.end..]), r.start + raw.len())
            })
        });
        if let Some((value, at)) = unwrapped {
            self.input.update(cx, |s, cx| {
                s.set_value(value, window, cx);
                s.set_selected_range(at..at, cx);
            });
        }
        let (text, caret) = { let s = self.input.read(cx); (s.value().to_string(), s.cursor()) };
        let commands: Vec<String> = self.command_names(cx);
        let found = spans(&text, caret, &|n| commands.iter().any(|c| c == n));
        let mut content = InputContent::new(text.clone());
        for s in found {
            let token = InlineToken::new(s.id, text[s.range.clone()].to_string()).with_label(s.label);
            if let Ok(c) = content.clone().with_token(s.range, token) {
                content = c;
            }
        }
        let tokens = self.input.update(cx, |s, cx| {
            s.set_tokens(content, cx).ok();
            s.tokens().to_vec()
        });
        self.composer_prev = (text, tokens);
        self.decorating = false;
    }

    /// A click on a token: a reference opens; a markdown span turns back into raw text.
    pub(super) fn token_clicked(&mut self, kind: &str, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((k, id)) = kind.split_once(':').filter(|(k, _)| matches!(*k, "chat" | "doc"))
            && let Ok(id) = id.parse::<Uuid>()
        {
            match k {
                "chat" => self.open(Some(id), cx),
                _ => self.open_doc(id, 1, cx),
            }
            return cx.notify();
        }
        if kind.starts_with("md:") {
            self.input.update(cx, |s, cx| {
                let tokens: Vec<InlineTokenSpan> = s.tokens().iter().filter(|t| t.range() != range).cloned().collect();
                let mut content = InputContent::new(s.value());
                for t in tokens {
                    if let Ok(c) = content.clone().with_token(t.range(), t.token().clone()) {
                        content = c;
                    }
                }
                s.set_tokens(content, cx).ok();
                let at = range.end.saturating_sub(1);
                s.set_selected_range(at..at, cx);
                s.focus(window, cx);
            });
            let s = self.input.read(cx);
            self.composer_prev = (s.value().to_string(), s.tokens().to_vec());
        }
    }

    pub(super) fn mention_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.mention_open {
            return None;
        }
        let items = self.mention_items(cx);
        let t = cx.theme().clone();
        let sel = self.mention_sel.min(items.len().saturating_sub(1));
        const ROWS: usize = 8;
        let total = items.len();
        let start = sel.saturating_sub(ROWS / 2).min(total.saturating_sub(ROWS));
        Some(
            deferred(
                v_flex()
                    .id("mention-popup")
                    .occlude()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_full()
                    .mb_2()
                    .p_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(t.colors.border)
                    .bg(t.colors.muted)
                    .shadow_lg()
                    .overflow_hidden()
                    .when(items.is_empty(), |d| d.child(div().px_2().py_1().text_size(px(12.)).text_color(t.colors.muted_foreground).child("No chat or indexed document matches")))
                    .children(items.into_iter().enumerate().skip(start).take(ROWS).map(|(i, it)| {
                        let (kind, id, label) = (it.kind, it.id, it.label.clone());
                        h_flex()
                            .id(("mention", i))
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .when(i == sel, |d| d.bg(t.colors.sidebar_accent))
                            .hover(|s| s.bg(t.colors.sidebar_accent))
                            .child(sf(if kind == "chat" { "bubble.left" } else { "doc.text" }).with_size(px(14.)).text_color(t.colors.primary))
                            .child(div().flex_shrink_0().max_w(relative(0.55)).truncate().child(it.label))
                            .child(div().flex_1().truncate().text_size(px(11.5)).text_color(t.colors.muted_foreground).child(it.detail))
                            .on_click(cx.listener(move |v, _, w, cx| v.complete_mention(kind, id, &label, w, cx)))
                    }))
                    .child(div().px_2().pt_1().text_size(px(11.)).text_color(t.colors.muted_foreground).child("@ a chat or a document · Tab or Enter to insert · Esc to close")),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

/// How a token looks in the prompt.
pub fn render_token(ctx: &InlineTokenContext, cx: &App) -> AnyElement {
    let t = cx.theme();
    let (id, label) = (ctx.token().id().to_string(), ctx.token().label().to_string());
    let base = h_flex().h(ctx.line_height()).max_w(ctx.available_width()).items_center().when(ctx.is_selected(), |d| d.bg(t.colors.selection));
    let el = match id.split_once(':').map_or(id.as_str(), |(k, _)| k) {
        "chat" | "doc" => base
            .gap_1()
            .px_1()
            .rounded_md()
            .bg(t.colors.primary.opacity(0.14))
            .text_color(t.colors.primary)
            .child(sf(if id.starts_with("chat") { "bubble.left" } else { "doc.text" }).with_size(px(12.)))
            .child(div().truncate().child(label)),
        "cmd" => base.font_family(t.mono_font_family.clone()).text_color(t.colors.primary).child(label),
        _ => match id.as_str() {
            "md:code" => base.px_1().rounded_sm().bg(t.colors.muted).font_family(t.mono_font_family.clone()).child(label),
            // Explicit runs: the input's own text style would win over an inherited weight.
            "md:bold" => base.child(styled(label, HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() })),
            "md:italic" => base.child(styled(label, HighlightStyle { font_style: Some(FontStyle::Italic), ..Default::default() })),
            "md:strike" => base.text_color(t.colors.muted_foreground).child(styled(label, HighlightStyle { strikethrough: Some(StrikethroughStyle { thickness: px(1.), color: None }), ..Default::default() })),
            _ => base.text_color(t.colors.primary).underline().child(label),
        },
    };
    el.into_any_element()
}

fn styled(label: String, style: HighlightStyle) -> StyledText {
    let n = label.len();
    StyledText::new(label).with_highlights([(0..n, style)])
}

/// The click handler for the composer's tokens.
pub fn on_token_click(me: WeakEntity<Kojiro>) -> impl Fn(&InlineTokenClickEvent, &mut Window, &mut App) + 'static {
    move |e, window, cx| {
        let (kind, range) = (e.token().id().to_string(), e.range());
        me.update(cx, |v, cx| v.token_clicked(&kind, range, window, cx)).ok();
    }
}

