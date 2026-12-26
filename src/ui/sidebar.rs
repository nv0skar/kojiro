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
use kojiro_commons::proto::Meta;

/// Uniform row height of the phone list (virtualized, so every entry shares it).
const PHONE_ROW: f32 = 44.;
/// Desktop row height (SiYuan-like breathing room).
const ROW: f32 = 32.;

/// Sidebar-only UI state, owned by the main view.
/// One row of the sidebar list; all rows are the same height so the list can virtualize.
pub enum Entry {
    /// Plain label (no chats of its own to fold).
    Header(SharedString),
    /// Collapsible group: Pinned and the date groups.
    Section { label: &'static str, count: usize, open: bool },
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
    /// Chats picked for a batch action (⌘-click toggles, ⇧-click extends from `anchor`).
    pub selected: Vec<Uuid>,
    pub anchor: Option<Uuid>,
    /// A press being held on a chat (long press opens its menu): the chat, where, and which press.
    pub hold: Option<(Uuid, Point<Pixels>, u64)>,
    pub presses: u64,
    /// The long press fired: the click that ends it doesn't open the chat.
    pub held: bool,
    /// The list's scroll position, which its rubber band follows.
    pub scroll: UniformListScrollHandle,
}

/// A chat's menu entry, as an action: native menus dispatch actions.
#[derive(Action, Clone, PartialEq, Eq, serde::Deserialize)]
#[action(namespace = kojiro, no_json)]
pub struct ChatMenu {
    pub chat: SharedString,
    /// `rename`, `pin`, `move:<folder>`, `unfile`, `delete`.
    pub op: SharedString,
}

/// How long a press is held before it opens the chat's menu.
const LONG_PRESS: Duration = Duration::from_millis(450);

/// What the batch bar does to the selected chats.
#[derive(Clone)]
pub enum Batch {
    /// Pin them all, or unpin them all if they already are.
    Pin,
    Move(Option<String>),
    Export,
    Delete,
}

impl SideState {
    pub fn new(window: &mut Window, cx: &mut Context<Kojiro>) -> (Self, Subscription) {
        let rename = cx.new(|cx| InputState::new(window, cx));
        let sub = cx.subscribe_in(&rename, window, |v, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => v.finish_rename(cx),
            _ => {}
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(if super::form::Form::detect().touch() { "Search" } else { "Filter chats" }));
        let fsub = cx.subscribe(&filter, |v, _, ev: &InputEvent, cx| match ev {
            InputEvent::Change => cx.notify(),
            InputEvent::Blur if v.side.filter.read(cx).value().is_empty() => { v.side.filtering = false; cx.notify() }
            _ => {}
        });
        cx.on_release(|_, _| drop(fsub)).detach();
        (Self { entries: Default::default(), focus: cx.focus_handle(), filter, filtering: false, collapsed: crate::store::Settings::load().collapsed.into_iter().collect(), renaming: None, rename, new_folder: None, selected: vec![], anchor: None, hold: None, presses: 0, held: false, scroll: UniformListScrollHandle::new() }, sub)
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
            .item(PopupMenuItem::new("Delete…").icon(sf("xmark")).on_click(move |_, window, cx| e3.update(cx, |v, cx| v.confirm_delete(vec![id], window, cx))))
    }
}

impl Kojiro {
    /// The chat's menu, drawn by the OS (macOS, Windows; drawn by gpui elsewhere).
    pub(super) fn native_chat_menu(&self, id: Uuid, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        use gpui_kit::component::native_menu::NativeMenu;
        let a = |op: String| -> Box<dyn Action> { Box::new(ChatMenu { chat: id.to_string().into(), op: op.into() }) };
        let pinned = self.chats.iter().any(|c| c.id == id && c.pinned);
        let folder = self.chats.iter().find(|c| c.id == id).and_then(|c| c.folder.clone());
        // The settings' folders and every folder a chat is filed in.
        let mut folders: Vec<String> = self.set.folders.iter().cloned().chain(self.chats.iter().filter_map(|c| c.folder.clone())).collect();
        folders.sort_by_key(|f| f.to_lowercase());
        folders.dedup();
        folders.retain(|f| Some(f) != folder.as_ref());
        let mut to = NativeMenu::new();
        for f in &folders {
            to = to.menu(f.clone(), a(format!("move:{f}")));
        }
        let mut m = NativeMenu::new().menu("Rename", a("rename".into())).menu(if pinned { "Unpin" } else { "Pin" }, a("pin".into()));
        if !folders.is_empty() {
            m = m.submenu("Move to", to);
        }
        if folder.is_some() {
            m = m.menu("Remove from folder", a("unfile".into()));
        }
        m = m.separator().menu("Continue in Claude Code", a("claude".into())).menu("Working folder…", a("cwd".into()));
        // Distillation, for this chat: follow the distiller's switch, always, or never.
        let mode = self.chats.iter().find(|c| c.id == id).and_then(|c| c.distill);
        let check = |label: &str, on: bool| if on { format!("✓ {label}") } else { format!("   {label}") };
        let distill = NativeMenu::new()
            .menu(check("Follow the distiller", mode.is_none()), a("distill:auto".into()))
            .menu(check("Always", mode == Some(true)), a("distill:on".into()))
            .menu(check("Never", mode == Some(false)), a("distill:off".into()))
            .separator()
            .menu("Distill now", a("distill:now".into()));
        m = m.submenu("Distillation", distill);
        // The menu dispatches its action from the focused element: the app's view takes it.
        window.focus(&self.focus, cx);
        m.separator().menu("Delete…", a("delete".into())).show(at, window, cx);
    }

    pub(super) fn on_chat_menu(&mut self, a: &ChatMenu, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(id) = a.chat.parse::<Uuid>() else { return };
        match a.op.as_ref() {
            "rename" => self.start_rename(id, window, cx),
            "pin" => self.toggle_pin(id, cx),
            "unfile" => { self.update(id, |c| c.folder = None); },
            "delete" => self.confirm_delete(vec![id], window, cx),
            "claude" => self.continue_in_claude(id, cx),
            "distill:now" => super::tell(kojiro_commons::proto::Req::Distill(id)),
            op @ ("distill:auto" | "distill:on" | "distill:off") => {
                let mode = match op { "distill:on" => Some(true), "distill:off" => Some(false), _ => None };
                if let Some(kojiro_commons::proto::Resp::Chat(Some(mut c))) = super::ask(kojiro_commons::proto::Req::Get(id)) {
                    c.distill = mode;
                    super::tell(kojiro_commons::proto::Req::Save(c));
                    self.flash(format!("Distillation: {}", match mode { Some(true) => "always", Some(false) => "never", None => "follows the distiller" }), cx);
                }
            }
            "cwd" => self.pick_cwd(id, window, cx),
            op => {
                if let Some(f) = op.strip_prefix("move:") {
                    let f = f.to_string();
                    self.update(id, |c| c.folder = Some(f.clone()));
                }
            }
        }
        cx.notify();
    }

    /// The chat continues in Claude Code, in its folder (picked first when it has none).
    fn continue_in_claude(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(kojiro_commons::proto::Resp::Chat(Some(mut c))) = super::ask(kojiro_commons::proto::Req::Get(id)) else { return };
        if c.cwd.is_none() {
            return self.flash("Pick its working folder first (chat menu › Working folder…)".into(), cx);
        }
        match kojiro_commons::claude::resume_target(&mut c, None).and_then(|(folder, path)| kojiro_commons::claude::open_in_terminal(&folder, &path)) {
            Ok(()) => {
                super::tell(kojiro_commons::proto::Req::Save(c));
                self.flash("Opened in Claude Code".into(), cx);
            }
            Err(e) => self.flash(format!("{e:#}"), cx),
        }
    }

    /// Sets the chat's working folder: its agent sessions start there, Claude Code continues there.
    fn pick_cwd(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = rx.await else { return };
            let Some(p) = paths.pop() else { return };
            if let Some(kojiro_commons::proto::Resp::Chat(Some(mut c))) = super::ask(kojiro_commons::proto::Req::Get(id)) {
                c.cwd = Some(p.to_string_lossy().into_owned());
                super::tell(kojiro_commons::proto::Req::Save(c));
                this.update(cx, |v, cx| v.flash(format!("Working folder: {}", p.display()), cx)).ok();
            }
        })
        .detach();
    }

    /// Long press: a held press on `id` opens its menu after [`LONG_PRESS`], unless it moves
    /// (a scroll) or lifts first.
    fn press_chat(&mut self, id: Uuid, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.side.presses += 1;
        let press = self.side.presses;
        self.side.hold = Some((id, at, press));
        self.side.held = false;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(LONG_PRESS).await;
            this.update_in(cx, |v, window, cx| {
                if let Some((id, at, p)) = v.side.hold.take_if(|h| h.2 == press) {
                    let _ = p;
                    v.side.held = true;
                    v.native_chat_menu(id, at, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Chat ids in the order the sidebar shows them.
    fn visible_ids(&self) -> Vec<Uuid> {
        self.side.entries.iter().filter_map(|e| match e {
            Entry::Chat { ix, .. } => self.chats.get(*ix).map(|c| c.id),
            _ => None,
        }).collect()
    }

    /// Plain click opens; ⌘-click (Ctrl elsewhere) toggles the chat in the selection; ⇧-click
    /// selects the range from the last picked chat.
    fn click_chat(&mut self, id: Uuid, m: Modifiers, cx: &mut Context<Self>) {
        let side = &mut self.side;
        if m.shift && let Some(a) = side.anchor {
            let ids = self.visible_ids();
            if let (Some(i), Some(j)) = (ids.iter().position(|x| *x == a), ids.iter().position(|x| *x == id)) {
                for x in &ids[i.min(j)..=i.max(j)] {
                    if !self.side.selected.contains(x) {
                        self.side.selected.push(*x);
                    }
                }
            }
        } else if m.secondary(cx) {
            match side.selected.iter().position(|x| *x == id) {
                Some(i) => drop(side.selected.remove(i)),
                None => side.selected.push(id),
            }
            side.anchor = Some(id);
        } else {
            side.selected.clear();
            side.anchor = Some(id);
            return self.open(Some(id), cx);
        }
        cx.notify();
    }

    pub(super) fn batch(&mut self, op: Batch, cx: &mut Context<Self>) {
        let ids = self.side.selected.clone();
        match op {
            Batch::Pin => {
                let on = !ids.iter().all(|id| self.chats.iter().any(|c| c.id == *id && c.pinned));
                for id in &ids {
                    self.update(*id, |c| c.pinned = on);
                }
            }
            Batch::Move(f) => {
                for id in &ids {
                    self.update(*id, |c| c.folder = f.clone());
                }
            }
            Batch::Export => return self.export_ids(ids, cx),
            Batch::Delete => {
                for id in &ids {
                    self.delete(*id, cx);
                }
                self.flash(format!("Deleted {} chats", ids.len()), cx);
            }
        }
        self.side.selected.clear();
        cx.notify();
    }

    /// Under the header while chats are selected: what can be done to all of them at once.
    fn batch_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let n = self.side.selected.len();
        let folders = self.set.folders.clone();
        let me = cx.entity();
        let act = |id: &'static str, icon: &'static str, tip: &'static str, op: Batch| {
            Button::new(id).ghost().with_size(px(24.)).icon(sf(icon)).tooltip(tip).on_click(cx.listener(move |v, _, _, cx| v.batch(op.clone(), cx)))
        };
        h_flex().mx_2().mb_1().px_2().h(px(30.)).gap_1().items_center().rounded_md().bg(t.colors.primary.opacity(0.14))
            .text_size(px(12.))
            .child(div().flex_1().child(format!("{n} selected")))
            .child(act("batch-pin", "pin", "Pin / unpin", Batch::Pin))
            .child(Button::new("batch-move").ghost().with_size(px(24.)).icon(sf("folder")).tooltip("Move to folder").dropdown_menu(move |mut m, _, _| {
                for f in &folders {
                    let (me, f) = (me.clone(), f.clone());
                    m = m.item(PopupMenuItem::new(f.clone()).on_click(move |_, _, cx| me.update(cx, |v, cx| v.batch(Batch::Move(Some(f.clone())), cx))));
                }
                let me = me.clone();
                m.separator().item(PopupMenuItem::new("No folder").on_click(move |_, _, cx| me.update(cx, |v, cx| v.batch(Batch::Move(None), cx))))
            }))
            .child(act("batch-export", "square.and.arrow.up", "Export as Markdown", Batch::Export))
            .child(Button::new("batch-delete").ghost().with_size(px(24.)).icon(sf("trash")).tooltip("Delete…")
                .on_click(cx.listener(|v, _, window, cx| v.confirm_delete(v.side.selected.clone(), window, cx))))
            .child(Button::new("batch-clear").ghost().with_size(px(24.)).icon(sf("xmark")).tooltip("Clear selection").on_click(cx.listener(|v, _, _, cx| {
                v.side.selected.clear();
                cx.notify();
            })))
            .into_any_element()
    }

    /// Fold / unfold a folder or section; remembered across launches.
    fn toggle_collapsed(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.side.collapsed.remove(&key) {
            self.side.collapsed.insert(key);
        }
        let mut s = self.set.clone();
        s.collapsed = self.side.collapsed.iter().cloned().collect();
        s.collapsed.sort();
        self.settings_changed(s, cx);
    }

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

    fn chat_row(&self, c: &Meta, indent: bool, edge: (bool, bool), cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let id = c.id;
        let active = self.cur == Some(id);
        let picked = self.side.selected.contains(&id);
        // Generating here, or a harness session still being written (it updates as it goes).
        let live = self.live.as_ref().is_some_and(|l| l.chat == id) || c.running();
        if self.side.renaming == Some(id) {
            return div().w_full().h(px(ROW)).flex().items_center().px_2().when(indent, |d| d.pl(px(28.))).child(Input::new(&self.side.rename).xsmall()).into_any_element();
        }
        let menu = chat_menu(cx.entity(), id, self.set.folders.clone());
        if self.form == super::form::Form::Phone {
            return self.phone_row(c, live, edge.0, edge.1, cx);
        }
        h_flex()
            .id(SharedString::from(format!("chat-{id}")))
            .group("row")
            .relative()
            .w_full()
            .h(px(ROW))
            .pl(px(if indent { 28. } else { 8. }))
            .pr_1()
            .gap_2()
            .items_center()
            .rounded_sm()
            .cursor_pointer()
            .text_color(if active { t.colors.foreground } else { t.colors.sidebar_foreground })
            .when(active, |d| d.bg(t.colors.sidebar_accent))
            .when(picked, |d| d.bg(t.colors.primary.opacity(0.18)))
            .hover(|s| s.bg(t.colors.sidebar_accent.opacity(0.6)))
            .when(active, |d| d.child(div().absolute().left_0().top(px(8.)).bottom(px(8.)).w(px(2.)).rounded_full().bg(t.colors.primary)))
            // Folder children: a vertical guide under the folder's chevron.
            .when(indent, |d| d.child(div().absolute().left(px(15.)).top_0().bottom_0().w(px(1.)).bg(t.colors.border)))
            .child(div().w(px(10.)).flex().justify_center().child(if picked {
                Icon::new(sf("checkmark")).with_size(px(10.)).text_color(t.colors.primary).into_any_element()
            } else if live {
                div().size(px(6.)).rounded_full().bg(t.colors.primary)
                    .with_animation(SharedString::from(format!("pulse-{id}")), Animation::new(Duration::from_millis(900)).repeat().with_easing(pulsating_between(0.3, 1.)), |d, a| d.opacity(a))
                    .into_any_element()
            } else {
                div().size(px(4.)).rounded_full().bg(t.colors.muted_foreground.opacity(0.6)).into_any_element()
            }))
            .child(div().flex_1().min_w_0().truncate().child(c.title.clone()))
            .child(
                div().text_size(px(11.)).text_color(t.colors.muted_foreground).group_hover("row", |s| s.invisible())
                    .child(ago(c.updated)),
            )
            .child(
                div().absolute().right_1().invisible().group_hover("row", |s| s.visible())
                    .child(Button::new(SharedString::from(format!("more-{id}"))).ghost().with_size(px(24.)).icon(sf("ellipsis")).dropdown_menu(menu.clone())),
            )
            .on_click(cx.listener(move |v, ev: &ClickEvent, _, cx| v.click_chat(id, ev.modifiers(), cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |v, e: &MouseDownEvent, w, cx| v.native_chat_menu(id, e.position, w, cx)))
            .into_any_element()
    }

    /// A drawer row, Claude-app style: the title on one line, the time faint on the right, a soft
    /// highlight on the open chat; held, its menu.
    fn phone_row(&self, c: &Meta, live: bool, _first: bool, _last: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let id = c.id;
        let open = self.cur == Some(id);
        div().w_full().h(px(PHONE_ROW)).px(px(10.)).py(px(2.)).child(
            h_flex()
                .id(SharedString::from(format!("chat-{id}")))
                .size_full()
                .px(px(12.))
                .gap_2()
                .items_center()
                .rounded(px(10.))
                .when(open, |d| d.bg(t.colors.muted))
                .cursor_pointer()
                .active(|s| s.bg(t.colors.muted.opacity(0.7)))
                .when(c.pinned, |d| d.child(sf("pin.fill").with_size(px(11.)).text_color(t.colors.muted_foreground)))
                .child(div().flex_1().min_w_0().truncate().text_size(px(16.)).text_color(if open { t.colors.foreground } else { t.colors.foreground.opacity(0.88) }).child(c.title.clone()))
                .child(div().flex_none().text_size(px(12.)).text_color(if live { t.colors.primary } else { t.colors.muted_foreground.opacity(0.8) }).child(if live { "typing…".to_string() } else { ago(c.updated).to_string() }))
                .on_mouse_down(MouseButton::Left, cx.listener(move |v, e: &MouseDownEvent, w, cx| v.press_chat(id, e.position, w, cx)))
                .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, _| {
                    if v.side.hold.is_some_and(|(_, at, _)| (e.position.x - at.x).abs() > px(8.) || (e.position.y - at.y).abs() > px(8.)) {
                        v.side.hold = None;
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.side.hold = None))
                .on_mouse_down(MouseButton::Right, cx.listener(move |v, e: &MouseDownEvent, w, cx| v.native_chat_menu(id, e.position, w, cx)))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if !std::mem::take(&mut v.side.held) {
                        v.open(Some(id), cx)
                    }
                })),
        )
        .into_any_element()
    }

    /// Flat, clone-free model of the list: indices into `self.chats`, rebuilt per frame in O(n).
    fn entries(&self, q: &str) -> Vec<Entry> {
        let hit = |c: &Meta| q.is_empty() || c.title.to_lowercase().contains(q);
        let mut out = vec![];
        // Searching unfolds everything, so matches are never hidden.
        let open = |key: &str| !q.is_empty() || !self.side.collapsed.contains(&format!("§{key}"));
        let pinned: Vec<usize> = (0..self.chats.len()).filter(|&i| self.chats[i].pinned && hit(&self.chats[i])).collect();
        if !pinned.is_empty() {
            let o = open("Pinned");
            out.push(Entry::Section { label: "Pinned", count: pinned.len(), open: o });
            if o {
                out.extend(pinned.into_iter().map(|ix| Entry::Chat { ix, indent: false }));
            }
        }
        // The settings' folders and every folder a chat is filed in (imports file themselves under
        // their harness: "Claude Code"), or those chats would show nowhere.
        let mut folders: Vec<String> = self.set.folders.clone();
        for c in self.chats.iter() {
            if let Some(f) = &c.folder
                && !folders.contains(f)
            {
                folders.push(f.clone());
            }
        }
        if !folders.is_empty() {
            out.push(Entry::Header("Folders".into()));
        }
        for f in &folders {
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
        // Date groups (chats are sorted newest first, so each group is contiguous).
        let mut groups: Vec<(&'static str, Vec<usize>)> = vec![];
        for (ix, c) in self.chats.iter().enumerate() {
            if c.folder.is_some() || c.pinned || c.via.is_some() || !hit(c) {
                continue;
            }
            let g = age(c.updated);
            match groups.last_mut() {
                Some((l, v)) if *l == g => v.push(ix),
                _ => groups.push((g, vec![ix])),
            }
        }
        for (label, ixs) in groups {
            let o = open(label);
            out.push(Entry::Section { label, count: ixs.len(), open: o });
            if o {
                out.extend(ixs.into_iter().map(|ix| Entry::Chat { ix, indent: false }));
            }
        }
        // Then each harness's sessions in a section of their own (newest first, like the rest).
        for h in [kojiro_commons::scan::Source::ClaudeCode.name(), kojiro_commons::scan::Source::Octomind.name()] {
            let ixs: Vec<usize> = (0..self.chats.len()).filter(|&i| {
                let c = &self.chats[i];
                c.via.as_deref() == Some(h) && c.folder.is_none() && !c.pinned && hit(c)
            }).collect();
            if ixs.is_empty() {
                continue;
            }
            let o = open(h);
            out.push(Entry::Section { label: h, count: ixs.len(), open: o });
            if o {
                out.extend(ixs.into_iter().map(|ix| Entry::Chat { ix, indent: false }));
            }
        }
        out
    }

    fn entry_el(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let entries = self.side.entries.clone();
        let e = &entries[i];
        let is_chat = |j: Option<usize>| j.and_then(|j| entries.get(j)).is_some_and(|e| matches!(e, Entry::Chat { .. }));
        let edge = (!is_chat(i.checked_sub(1)), !is_chat(Some(i + 1)));
        let t = cx.theme().clone();
        // Phone: folders read as iOS section headers (tap to collapse), in the uniform row slot.
        if self.form == super::form::Form::Phone && let Entry::Folder { name, count, open } = e {
            let fk = name.clone();
            return h_flex().id(SharedString::from(format!("folder-{name}"))).w_full().h(px(PHONE_ROW)).px(px(16.)).pb(px(6.)).items_end().gap_1().cursor_pointer()
                .text_size(px(13.)).text_color(t.colors.muted_foreground)
                .child(div().flex_1().child(name.to_uppercase()))
                .child(format!("{count}"))
                .child(Icon::new(if *open { sf("chevron.down") } else { sf("chevron.right") }).with_size(px(12.)))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.toggle_collapsed(fk.clone(), cx)
                }))
                .into_any_element();
        }
        if let Entry::Section { label, count, open } = e {
            let (key, open, phone) = (format!("§{label}"), *open, self.form == super::form::Form::Phone);
            let chevron = Icon::new(if open { sf("chevron.down") } else { sf("chevron.right") }).with_size(px(if phone { 12. } else { 11. }));
            return h_flex().id(SharedString::from(key.clone())).group("sec").w_full().cursor_pointer().gap_1().items_end()
                .text_color(t.colors.muted_foreground)
                .map(|d| if phone {
                    d.h(px(PHONE_ROW)).px(px(20.)).pb(px(7.)).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD)
                        .child(div().flex_1().child(label.to_uppercase())).child(format!("{count}"))
                        // A line-tall box, centred: a bare icon sat on the line's bottom edge, below the text.
                        .child(div().h(px(18.)).flex().items_center().child(chevron))
                } else {
                    d.h(px(ROW)).px(px(10.)).pb(px(6.)).text_size(px(12.)).hover(|s| s.text_color(t.colors.foreground))
                        .child(div().flex_1().child(*label))
                        // Count shows on hover, or always while folded (so you know what's inside).
                        .child(div().h(px(18.)).flex().items_center().when(open, |d| d.invisible().group_hover("sec", |s| s.visible())).child(format!("{count}")))
                        .child(div().h(px(18.)).flex().items_center().when(open, |d| d.invisible().group_hover("sec", |s| s.visible())).child(chevron))
                })
                .on_click(cx.listener(move |v, _, _, cx| v.toggle_collapsed(key.clone(), cx)))
                .into_any_element();
        }
        if self.form == super::form::Form::Phone && let Entry::Header(label) = e {
            return div().w_full().h(px(PHONE_ROW)).px(px(20.)).pb(px(7.)).flex().items_end()
                .text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(t.colors.muted_foreground)
                .child(label.to_uppercase()).into_any_element();
        }
        match e {
            Entry::Header(label) => div().w_full().h(px(ROW)).px(px(10.)).pt(px(12.)).text_size(px(12.)).text_color(t.colors.muted_foreground).child(label.clone()).into_any_element(),
            Entry::Section { .. } => unreachable!("handled above"),
            Entry::Chat { ix, indent } => self.chat_row(&self.chats[*ix], *indent, edge, cx),
            Entry::Folder { name, count, open } => {
                let (fk, f, e) = (name.clone(), name.clone(), cx.entity());
                h_flex()
                    .id(SharedString::from(format!("folder-{name}")))
                    .w_full()
                    .h(px(ROW))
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
                        v.toggle_collapsed(fk.clone(), cx)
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
        let phone = self.form == super::form::Form::Phone;
        let q = if self.side.filtering || phone { self.side.filter.read(cx).value().to_lowercase() } else { String::new() };
        let entries = self.entries(&q);
        self.side.entries = std::rc::Rc::new(entries);
        let n = self.side.entries.len();
        let list = uniform_list(
            "chat-list",
            n,
            cx.processor(|v: &mut Kojiro, range: std::ops::Range<usize>, _w, cx| {
                range.map(|i| v.entry_el(i, cx)).collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .track_scroll(&self.side.scroll)
        .when(!phone, |d| d.px_1())
        .pb_2();
        v_flex()
            .size_full()
            .key_context("Sidebar")
            .track_focus(&self.side.focus)
            // Desktop: clicking the pane focuses it for ⌘F. (On phone it would steal the search field's focus.)
            .when(!phone, |d| d.on_mouse_down(MouseButton::Left, cx.listener(|v, _, w, cx| v.side.focus.focus(w, cx))))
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
            .text_size(px(14.))
            .when(phone, |d| d.bg(t.colors.background).relative().child(
                // The drawer's top: search, then a new chat (clear of the traffic lights on a Mac).
                v_flex().w_full().pt(px(if cfg!(target_os = "macos") { 40. } else { 12. })).px(px(14.)).pb(px(6.)).gap_2()
                    .child(super::liquid(h_flex().id("search-pill").w_full().h(px(42.)).px(px(14.)).gap_1p5().items_center().rounded_full().cursor_text(), &t)
                        .child(Icon::new(sf("magnifyingglass")).with_size(px(16.)).text_color(t.colors.muted_foreground))
                        .child(div().flex_1().min_w_0().child(Input::new(&self.side.filter).appearance(false).cleanable(true).text_size(px(16.))))
                        .on_click(cx.listener(|v, _, w, cx| v.side.filter.update(cx, |s, cx| s.focus(w, cx)))))
                    .child(h_flex().id("drawer-new").h(px(42.)).px(px(10.)).gap_2().items_center().rounded(px(10.)).cursor_pointer().text_size(px(16.))
                        .active(|s| s.bg(t.colors.muted))
                        .child(Icon::new(sf("square.and.pencil")).with_size(px(17.)).text_color(t.colors.primary))
                        .child("New chat")
                        .on_click(cx.listener(|v, _, _, cx| v.open(None, cx)))),
            ))
            .when(!phone, |d| d.child(
                // Sits under the traffic lights: same colour as the sidebar, draggable like a title bar.
                super::titlebar(h_flex().id("side-strip").h(px(38.)).pl(px(if cfg!(target_os = "macos") { 78. } else { 8. })).pr_1().items_center().justify_between().window_control_area(WindowControlArea::Drag))
                    .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.colors.muted_foreground).child("CHATS"))
                    .child(
                        h_flex().gap_0p5()
                            .when(self.form.touch(), |d| d.child(Button::new("gear").ghost().with_size(px(28.)).icon(sf("gearshape")).on_click(cx.listener(|v, _, w, cx| v.open_settings(w, cx)))))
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
            ))
            .when(!self.side.selected.is_empty() && !phone, |d| d.child(self.batch_bar(cx)))
            .children(self.found.as_ref().filter(|_| !self.set.hide_found).map(|(_, label)| {
                v_flex().mx(px(if phone { 16. } else { 8. })).mb_2().p(px(if phone { 12. } else { 8. })).gap_1p5()
                    .rounded(px(if phone { 12. } else { 6. })).bg(if phone { t.colors.muted } else { t.colors.sidebar_accent.opacity(0.5) })
                    .text_size(px(if phone { 14. } else { 11. }))
                    .child(h_flex().gap_1p5().items_center().child(sf("tray.and.arrow.down").with_size(px(13.)).text_color(t.colors.primary)).child("Found conversations"))
                    .child(div().text_color(t.colors.muted_foreground).child(label.clone()))
                    .child(h_flex().gap_1()
                        .child(Button::new("found-review").small().primary().label("Review").on_click(cx.listener(|v, _, _, cx| v.review_found(cx))))
                        .child(Button::new("found-import").small().ghost().label("Import all").on_click(cx.listener(|v, _, _, cx| v.import_found(cx))))
                        .child(Button::new("found-dismiss").small().ghost().label("Dismiss").tooltip("Hide for good (bring back from the command palette)").on_click(cx.listener(|v, _, _, cx| {
                            let mut s = v.set.clone();
                            s.hide_found = true;
                            v.settings_changed(s, cx);
                            v.flash("Banner hidden · ⇧⌘L › “Found conversations” to review or show it again".into(), cx);
                        }))))
                    .with_animation("found-in", Animation::new(std::time::Duration::from_millis(260)).with_easing(ease_out_quint()), |d, t| d.opacity(t).relative().top(px(-8. * (1. - t))))
            }))
            .when(self.side.filtering, |d| d.child(div().px_2().pb_1().child(Input::new(&self.side.filter).xsmall().cleanable(true).prefix(Icon::new(sf("magnifyingglass")).with_size(px(15.))))))
            .children(self.side.new_folder.as_ref().map(|i| div().px_2().pb_1().child(Input::new(i).xsmall())))
            .child(if n == 0 {
                div().p_4().text_xs().text_color(t.colors.muted_foreground).child(if q.is_empty() { "No chats yet." } else { "No matches." }).into_any_element()
            } else {
                // Rubber band at both ends, as macOS and iOS lists do.
                // The wrapper takes the column's remaining height; the list fills it (a bare
                // `flex_1` list inside a plain div collapsed to nothing).
                div().flex_1().min_h_0().w_full().child(gpui_kit::base::ScrollBounce::new("chat-list-bounce", &self.side.scroll, list.size_full())).into_any_element()
            })
            // The drawer's foot: settings, the knowledge folders, the provider.
            .when(phone, |d| d.child(
                h_flex().w_full().flex_none().px(px(14.)).pt(px(8.)).pb(px(22.)).gap_2().items_center().border_t_1().border_color(t.colors.border.opacity(0.5))
                    .child(super::liquid(div().id("drawer-settings").size(px(40.)).rounded_full().flex().items_center().justify_center().cursor_pointer().text_color(t.colors.primary), &t)
                        .child(Icon::new(sf("gearshape")).with_size(px(17.)))
                        .on_click(cx.listener(|v, _, w, cx| v.open_settings(w, cx))))
                    .child(super::liquid(div().id("drawer-files").size(px(40.)).rounded_full().flex().items_center().justify_center().cursor_pointer().text_color(t.colors.primary), &t)
                        .child(Icon::new(sf("books.vertical")).with_size(px(17.)))
                        .on_click(cx.listener(|v, w2, w, cx| { let _ = w2; v.run(super::Cmd::Files, w, cx) })))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).text_color(t.colors.muted_foreground).child(self.set.provider().map_or("No provider".to_string(), |p| p.name.clone()))),
            ))
    }
}
