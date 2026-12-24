//! Files: the knowledge folders as a tree (gpui-component's `Tree`), with how far each file was
//! read, and the choice of what to read. Folders are added on demand: their files are listed and
//! read only when asked for (right-click › Read, on a file, a folder or the whole root).

use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use gpui_kit::{
    component::{ActiveTheme, Sizable, WindowExt, h_flex, list::ListItem, native_menu::NativeMenu, tree::{TreeEvent, TreeItem, TreeState, tree}, v_flex},
    prelude::FluentBuilder,
    *,
};
use kojiro_commons::{
    db::{DocFile, RootStatus},
    proto::{Req, Resp},
};

use super::{Kojiro, ask, sf::sf};

/// A menu entry of the Files tree, as an action (native menus dispatch actions).
#[derive(Action, Clone, PartialEq, Eq, serde::Deserialize)]
#[action(namespace = kojiro, no_json)]
pub struct FileMenu {
    pub root: SharedString,
    /// Path inside the root (a file or folder); empty for the whole root.
    pub path: SharedString,
    /// `read`, `skip`, `open` (the file, in the system viewer), `reference` (in the next
    /// message), `remove` (the root).
    pub op: SharedString,
}

pub struct FilesView {
    state: Entity<TreeState>,
    data: Vec<(RootStatus, Vec<DocFile>)>,
    loaded: Option<Instant>,
    /// Folders you opened or closed, by item id; roots start open.
    open: HashMap<SharedString, bool>,
}

impl FilesView {
    pub fn new(cx: &mut Context<Kojiro>) -> (Self, Subscription) {
        let state = cx.new(|cx| TreeState::new(cx));
        let sub = cx.subscribe(&state, |v: &mut Kojiro, _, ev: &TreeEvent, _| match ev {
            TreeEvent::Expanded(id) => drop(v.files_view.open.insert(id.clone(), true)),
            TreeEvent::Collapsed(id) => drop(v.files_view.open.insert(id.clone(), false)),
        });
        (Self { state, data: vec![], loaded: None, open: HashMap::new() }, sub)
    }

    /// Every indexed document: (root, file).
    pub fn docs(&self) -> impl Iterator<Item = (&str, &DocFile)> {
        self.data.iter().flat_map(|(r, f)| f.iter().map(move |f| (r.name.as_str(), f)))
    }

    /// The roots and their files, again when `force` or every few seconds (reading moves on).
    pub fn refresh(&mut self, force: bool, cx: &mut App) {
        if !force && self.loaded.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return;
        }
        self.loaded = Some(Instant::now());
        let Some(Resp::Roots(roots)) = ask(Req::Roots) else { return };
        let data: Vec<(RootStatus, Vec<DocFile>)> = roots
            .into_iter()
            .map(|r| {
                let files = match ask(Req::Files(r.name.clone())) {
                    Some(Resp::Files(f)) => f,
                    _ => vec![],
                };
                (r, files)
            })
            .collect();
        if data.iter().map(|(r, f)| (r.name.clone(), f.clone())).collect::<Vec<_>>() == self.data.iter().map(|(r, f)| (r.name.clone(), f.clone())).collect::<Vec<_>>() && !force {
            return;
        }
        self.data = data;
        let items = self.data.iter().map(|(r, files)| {
            let id: SharedString = format!("r:{}", r.name).into();
            let open = self.open.get(&id).copied().unwrap_or(true);
            TreeItem::new(id, r.name.clone()).children(level(&r.name, "", &files.iter().collect::<Vec<_>>(), &self.open)).expanded(open)
        });
        let items: Vec<TreeItem> = items.collect();
        self.state.update(cx, |s, cx| s.set_items(items, cx));
    }

    /// (files, read, queued) under a folder of a root.
    fn counts(&self, root: &str, path: &str) -> (usize, usize, usize) {
        let Some((_, files)) = self.data.iter().find(|(r, _)| r.name == root) else { return (0, 0, 0) };
        let under: Vec<&DocFile> = files.iter().filter(|f| path.is_empty() || f.rel.starts_with(&format!("{path}/"))).collect();
        (under.len(), under.iter().filter(|f| done(f)).count(), under.iter().filter(|f| f.queued).count())
    }
}

fn done(f: &DocFile) -> bool {
    f.pages > 0 && f.read >= f.pages
}

/// One level of the tree under `prefix`: its folders (sorted), then its files.
fn level(root: &str, prefix: &str, files: &[&DocFile], open: &HashMap<SharedString, bool>) -> Vec<TreeItem> {
    let mut folders: BTreeMap<&str, Vec<&DocFile>> = BTreeMap::new();
    let mut here = vec![];
    for f in files {
        let rest = f.rel[prefix.len()..].trim_start_matches('/');
        match rest.split_once('/') {
            Some((dir, _)) => folders.entry(dir).or_default().push(f),
            None => here.push(*f),
        }
    }
    let mut out: Vec<TreeItem> = folders
        .into_iter()
        .map(|(dir, inside)| {
            let path = if prefix.is_empty() { dir.to_string() } else { format!("{prefix}/{dir}") };
            let id: SharedString = format!("d:{root}\t{path}").into();
            let is_open = open.get(&id).copied().unwrap_or(false);
            TreeItem::new(id, dir.to_string()).children(level(root, &path, &inside, open)).expanded(is_open)
        })
        .collect();
    out.extend(here.into_iter().map(|f| TreeItem::new(format!("f:{}", f.id), f.rel.rsplit('/').next().unwrap_or(&f.rel).to_string())));
    out
}

impl Kojiro {
    pub(super) fn on_file_menu(&mut self, a: &FileMenu, window: &mut Window, cx: &mut Context<Self>) {
        let (root, path) = (a.root.to_string(), Some(a.path.to_string()).filter(|p| !p.is_empty()));
        match a.op.as_ref() {
            op @ ("read" | "skip") => {
                super::tell(Req::Queue { root, path, on: op == "read" });
                self.files_view.refresh(true, cx);
            }
            "open" => {
                if let Some((_, f)) = self.files_view.data.iter().find(|(r, _)| r.name == a.root.as_ref()).and_then(|(r, fs)| fs.iter().find(|f| Some(&f.rel) == path.as_ref()).map(|f| (r, f)))
                    && let Some(Resp::Text(p)) = ask(Req::DocPath(f.id))
                {
                    cx.open_with_system(std::path::Path::new(&p));
                }
            }
            "reference" => {
                if let Some(f) = self.files_view.data.iter().find(|(r, _)| r.name == a.root.as_ref()).and_then(|(_, fs)| fs.iter().find(|f| Some(&f.rel) == path.as_ref())) {
                    let (id, name) = (f.id, f.rel.rsplit('/').next().unwrap_or(&f.rel).to_string());
                    self.reference_doc(id, &name, window, cx);
                }
            }
            "rename" => {
                let old = root.clone();
                let input = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).default_value(old.clone()));
                input.update(cx, |s, cx| s.focus(window, cx));
                let me = cx.entity();
                window.open_alert_dialog(cx, move |d, _, _| {
                    let (old, input, me) = (old.clone(), input.clone(), me.clone());
                    d.title(format!("Rename {old}"))
                        .child(gpui_kit::component::input::Input::new(&input))
                        .confirm()
                        .ok_text("Rename")
                        .on_ok(move |_, _, cx| {
                            let new = input.read(cx).value().trim().to_string();
                            if !new.is_empty() && new != old {
                                let err = match ask(Req::RenameRoot(old.clone(), new)) {
                                    Some(Resp::Err(e)) => Some(e),
                                    _ => None,
                                };
                                me.update(cx, |v: &mut Kojiro, cx| {
                                    if let Some(e) = err {
                                        v.flash(e, cx);
                                    }
                                    v.files_view.refresh(true, cx);
                                    cx.notify();
                                });
                            }
                            true
                        })
                });
            }
            "remove" => {
                let name = root.clone();
                window.open_alert_dialog(cx, move |d, _, _| {
                    let name = name.clone();
                    d.title(format!("Stop indexing {name}?"))
                        .description("What was read from it is dropped (transcriptions and vectors); the files stay where they are.")
                        .confirm()
                        .ok_text("Remove")
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            super::tell(Req::RemoveRoot(name.clone()));
                            let _ = cx;
                            true
                        })
                });
            }
            _ => {}
        }
        cx.notify();
    }

    /// Adds a knowledge folder, on demand: its files are listed, none is read yet.
    pub(super) fn add_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Add".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = rx.await else { return };
            let Some(p) = paths.pop() else { return };
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "folder".into());
            super::tell(Req::AddRoot { name, path: p.to_string_lossy().into_owned(), on_demand: true });
            // The kernel lists the files in the background: look again shortly.
            cx.background_executor().timer(Duration::from_millis(800)).await;
            this.update(cx, |v, cx| {
                v.files_view.refresh(true, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// What a tree row shows: its root, path, file (for files), and (files, read, queued) under it.
type RowInfo = (String, String, Option<DocFile>, (usize, usize, usize));

/// The Files panel of the side pane.
pub fn panel(v: &Kojiro, cx: &mut Context<Kojiro>) -> AnyElement {
    let t = cx.theme().clone();
    let me = cx.entity().downgrade();
    // What each row needs, by item id: computed here, read in the row closure.
    let mut info: HashMap<SharedString, RowInfo> = HashMap::new();
    for (r, files) in &v.files_view.data {
        info.insert(format!("r:{}", r.name).into(), (r.name.clone(), String::new(), None, v.files_view.counts(&r.name, "")));
        for f in files {
            info.insert(format!("f:{}", f.id).into(), (r.name.clone(), f.rel.clone(), Some(f.clone()), (1, done(f) as usize, f.queued as usize)));
            let mut path = String::new();
            for part in f.rel.split('/').collect::<Vec<_>>().split_last().map(|(_, dirs)| dirs.to_vec()).unwrap_or_default() {
                path = if path.is_empty() { part.to_string() } else { format!("{path}/{part}") };
                let id: SharedString = format!("d:{}\t{path}", r.name).into();
                info.entry(id).or_insert_with(|| (r.name.clone(), path.clone(), None, v.files_view.counts(&r.name, &path)));
            }
        }
    }
    let rows = tree(&v.files_view.state, move |ix, entry, _selected, _, cx| {
        let t = cx.theme();
        let item = entry.item();
        let kind: &'static str = match item.id.split_once(':').map_or("", |(k, _)| k) {
            "r" => "r",
            "d" => "d",
            _ => "f",
        };
        let (root, path, file, (n, read, queued)) = info.get(&item.id).cloned().unwrap_or_default();
        let row = ListItem::new(ix).pl(px(6. + 14. * entry.depth() as f32)).pr_2().py(px(3.)).rounded_md().text_xs();
        let (mark, color, meta) = match &file {
            Some(f) if done(f) => ("●", t.colors.success, format!("{}/{}", f.read, f.pages)),
            Some(f) if f.queued => ("◐", t.colors.warning, format!("{}/{}", f.read, f.pages)),
            Some(f) => ("○", t.colors.muted_foreground, format!("{}/{}", f.read, f.pages)),
            None => ("", t.colors.muted_foreground, format!("{read}/{n} read · {queued} asked")),
        };
        let menu_root: SharedString = root.clone().into();
        let menu_path: SharedString = path.clone().into();
        let is_file = file.is_some();
        let me = me.clone();
        let me2 = me.clone();
        let open_doc = file.as_ref().filter(|f| f.read > 0).map(|f| f.id);
        row.child(
            h_flex().gap_1p5().items_center().w_full().min_w_0()
                .when(!is_file, |d| d.child(sf(if entry.is_expanded() { "chevron.down" } else { "chevron.right" }).with_size(px(10.))))
                .when(kind == "r", |d| d.child(sf("books.vertical").with_size(px(12.)).text_color(t.colors.primary)))
                .when(kind == "d", |d| d.child(sf("folder").with_size(px(12.)).text_color(t.colors.muted_foreground)))
                .when(is_file, |d| d.child(div().w(px(10.)).flex_none().text_color(color).child(mark)))
                .child(div().flex_1().truncate().text_color(if kind == "r" { t.colors.foreground } else { t.colors.foreground.opacity(0.85) }).child(item.label.clone()))
                .child(div().flex_none().text_color(t.colors.muted_foreground).child(meta)),
        )
        .on_click(move |_, _, cx| {
            if let Some(doc) = open_doc {
                me.update(cx, |v, cx| v.open_doc(doc, 1, cx)).ok();
            }
        })
        .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
            let a = |op: &str| -> Box<dyn Action> { Box::new(FileMenu { root: menu_root.clone(), path: menu_path.clone(), op: op.to_string().into() }) };
            let mut m = NativeMenu::new().menu(if is_file { "Read" } else { "Read everything here" }, a("read")).menu("Stop reading", a("skip"));
            if is_file {
                m = m.separator().menu("Reference in next message", a("reference")).menu("Open", a("open"));
            }
            if kind == "r" {
                m = m.separator().menu("Rename…", a("rename")).menu("Remove folder…", a("remove"));
            }
            // The menu dispatches its action from the focused element: focus the app's view, whose
            // handlers take it.
            me2.update(cx, |v, cx| v.focus.focus(window, cx)).ok();
            m.show(e.position, window, cx);
        })
    });
    v_flex()
        .size_full()
        .child(
            super::titlebar(h_flex().id("files-strip").h(px(38.)).px_3().items_center().justify_between().text_size(px(11.)).text_color(t.colors.muted_foreground).window_control_area(WindowControlArea::Drag))
                .child("Knowledge folders · right-click to read")
                .child(
                    div().id("add-root").cursor_pointer().text_color(t.colors.primary).child(sf("plus").with_size(px(14.)))
                        .on_click(cx.listener(|v, _, w, cx| v.add_root(w, cx))),
                ),
        )
        .child(if v.files_view.data.is_empty() {
            div().p_4().text_sm().text_color(t.colors.muted_foreground).child("No knowledge folders yet. + adds one; its files are read only when you ask.").into_any_element()
        } else {
            div().flex_1().min_h_0().px_1().pb_2().child(rows).into_any_element()
        })
        .into_any_element()
}
