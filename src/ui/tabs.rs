//! IDE-style editor tabs: chats, an unsaved draft, and a global Search tab.

use crate::ui::sf::sf;
use gpui_kit::{
    component::{ActiveTheme, Icon, Sizable, h_flex, v_flex, input::Input},
    prelude::FluentBuilder,
    *,
};
use uuid::Uuid;

use super::{Kojiro, plain};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Draft,
    Chat(Uuid),
    Search,
}

impl Kojiro {
    /// Make `tab` active (adding it if absent) and sync `cur` to it.
    pub(super) fn activate(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if let Tab::Chat(id) = tab {
            self.load(id); // messages come from the kernel the first time
        }
        // Navigation history (SiYuan-style back/forward): remember where we came from.
        let before = self.cur;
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
        if let Some(prev) = before.filter(|p| Some(*p) != self.cur) && !self.nav_replay {
            self.back.push(prev);
            self.back.dedup();
            self.fwd.clear();
        }
        self.rebuild(cx);
    }

    /// ⌘[ / ⌘]: walk the chat history.
    pub(super) fn go(&mut self, forward: bool, cx: &mut Context<Self>) {
        let (from, to) = if forward { (&mut self.fwd, &mut self.back) } else { (&mut self.back, &mut self.fwd) };
        // Skip chats deleted since.
        while let Some(id) = from.pop() {
            if self.chats.iter().any(|c| c.id == id) {
                if let Some(cur) = self.cur {
                    to.push(cur);
                }
                self.nav_replay = true;
                self.open(Some(id), cx);
                self.nav_replay = false;
                return;
            }
        }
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
                Tab::Draft => (sf("plus"), "New chat".into()),
                Tab::Search => (sf("magnifyingglass"), "Search".into()),
                Tab::Chat(id) => (
                    sf("bubble.left"),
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
                .text_color(if active { t.colors.foreground } else { t.colors.muted_foreground })
                .hover(|s| s.bg(t.colors.muted.opacity(0.6)).text_color(t.colors.foreground))
                .when(!matches!(tab, Tab::Chat(_)), |d| d.child(icon.with_size(px(14.))))
                .child(div().flex_1().min_w_0().truncate().child(title))
                .child(
                    // Centred in a square box: as a bare block the icon sat on the text line's
                    // bottom edge, off the title.
                    div()
                        .id(("tab-x", i))
                        .size(px(20.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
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
        let q = self.hits.0.clone();
        // Hits grouped by chat, in the kernel's order: the title match first, then up to three
        // message snippets.
        let mut groups: Vec<(Uuid, Vec<&str>)> = vec![];
        // Document pages, after the chats: (path, page, snippet).
        let mut pages: Vec<(String, usize, &str)> = vec![];
        for h in &self.hits.1 {
            let kojiro_commons::proto::Source::Chat { chat, msg } = &h.source else {
                if let kojiro_commons::proto::Source::Doc { path, page, .. } = &h.source {
                    pages.push((path.clone(), *page, &h.snippet));
                }
                continue;
            };
            let i = match groups.iter().position(|(c, _)| c == chat) {
                Some(i) => i,
                None => {
                    groups.push((*chat, vec![]));
                    groups.len() - 1
                }
            };
            if msg.is_some() && groups[i].1.len() < 3 {
                groups[i].1.push(&h.snippet);
            }
        }
        let results: Vec<AnyElement> = if q.is_empty() {
            vec![div().text_sm().text_color(t.colors.muted_foreground).child("Search titles and messages across every chat.").into_any_element()]
        } else {
            groups
                .into_iter()
                .filter_map(|(id, snippets)| {
                    let title = self.chats.iter().find(|c| c.id == id)?.title.clone();
                    Some(
                        v_flex()
                            .id(SharedString::from(format!("res-{id}")))
                            .gap_1()
                            .p_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.colors.muted))
                            .child(h_flex().gap_2().items_center().text_sm().child(sf("bubble.left").with_size(px(15.)).text_color(t.colors.primary)).child(title))
                            .children(snippets.into_iter().map(|s| {
                                h_flex().gap_2().pl_6().text_xs().text_color(t.colors.muted_foreground)
                                    .child(div().truncate().text_color(t.colors.foreground.opacity(0.8)).child(plain(s)))
                            }))
                            .on_click(cx.listener(move |v, _, _, cx| v.activate(Tab::Chat(id), cx)))
                            .into_any_element(),
                    )
                })
                .collect()
        };
        let results: Vec<AnyElement> = results
            .into_iter()
            .chain(pages.into_iter().enumerate().map(|(i, (path, page, snippet))| {
                let name = std::path::Path::new(&path).file_name().map_or(path.clone(), |n| n.to_string_lossy().into_owned());
                v_flex()
                    .id(SharedString::from(format!("doc-{i}")))
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(t.colors.muted))
                    .child(h_flex().gap_2().items_center().text_sm().child(sf("doc.on.doc").with_size(px(15.)).text_color(t.colors.primary)).child(format!("{name} · p.{page}")))
                    .child(div().pl_6().text_xs().truncate().text_color(t.colors.foreground.opacity(0.8)).child(plain(snippet)))
                    .on_click(move |_, _, cx| cx.open_with_system(std::path::Path::new(&path)))
                    .into_any_element()
            }))
            .collect();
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
