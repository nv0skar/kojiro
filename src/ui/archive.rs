//! Import / export / pin / layout commands wired to the UI.

use gpui_kit::*;
use uuid::Uuid;

use super::{Kojiro, RT, ask, link, tell};
use kojiro_commons::proto::{Req, Resp};
use crate::{io, store::Chat};

impl Kojiro {
    /// Transient message in the status bar (Zed-style), cleared after a few seconds.
    pub(super) fn flash(&mut self, msg: String, cx: &mut Context<Self>) {
        self.flash = Some(msg.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(6)).await;
            this.update(cx, |v, cx| {
                if v.flash.as_deref() == Some(msg.as_str()) {
                    v.flash = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Import `.md` (knowledge-base format), kojiro `.json`, or whole folders. Same ids replace.
    pub(super) fn import_chats(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: true, multiple: true, prompt: Some("Import".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let res = cx.background_executor().spawn(async move { io::import(&paths) }).await;
            this.update(cx, |v, cx| {
                let msg = match res {
                    Ok(chats) => format!("Import: {}", v.merge(chats)),
                    Err(e) => format!("Import failed: {e:#}"),
                };
                v.flash(msg, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Merge imported chats (dedupe + conflict resolution in `io::merge`) and save what changed.
    /// Imports carry stable ids, so only the chats they share ids with are fetched.
    pub(super) fn merge(&mut self, chats: Vec<Chat>) -> io::MergeStats {
        let known: Vec<Uuid> = chats.iter().map(|c| c.id).filter(|id| self.chats.iter().any(|m| m.id == *id)).collect();
        let existing: Vec<Chat> = known.into_iter().filter_map(|id| self.load(id).cloned()).collect();
        let (changed, stats) = io::merge(&existing, chats);
        for c in changed {
            self.save(c);
        }
        stats
    }

    /// The harness conversations the kernel found and that aren't imported yet (it rescans every
    /// minute and announces changes with `Event::Found`).
    pub(super) fn load_found(&mut self, cx: &mut Context<Self>) {
        let new = match ask(Req::Found) {
            Some(Resp::Chats(c)) => c,
            _ => return,
        };
        if new.is_empty() {
            self.found = None;
            return;
        }
        let mut by: std::collections::BTreeMap<String, usize> = Default::default();
        for c in &new {
            *by.entry(c.folder.clone().unwrap_or_default()).or_default() += 1;
        }
        let label = by.iter().map(|(s, n)| format!("{n} {s}")).collect::<Vec<_>>().join(" · ");
        self.found = Some((new, format!("{label} · not imported yet")));
        // Dev hook: open the review pane (and preview the first) for screenshots.
        if std::env::var_os("KOJIRO_REVIEW").is_some() && !self.reviewing {
            self.review_found(cx);
            if let Some(id) = self.found.as_ref().and_then(|(f, _)| f.first()).map(|c| c.id) {
                self.preview_found(id, cx);
            }
        }
    }

    /// Push + pull against Turso Cloud now; the kernel reports back with `Event::Synced`.
    pub(super) fn sync_now(&mut self, cx: &mut Context<Self>) {
        match ask(Req::Status) {
            Some(Resp::Status(s)) if !s.synced => self.flash("Sync is off (Settings › Data)".into(), cx),
            _ => {
                self.sync_report = true;
                tell(Req::Sync);
            }
        }
    }

    pub(super) fn import_found(&mut self, cx: &mut Context<Self>) {
        if let Some((chats, _)) = self.found.take() {
            let n = chats.len();
            tell(Req::Import(chats.into_iter().map(|c| c.id).collect()));
            self.flash(format!("Imported {n} conversation{}", if n == 1 { "" } else { "s" }), cx);
        }
    }

    /// Every chat with its messages, fetched in the background (for exports).
    async fn all_chats(ids: Vec<Uuid>) -> anyhow::Result<Vec<Chat>> {
        RT.spawn(async move {
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Resp::Chat(Some(c)) = link().ask(Req::Get(id)).await? {
                    out.push(c);
                }
            }
            anyhow::Ok(out)
        })
        .await?
    }

    /// `all`: every chat into a folder; otherwise the current chat.
    pub(super) fn export_markdown(&mut self, all: bool, cx: &mut Context<Self>) {
        let ids: Vec<Uuid> = if all { self.chats.iter().map(|m| m.id).collect() } else { self.cur.into_iter().collect() };
        self.export_ids(ids, cx);
    }

    /// These chats as Markdown files, into a folder picked now.
    pub(super) fn export_ids(&mut self, ids: Vec<Uuid>, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Export here".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut dirs))) = rx.await else { return };
            let Some(dir) = dirs.pop() else { return };
            let res = match Self::all_chats(ids).await {
                Ok(chats) => cx.background_executor().spawn(async move { io::export_markdown(&chats, &dir).map(|n| (n, dir)) }).await,
                Err(e) => Err(e),
            };
            this.update(cx, |v, cx| {
                let msg = match res {
                    Ok((n, d)) => format!("Exported {n} chats to {}", d.display()),
                    Err(e) => format!("Export failed: {e:#}"),
                };
                v.flash(msg, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Lossless: every chat with every branch, as one JSON file.
    pub(super) fn export_json(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<Uuid> = self.chats.iter().map(|m| m.id).collect();
        let home = dirs::home_dir().unwrap_or_default();
        let rx = cx.prompt_for_new_path(&home, Some("kojiro-chats.json"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(file))) = rx.await else { return };
            let res = match Self::all_chats(ids).await {
                Ok(chats) => cx.background_executor().spawn({
                    let file = file.clone();
                    async move { io::export_json(&chats, &file) }
                }).await,
                Err(e) => Err(e),
            };
            this.update(cx, |v, cx| {
                let msg = match res {
                    Ok(()) => format!("Exported to {}", file.display()),
                    Err(e) => format!("Export failed: {e:#}"),
                };
                v.flash(msg, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn toggle_pin(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.update(id, |c| c.pinned = !c.pinned);
        cx.notify();
    }

    pub(super) fn toggle_full_width(&mut self, cx: &mut Context<Self>) {
        let mut s = self.set.clone();
        s.layout.padding = if s.layout.padding > 0.0 { 0.0 } else { 0.1 };
        self.settings_changed(s, cx);
    }
}
