//! IDE-style editor tabs: chats, an unsaved draft, and a global Search tab.

use crate::ui::sf::sf;
use gpui_kit::{
    component::{ActiveTheme, Icon, Sizable, h_flex, v_flex, input::Input},
    prelude::FluentBuilder,
    *,
};
use uuid::Uuid;

use super::{Kojiro, plain};
use crate::store::Role;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Draft,
    Chat(Uuid),
    Search,
}

impl Kojiro {
    /// Make `tab` active (adding it if absent) and sync `cur` to it.
    pub(super) fn activate(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let ix = match self.tabs.iter().position(|t| *t == tab) {
            Some(i) => i,
            // Opening a chat from a fresh draft reuses the draft tab, like a preview tab.
            None if matches!(tab, Tab::Chat(_)) && self.tabs.get(self.tab) == Some(&Tab::Draft) => {
                self.tabs[self.tab] = tab;
                self.tab
            }
            None => {
                self.tabs.insert(self.tab + 1, tab);
                self.tab + 1
            }
        };
        self.tab = ix.min(self.tabs.len() - 1);
        self.cur = match self.tabs[self.tab] {
            Tab::Chat(id) => Some(id),
            _ => None,
        };
        self.reply = None;
        self.rebuild(cx);
    }

    pub(super) fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.tabs.remove(ix);
        if self.tabs.is_empty() {
            self.tabs.push(Tab::Draft);
        }
        let next = self.tab.saturating_sub((ix <= self.tab && self.tab > 0) as usize).min(self.tabs.len() - 1);
        self.tab = usize::MAX; // force re-sync
        self.activate_ix(next, cx);
    }

    pub(super) fn activate_ix(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get(ix).copied() {
            self.tab = ix;
            self.activate(t, cx);
        }
    }

    pub(super) fn cycle_tab(&mut self, dir: isize, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        self.activate_ix((self.tab as isize + dir).rem_euclid(n) as usize, cx);
    }

    pub(super) fn tab_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.tabs.len() < 2 {
            return None; // a lone tab is just the editor
        }
        let t = cx.theme().clone();
        let tabs = self.tabs.iter().enumerate().map(|(i, tab)| {
            let active = i == self.tab;
            let (icon, title): (Icon, String) = match tab {
                Tab::Draft => (sf("plus").into(), "New chat".into()),
                Tab::Search => (sf("magnifyingglass").into(), "Search".into()),
                Tab::Chat(id) => (
                    sf("bubble.left").into(),
                    self.chats.iter().find(|c| c.id == *id).map_or("Chat".into(), |c| c.title.clone()),
                ),
            };
            h_flex()
                .id(("tab", i))
                .group("tab")
                .relative()
                .max_w(px(220.))
                .pl_3()
                .pr_1()
                .gap_2()
                .items_center()
                .text_size(px(self.set.layout.ui_size))
                .cursor_pointer()
                .h(px(28.))
                .mb(px(5.))
                .rounded_md()
                .when(active, |d| d.bg(t.colors.muted))
                .hover(|s| s.bg(t.colors.muted.opacity(0.6)))
                .text_color(if active { t.colors.foreground } else { t.colors.muted_foreground })
                .hover(|s| s.text_color(t.colors.foreground))
                .when(!matches!(tab, Tab::Chat(_)), |d| d.child(icon.with_size(px(14.))))
                .child(div().truncate().child(title))
                .child(
                    div()
                        .id(("tab-x", i))
                        .p_0p5()
                        .rounded_sm()
                        .invisible()
                        .group_hover("tab", |s| s.visible())
                        .hover(|s| s.bg(t.colors.muted))
                        .child(Icon::new(sf("xmark")).with_size(px(15.)))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            v.close_tab(i, cx)
                        })),
                )
                .on_click(cx.listener(move |v, _, _, cx| v.activate_ix(i, cx)))
        });
        Some(h_flex()
            .id("tab-bar")
            .h_full()
            .flex_1()
            .min_w_0()
            .items_end()
            .gap_0p5()
            .px_2()
            .overflow_x_scroll()
            .children(tabs)
            .child(div().flex_1()))
    }

    /// Full-text search over every chat, results grouped per chat with matching snippets.
    pub(super) fn search_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let q = self.search.read(cx).value().trim().to_lowercase();
        let snippet = |text: &str| {
            let flat = plain(text);
            let lower = flat.to_lowercase();
            let at = lower.find(&q).unwrap_or(0);
            let start = flat.char_indices().map(|(i, _)| i).filter(|&i| i <= at.saturating_sub(40)).last().unwrap_or(0);
            let s: String = flat[start..].chars().take(140).collect();
            if start > 0 { format!("…{s}") } else { s }
        };
        let results: Vec<AnyElement> = if q.is_empty() {
            vec![div().text_sm().text_color(t.colors.muted_foreground).child("Search titles and messages across every chat.").into_any_element()]
        } else {
            self.chats
                .iter()
                .filter_map(|c| {
                    let hits: Vec<_> = c.msgs.iter().filter(|m| m.text.to_lowercase().contains(&q)).take(3).collect();
                    (c.title.to_lowercase().contains(&q) || !hits.is_empty()).then(|| {
                        let id = c.id;
                        v_flex()
                            .id(SharedString::from(format!("res-{id}")))
                            .gap_1()
                            .p_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.colors.muted))
                            .child(h_flex().gap_2().items_center().text_sm().child(Icon::from(sf("bubble.left")).with_size(px(15.)).text_color(t.colors.primary)).child(c.title.clone()))
                            .children(hits.into_iter().map(|m| {
                                h_flex().gap_2().pl_6().text_xs().text_color(t.colors.muted_foreground)
                                    .child(if m.role == Role::User { "you" } else { "ai" })
                                    .child(div().truncate().text_color(t.colors.foreground.opacity(0.8)).child(snippet(&m.text)))
                            }))
                            .on_click(cx.listener(move |v, _, _, cx| v.activate(Tab::Chat(id), cx)))
                            .into_any_element()
                    })
                })
                .collect()
        };
        let n = results.len();
        v_flex()
            .size_full()
            .child(
                v_flex().w_full().max_w(px(760.)).mx_auto().px_4().pt_6().gap_2()
                    .child(Input::new(&self.search).large().cleanable(true).prefix(Icon::new(sf("magnifyingglass"))))
                    .when(!q.is_empty(), |d| d.child(div().text_xs().text_color(t.colors.muted_foreground).child(format!("{n} chats match"))))
            )
            .child(div().id("search-results").flex_1().min_h_0().overflow_y_scroll().child(v_flex().w_full().max_w(px(760.)).mx_auto().px_4().py_2().gap_1().children(results)))
    }
}
