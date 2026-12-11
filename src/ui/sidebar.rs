//! Explorer-style chat sidebar: folder tree with counts, date-grouped recents, compact rows,
//! active accent bar, live-generation pulse, inline rename / new folder, hover ⋯ menus.

use crate::ui::sf::sf;
use std::time::Duration;

use gpui_kit::{
    component::{
        ActiveTheme, Icon, Sizable, h_flex, v_flex,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};
use uuid::Uuid;

use super::{Kojiro, age, ago};
use crate::store::Chat;

/// Sidebar-only UI state, owned by the main view.
/// One row of the sidebar list; all rows are the same height so the list can virtualize.
pub enum Entry {
    Header(SharedString),
    Folder { name: String, count: usize, open: bool },
    Chat { ix: usize, indent: bool },
}

pub struct SideState {
    pub entries: std::rc::Rc<Vec<Entry>>,
    pub focus: FocusHandle,
    /// ⌘F inside the pane: inline filter (Zed project-panel style).
    pub filter: Entity<InputState>,
    pub filtering: bool,
    pub collapsed: std::collections::HashSet<String>,
    pub renaming: Option<Uuid>,
    pub rename: Entity<InputState>,
    pub new_folder: Option<Entity<InputState>>,
}

impl SideState {
    pub fn new(window: &mut Window, cx: &mut Context<Kojiro>) -> (Self, Subscription) {
        let rename = cx.new(|cx| InputState::new(window, cx));
        let sub = cx.subscribe_in(&rename, window, |v, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => v.finish_rename(cx),
            _ => {}
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter chats"));
        let fsub = cx.subscribe(&filter, |v, _, ev: &InputEvent, cx| match ev {
            InputEvent::Change => cx.notify(),
            InputEvent::Blur if v.side.filter.read(cx).value().is_empty() => { v.side.filtering = false; cx.notify() }
            _ => {}
        });
        cx.on_release(|_, _| drop(fsub)).detach();
        (Self { entries: Default::default(), focus: cx.focus_handle(), filter, filtering: false, collapsed: Default::default(), renaming: None, rename, new_folder: None }, sub)
    }
}

fn chat_menu(e: Entity<Kojiro>, id: Uuid, folders: Vec<String>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone {
    move |mut m, _, _| {
        let e1 = e.clone();
        m = m.item(PopupMenuItem::new("Rename").on_click(move |_, w, cx| e1.update(cx, |v, cx| v.start_rename(id, w, cx))));
        let ep = e.clone();
        m = m.item(PopupMenuItem::new("Pin / Unpin").icon(sf("pin")).on_click(move |_, _, cx| ep.update(cx, |v, cx| v.toggle_pin(id, cx))));
        for f in folders.clone() {
            let e = e.clone();
            m = m.item(PopupMenuItem::new(format!("Move to {f}")).icon(sf("folder")).on_click(move |_, _, cx| {
                e.update(cx, |v, cx| { v.update(id, |c| c.folder = Some(f.clone())); cx.notify() })
            }));
        }
        let (e2, e3) = (e.clone(), e.clone());
        m.item(PopupMenuItem::new("Remove from folder").on_click(move |_, _, cx| e2.update(cx, |v, cx| { v.update(id, |c| c.folder = None); cx.notify() })))
            .separator()
            .item(PopupMenuItem::new("Delete").icon(sf("xmark")).on_click(move |_, _, cx| e3.update(cx, |v, cx| v.delete(id, cx))))
    }
}

impl Kojiro {
    fn start_rename(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.chats.iter().find(|c| c.id == id).map(|c| c.title.clone()).unwrap_or_default();
        self.side.renaming = Some(id);
        self.side.rename.update(cx, |s, cx| {
            s.set_value(title, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn finish_rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.side.renaming.take() else { return };
        let t = self.side.rename.read(cx).value().trim().to_string();
        if !t.is_empty() {
            self.update(id, |c| c.title = t);
        }
        cx.notify();
    }

    fn add_folder(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.side.new_folder.take() else { return };
        let f = input.read(cx).value().trim().to_string();
        if !f.is_empty() && !self.set.folders.contains(&f) {
            let mut s = self.set.clone();
            s.folders.push(f);
            self.settings_changed(s, cx);
        }
        cx.notify();
    }

    fn chat_row(&self, c: &Chat, indent: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let id = c.id;
        let active = self.cur == Some(id);
        let live = self.live.as_ref().is_some_and(|l| l.chat == id);
        if self.side.renaming == Some(id) {
            return div().w_full().px_2().py_0p5().when(indent, |d| d.pl(px(26.))).child(Input::new(&self.side.rename).xsmall()).into_any_element();
        }
        let menu = chat_menu(cx.entity(), id, self.set.folders.clone());
        h_flex()
            .id(SharedString::from(format!("chat-{id}")))
            .group("row")
            .relative()
            .w_full()
            .h(px(26.))
            .pl(px(if indent { 26. } else { 10. }))
            .pr_1()
            .gap_2()
            .items_center()
            .rounded_sm()
            .cursor_pointer()
            .text_color(if active { t.colors.foreground } else { t.colors.sidebar_foreground })
            .when(active, |d| d.bg(t.colors.sidebar_accent))
            .hover(|s| s.bg(t.colors.sidebar_accent.opacity(0.6)))
            .when(active, |d| d.child(div().absolute().left_0().top(px(6.)).bottom(px(6.)).w(px(2.)).rounded_full().bg(t.colors.primary)))
            .child(if live {
                div().size(px(6.)).mx(px(3.)).rounded_full().bg(t.colors.primary)
                    .with_animation(SharedString::from(format!("pulse-{id}")), Animation::new(Duration::from_millis(900)).repeat().with_easing(pulsating_between(0.3, 1.)), |d, a| d.opacity(a))
                    .into_any_element()
            } else {
                Icon::from(sf("bubble.left")).with_size(px(15.)).text_color(t.colors.muted_foreground).into_any_element()
            })
            .child(div().flex_1().min_w_0().truncate().child(c.title.clone()))
            .child(
                div().text_size(px(11.)).text_color(t.colors.muted_foreground).group_hover("row", |s| s.invisible())
                    .child(ago(c.updated)),
            )
            .child(
                div().absolute().right_1().invisible().group_hover("row", |s| s.visible())
                    .child(Button::new(SharedString::from(format!("more-{id}"))).ghost().with_size(px(24.)).icon(sf("ellipsis")).dropdown_menu(menu.clone())),
            )
            .on_click(cx.listener(move |v, _, _, cx| v.open(Some(id), cx)))
            .context_menu(menu)
            .into_any_element()
    }

    /// Flat, clone-free model of the list: indices into `self.chats`, rebuilt per frame in O(n).
    fn entries(&self, q: &str) -> Vec<Entry> {
        let hit = |c: &Chat| q.is_empty() || c.title.to_lowercase().contains(q);
        let mut out = vec![];
        let pinned: Vec<usize> = (0..self.chats.len()).filter(|&i| self.chats[i].pinned && hit(&self.chats[i])).collect();
        if !pinned.is_empty() {
            out.push(Entry::Header("Pinned".into()));
            out.extend(pinned.into_iter().map(|ix| Entry::Chat { ix, indent: false }));
        }
        if !self.set.folders.is_empty() {
            out.push(Entry::Header("Folders".into()));
        }
        for f in &self.set.folders {
            let ixs: Vec<usize> = (0..self.chats.len()).filter(|&i| self.chats[i].folder.as_ref() == Some(f) && hit(&self.chats[i])).collect();
            if ixs.is_empty() && !q.is_empty() {
                continue;
            }
            let open = !self.side.collapsed.contains(f) || !q.is_empty();
            out.push(Entry::Folder { name: f.clone(), count: ixs.len(), open });
            if open {
                out.extend(ixs.into_iter().map(|ix| Entry::Chat { ix, indent: true }));
            }
        }
        let mut last = "";
        for (ix, c) in self.chats.iter().enumerate() {
            if c.folder.is_some() || c.pinned || !hit(c) {
                continue;
            }
            if age(c.updated) != last {
                last = age(c.updated);
                out.push(Entry::Header(last.into()));
            }
            out.push(Entry::Chat { ix, indent: false });
        }
        out
    }

    fn entry_el(&self, e: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        match e {
            Entry::Header(label) => div().w_full().h(px(26.)).px(px(10.)).pt(px(9.)).text_size(px(11.)).text_color(t.colors.muted_foreground).child(label.clone()).into_any_element(),
            Entry::Chat { ix, indent } => self.chat_row(&self.chats[*ix], *indent, cx),
            Entry::Folder { name, count, open } => {
                let (fk, f, e) = (name.clone(), name.clone(), cx.entity());
                h_flex()
                    .id(SharedString::from(format!("folder-{name}")))
                    .w_full()
                    .h(px(26.))
                    .px_2()
                    .gap_1p5()
                    .items_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(t.colors.sidebar_foreground)
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|s| s.bg(t.colors.sidebar_accent.opacity(0.6)))
                    .child(Icon::new(if *open { sf("chevron.down") } else { sf("chevron.right") }).with_size(px(15.)).text_color(t.colors.muted_foreground))
                    .child(Icon::new(if *open { sf("folder.badge.plus") } else { sf("folder") }).with_size(px(15.)).text_color(t.colors.primary))
                    .child(div().flex_1().truncate().child(name.clone()))
                    .child(div().px_1p5().rounded_full().bg(t.colors.muted).text_xs().text_color(t.colors.muted_foreground).child(count.to_string()))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if !v.side.collapsed.remove(&fk) {
                            v.side.collapsed.insert(fk.clone());
                        }
                        cx.notify()
                    }))
                    .context_menu(move |m, _, _| {
                        let (e, f) = (e.clone(), f.clone());
                        m.item(PopupMenuItem::new("Delete folder").icon(sf("xmark")).on_click(move |_, _, cx| {
                            e.update(cx, |v, cx| {
                                let ids: Vec<Uuid> = v.chats.iter().filter(|c| c.folder.as_ref() == Some(&f)).map(|c| c.id).collect();
                                for id in ids {
                                    v.update(id, |c| c.folder = None);
                                }
                                let mut s = v.set.clone();
                                s.folders.retain(|x| *x != f);
                                v.settings_changed(s, cx);
                            })
                        }))
                    })
                    .into_any_element()
            }
        }
    }

    pub(super) fn sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let q = if self.side.filtering { self.side.filter.read(cx).value().to_lowercase() } else { String::new() };
        self.side.entries = std::rc::Rc::new(self.entries(&q));
        let n = self.side.entries.len();
        let list = uniform_list(
            "chat-list",
            n,
            cx.processor(|v: &mut Kojiro, range: std::ops::Range<usize>, _w, cx| {
                let entries = v.side.entries.clone();
                range.map(|i| v.entry_el(&entries[i], cx)).collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .px_1()
        .pb_2();
        v_flex()
            .size_full()
            .key_context("Sidebar")
            .track_focus(&self.side.focus)
            .on_mouse_down(MouseButton::Left, cx.listener(|v, _, w, cx| v.side.focus.focus(w, cx)))
            .on_action(cx.listener(|v, _: &super::FilterSidebar, w, cx| {
                v.side.filtering = true;
                v.side.filter.update(cx, |s, cx| s.focus(w, cx));
                cx.notify();
            }))
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" && v.side.filtering {
                    v.side.filtering = false;
                    v.side.filter.update(cx, |s, cx| s.set_value("", w, cx));
                    v.side.focus.focus(w, cx);
                    cx.notify();
                }
            }))
            .bg(t.colors.sidebar)
            .text_size(px(13.))
            .child(
                // Sits under the traffic lights: same colour as the sidebar, draggable like a title bar.
                super::titlebar(h_flex().id("side-strip").h(px(38.)).pl(px(78.)).pr_1().items_center().justify_between().window_control_area(WindowControlArea::Drag))
                    .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.colors.muted_foreground).child("CHATS"))
                    .child(
                        h_flex().gap_0p5()
                            .child(Button::new("search").ghost().with_size(px(24.)).icon(sf("magnifyingglass")).tooltip("Search (⇧⌘F)").on_click(cx.listener(|v, _, w, cx| v.open_search(w, cx))))
                            .child(Button::new("new-folder").ghost().with_size(px(24.)).icon(sf("folder.badge.plus")).tooltip("New folder").on_click(cx.listener(|v, _, w, cx| {
                                let input = cx.new(|cx| InputState::new(w, cx).placeholder("Folder name"));
                                input.update(cx, |s, cx| s.focus(w, cx));
                                let sub = cx.subscribe(&input, |v, _, ev: &InputEvent, cx| match ev {
                                    InputEvent::PressEnter { .. } => v.add_folder(cx),
                                    InputEvent::Blur => { v.side.new_folder = None; cx.notify() }
                                    _ => {}
                                });
                                v._subs.push(sub);
                                v.side.new_folder = Some(input);
                                cx.notify();
                            })))
                            .child(Button::new("new-chat").ghost().with_size(px(24.)).icon(sf("plus")).tooltip("New chat (⌘N)").on_click(cx.listener(|v, _, _, cx| v.open(None, cx)))),
                    ),
            )
            .when(self.side.filtering, |d| d.child(div().px_2().pb_1().child(Input::new(&self.side.filter).xsmall().cleanable(true).prefix(Icon::new(sf("magnifyingglass")).with_size(px(15.))))))
            .children(self.side.new_folder.as_ref().map(|i| div().px_2().pb_1().child(Input::new(i).xsmall())))
            .child(if n == 0 {
                div().p_4().text_xs().text_color(t.colors.muted_foreground).child(if q.is_empty() { "No chats yet." } else { "No matches." }).into_any_element()
            } else {
                list.into_any_element()
            })
    }
}
