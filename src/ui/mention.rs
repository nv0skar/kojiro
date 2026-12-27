//! The composer's live rendering and `@` references.
//!
//! The prompt stays plain markdown; parts of it are shown as atomic inline tokens:
//! `@[label](kojiro://chat/<id>)` references as chips, a leading known `/command`, and finished
//! inline markdown (`code`, **bold**, *italic*, ~~strike~~, [links](…)) styled once the caret has
//! left them. Backspace or a click turns a markdown token back into its raw text.

use std::ops::Range;

use gpui_kit::{
    base::input::{InlineToken, InlineTokenClickEvent, InlineTokenContext},
    *,
};
use uuid::Uuid;

use super::{Kojiro, sf::sf};

use gpui_universal::input::{popup::{Item as Row, Key}, tokens};

/// The Markdown for a reference: `@[label](kojiro://kind/id)`.
pub fn reference(kind: &str, id: Uuid, label: &str) -> String {
    tokens::reference("kojiro", kind, id, label)
}

/// The id (`chat:<uuid>`, `doc:<uuid>`) of a `kojiro://` link in the prompt.
fn reference_id(url: &str) -> Option<String> {
    if !url.starts_with("kojiro://") {
        return None;
    }
    let (kind, id, _) = crate::store::Ref::links(url).pop()?;
    Some(format!("{kind}:{id}"))
}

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
        if open && !self.mention.open {
            self.files_view.refresh(false, cx);
        }
        if open != self.mention.open || open {
            (self.mention.open, self.mention.sel) = (open, 0);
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
        self.mention.open = false;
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
        let items = if self.mention.open { self.mention_items(cx) } else { vec![] };
        match self.mention.key(key, items.len()) {
            Key::Ignored => return false,
            Key::Pick(i) => {
                let it = &items[i];
                let (kind, id, label) = (it.kind, it.id, it.label.clone());
                self.complete_mention(kind, id, &label, window, cx);
            }
            Key::Handled => {}
        }
        cx.notify();
        true
    }

    /// Re-derives the prompt's tokens after an edit; a markdown token removed whole (backspace)
    /// comes back as its raw text minus the last character, so it can be edited.
    pub(super) fn decorate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let commands: Vec<String> = self.command_names(cx);
        let input = self.input.clone();
        self.tokens.decorate(&input, &|n| commands.iter().any(|c| c == n), &reference_id, window, cx);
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
            let input = self.input.clone();
            self.tokens.unwrap(&input, range, window, cx);
        }
    }

    pub(super) fn mention_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items = if self.mention.open { self.mention_items(cx) } else { return None };
        let rows = items.iter().map(|it| Row::new(it.label.clone()).detail(it.detail.clone()).icon(sf(if it.kind == "chat" { "bubble.left" } else { "doc.text" }))).collect();
        let picks: Vec<(&'static str, Uuid, String)> = items.iter().map(|it| (it.kind, it.id, it.label.clone())).collect();
        self.mention.render("mention-popup", rows, "@ a chat or a document · Tab or Enter to insert · Esc to close", cx, move |v, i, w, cx| {
            let (kind, id, label) = &picks[i];
            v.complete_mention(kind, *id, label, w, cx);
        })
    }
}

/// How a token looks in the prompt: references as chips with their kind's symbol.
pub fn render_token(ctx: &InlineTokenContext, cx: &App) -> AnyElement {
    tokens::render(ctx, cx, |kind| Some(sf(if kind == "chat" { "bubble.left" } else { "doc.text" })))
}

/// The click handler for the composer's tokens.
pub fn on_token_click(me: WeakEntity<Kojiro>) -> impl Fn(&InlineTokenClickEvent, &mut Window, &mut App) + 'static {
    move |e, window, cx| {
        let (kind, range) = (e.token().id().to_string(), e.range());
        me.update(cx, |v, cx| v.token_clicked(&kind, range, window, cx)).ok();
    }
}

