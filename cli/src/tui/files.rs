//! The Files view: every knowledge folder as a tree, with how far each file was read, and the
//! choice of what to read (folders added on demand read nothing until asked).

use std::collections::HashSet;

use kojiro_commons::db::{DocFile, RootStatus};

use super::*;

/// One row of the tree.
#[derive(Clone)]
pub(super) enum Node {
    Root(RootStatus),
    /// A folder: root, path inside it, depth, (files, read, queued) under it.
    Folder { root: String, path: String, depth: usize, files: usize, read: usize, queued: usize },
    File { root: String, file: DocFile, depth: usize },
}

/// The view's state: the roots, their files, which folders are open, the cursor.
#[derive(Default)]
pub(super) struct Files {
    pub(super) roots: Vec<(RootStatus, Vec<DocFile>)>,
    /// Open folders and roots, as `root/path`.
    open: HashSet<String>,
    pub(super) sel: usize,
    loaded: Option<Instant>,
    /// The picked file's first page, when it was read: (doc, text).
    preview: Option<(Uuid, String)>,
}

fn key(root: &str, path: &str) -> String {
    format!("{root}/{path}")
}

impl Files {
    /// The visible rows: open roots and folders show what is in them.
    pub(super) fn rows(&self) -> Vec<Node> {
        let mut out = vec![];
        for (r, files) in &self.roots {
            out.push(Node::Root(r.clone()));
            if !self.open.contains(&key(&r.name, "")) {
                continue;
            }
            let mut folders_done: HashSet<String> = HashSet::new();
            for f in files {
                let parts: Vec<&str> = f.rel.split('/').collect();
                // Each folder on the way, once, and only when its parent is open.
                let mut visible = true;
                for depth in 0..parts.len() - 1 {
                    let path = parts[..=depth].join("/");
                    if !visible {
                        break;
                    }
                    if folders_done.insert(path.clone()) {
                        let under: Vec<&DocFile> = files.iter().filter(|x| x.rel.starts_with(&format!("{path}/"))).collect();
                        out.push(Node::Folder {
                            root: r.name.clone(),
                            path: path.clone(),
                            depth: depth + 1,
                            files: under.len(),
                            read: under.iter().filter(|x| x.pages > 0 && x.read >= x.pages).count(),
                            queued: under.iter().filter(|x| x.queued).count(),
                        });
                    }
                    visible = self.open.contains(&key(&r.name, &path));
                }
                if visible {
                    out.push(Node::File { root: r.name.clone(), file: f.clone(), depth: parts.len() });
                }
            }
        }
        out
    }
}

impl App {
    /// Roots and their files, again (every few seconds while the view is open: reading moves on).
    pub(super) fn load_files(&mut self) {
        let roots = match self.ask(Req::Roots) {
            Some(Resp::Roots(r)) => r,
            _ => return,
        };
        let mut all = vec![];
        for r in roots {
            let files = match self.ask(Req::Files(r.name.clone())) {
                Some(Resp::Files(f)) => f,
                _ => vec![],
            };
            all.push((r, files));
        }
        // Roots start open when there is only one.
        if self.explorer.loaded.is_none() && all.len() == 1 {
            self.explorer.open.insert(key(&all[0].0.name, ""));
        }
        self.explorer.roots = all;
        self.explorer.loaded = Some(Instant::now());
    }

    pub(super) fn refresh_files(&mut self) {
        if self.explorer.loaded.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            self.load_files();
        }
    }

    fn picked_node(&self) -> Option<Node> {
        self.explorer.rows().into_iter().nth(self.explorer.sel)
    }

    pub(super) fn on_key_files(&mut self, code: KeyCode) {
        let n = self.explorer.rows().len();
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.pick_file((self.explorer.sel + 1).min(n.saturating_sub(1))),
            KeyCode::Char('k') | KeyCode::Up => self.pick_file(self.explorer.sel.saturating_sub(1)),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.toggle_node(Some(true)),
            KeyCode::Left | KeyCode::Char('h') => self.toggle_node(Some(false)),
            KeyCode::Char(' ') => self.toggle_node(None),
            KeyCode::Char('r') => self.queue_node(true),
            KeyCode::Char('s') => self.queue_node(false),
            KeyCode::Char('O') => self.open_node_file(),
            KeyCode::Char('@') => self.reference_node(),
            // `n`: rename the folder under the cursor (the command, ready to finish in the prompt).
            KeyCode::Char('n') => {
                if let Some(Node::Root(r)) = self.picked_node() {
                    self.input = format!("/rename-folder {} → ", r.name);
                    (self.tab, self.focus) = (Tab::Chats, Focus::Compose);
                }
            }
            _ => {}
        }
    }

    /// `@`: the file under the cursor as a reference in the next message (back in the chat).
    fn reference_node(&mut self) {
        let Some(Node::File { file, .. }) = self.picked_node() else { return };
        let name = file.rel.rsplit('/').next().unwrap_or(&file.rel).to_string();
        if !self.input.is_empty() && !self.input.ends_with(char::is_whitespace) {
            self.input.push(' ');
        }
        self.input += &kojiro_commons::prompt::reference("doc", file.id, &name);
        self.input.push(' ');
        (self.tab, self.focus) = (Tab::Chats, Focus::Compose);
    }

    pub(super) fn pick_file(&mut self, i: usize) {
        self.explorer.sel = i;
        self.explorer.preview = None;
        if let Some(Node::File { file, .. }) = self.picked_node()
            && file.read > 0
            && let Some(Resp::Text(t)) = self.ask(Req::Page { doc: file.id, page: 1 })
        {
            self.explorer.preview = Some((file.id, t));
        }
    }

    /// Opens (`Some(true)`), closes (`Some(false)`) or flips a root or folder; on a file, Enter
    /// previews it.
    fn toggle_node(&mut self, open: Option<bool>) {
        let k = match self.picked_node() {
            Some(Node::Root(r)) => key(&r.name, ""),
            Some(Node::Folder { root, path, .. }) => key(&root, &path),
            Some(Node::File { .. }) => return self.pick_file(self.explorer.sel),
            None => return,
        };
        let now = self.explorer.open.contains(&k);
        if open.unwrap_or(!now) {
            self.explorer.open.insert(k);
        } else {
            self.explorer.open.remove(&k);
        }
    }

    /// `r` / `s`: read or stop reading the file, folder or root under the cursor.
    fn queue_node(&mut self, on: bool) {
        let (root, path, what) = match self.picked_node() {
            Some(Node::Root(r)) => (r.name.clone(), None, format!("all of {}", r.name)),
            Some(Node::Folder { root, path, .. }) => (root, Some(path.clone()), path),
            Some(Node::File { root, file, .. }) => (root, Some(file.rel.clone()), file.rel),
            None => return,
        };
        if self.ask(Req::Queue { root, path, on }).is_some() {
            self.note(if on { format!("reading {what}") } else { format!("not reading {what}") }, if on { t().ok } else { t().dim });
            self.load_files();
        }
    }

    fn open_node_file(&mut self) {
        if let Some(Node::File { file, .. }) = self.picked_node()
            && let Some(Resp::Text(path)) = self.ask(Req::DocPath(file.id))
        {
            let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
            std::process::Command::new(opener).arg(path).spawn().ok();
        }
    }

    pub(super) fn view_files(&mut self, w: u16, h: u16) -> Vec<AnyElement<'static>> {
        self.refresh_files();
        let rows = self.explorer.rows();
        self.explorer.sel = self.explorer.sel.min(rows.len().saturating_sub(1));
        let list_w = (w * 11 / 20).clamp(40, 90);
        let inner = list_w.saturating_sub(4) as usize;
        let body = h.saturating_sub(2) as usize;
        let start = self.explorer.sel.saturating_sub(body.saturating_sub(1));
        let mut clicks = vec![];
        let list: Vec<AnyElement<'static>> = if rows.is_empty() {
            vec![empty_state("No knowledge folders", "the palette's “Add a knowledge folder” adds one; its files are read only when you ask")]
        } else {
            rows.iter()
                .enumerate()
                .skip(start)
                .take(body)
                .map(|(i, node)| {
                    let on = i == self.explorer.sel;
                    clicks.push((0, 1 + (i - start) as u16, list_w, 2 + (i - start) as u16, Action::FileRow(i)));
                    let (indent, mark, name, meta, color) = match node {
                        Node::Root(r) => {
                            let open = self.explorer.open.contains(&key(&r.name, ""));
                            let meta = if r.on_demand { format!("{} of {} asked for", r.queued, r.docs) } else { format!("{} files", r.docs) };
                            (0, if open { "▾ " } else { "▸ " }.to_string(), r.name.clone(), meta, t().accent)
                        }
                        Node::Folder { root, path, depth, files, read, queued } => {
                            let open = self.explorer.open.contains(&key(root, path));
                            let name = path.rsplit('/').next().unwrap_or(path).to_string();
                            (*depth, if open { "▾ " } else { "▸ " }.to_string(), format!("{name}/"), format!("{read}/{files} read · {queued} asked"), t().fg)
                        }
                        Node::File { file, depth, .. } => {
                            let (mark, color) = file_mark(file);
                            let name = file.rel.rsplit('/').next().unwrap_or(&file.rel).to_string();
                            let meta = if file.errors > 0 { format!("{}/{} · {} failed", file.read, file.pages, file.errors) } else { format!("{}/{} pages", file.read, file.pages) };
                            let _ = color;
                            (*depth, format!("{mark} "), name, meta, t().fg)
                        }
                    };
                    let pad = "  ".repeat(indent);
                    let left = format!("{pad}{mark}");
                    let name = fit(&name, inner.saturating_sub(left.chars().count() + meta.chars().count() + 2));
                    let gap = inner.saturating_sub(left.chars().count() + name.chars().count() + meta.chars().count());
                    let mark_color = match node {
                        Node::File { file, .. } => file_mark(file).1,
                        _ => t().dim,
                    };
                    spans(vec![select_bar(on), Styled::new(left, mark_color), Styled::new(name, color).bold(), Styled::new(" ".repeat(gap), t().fg), Styled::new(meta, t().dim)], on.then_some(t().selected))
                })
                .collect()
        };
        self.regions.extend(clicks);
        let left = panel("Files", Some("r read · s skip · O open · @ reference · n rename".into()), true, list_w, h, list);
        let right_w = w.saturating_sub(list_w + 1);
        let (title, lines): (String, Vec<Row>) = match rows.get(self.explorer.sel) {
            Some(Node::File { file, .. }) => {
                let status = match file_mark(file).0 {
                    "●" => "read",
                    "◐" => "being read",
                    _ => "not asked for · r reads it",
                };
                let mut out = vec![vec![Styled::new(format!("{} · {} pages · {}", file.kind, file.pages, status), t().dim)], vec![]];
                match &self.explorer.preview {
                    Some((id, text)) if *id == file.id => out.extend(md_lines(text, right_w.saturating_sub(4) as usize)),
                    _ => out.push(vec![Styled::new("Nothing read yet.", t().dim)]),
                }
                (file.rel.clone(), out)
            }
            Some(Node::Folder { path, files, read, queued, .. }) => (format!("{path}/"), vec![vec![Styled::new(format!("{files} files · {read} read · {queued} asked for · r reads them all, s stops"), t().dim)]]),
            Some(Node::Root(r)) => (
                r.name.clone(),
                vec![
                    vec![Styled::new(r.path.clone(), t().dim)],
                    vec![],
                    vec![Styled::new(format!("{} files, {} pages · {} pages read", r.docs, r.pages, r.text + r.vision + r.wanted), t().fg)],
                    vec![Styled::new(if r.on_demand { "On demand: files are read when you ask (r on a file or folder)." } else { "Every file is read in the background." }, t().dim)],
                ],
            ),
            None => ("Files".into(), vec![]),
        };
        let shown = lines.into_iter().take(h.saturating_sub(2) as usize).map(|r| spans(r, None)).collect();
        vec![left, panel(&title, None, false, right_w, h, shown)]
    }
}

/// ● read, ◐ being read, ◑ partly read and no longer asked for, ○ not asked for.
fn file_mark(f: &DocFile) -> (&'static str, Color) {
    if f.pages > 0 && f.read >= f.pages {
        ("●", t().ok)
    } else if f.queued {
        ("◐", t().warn)
    } else if f.read > 0 {
        ("◑", t().dim)
    } else {
        ("○", t().dim)
    }
}
