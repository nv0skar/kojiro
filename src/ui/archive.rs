//! Import / export / pin / layout commands wired to the UI.

use gpui_kit::*;
use uuid::Uuid;

use super::{Kojiro, persist};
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

    /// Merge imported chats (dedupe + conflict resolution in `io::merge`), persist what changed.
    pub(super) fn merge(&mut self, chats: Vec<Chat>) -> io::MergeStats {
        let (changed, stats) = io::merge(&self.chats, chats);
        for c in changed {
            persist(&c);
            self.chats.retain(|x| x.id != c.id);
            self.chats.push(c);
        }
        self.chats.sort_by_key(|c| std::cmp::Reverse(c.updated));
        stats
    }

    /// Background scan for Claude Code / octomind conversations. Ones already imported are
    /// patched silently with new content; new ones are offered for review. Rescans every 5 min.
    pub(super) fn scan_others(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            let (found, absorbed) = cx.background_executor().spawn(async { kojiro_core::scan::scan_full() }).await;
            let alive = this.update(cx, |v, cx| {
                // Sessions now folded into a fork tree replace their old standalone copies.
                for id in absorbed.into_iter().filter(|id| v.chats.iter().any(|c| c.id == *id)).collect::<Vec<_>>() {
                    v.delete(id, cx);
                }
                let all: Vec<Chat> = found.into_iter().flat_map(|(_, c)| c).collect();
                let (changed, _) = io::merge(&v.chats, all);
                let (known, new): (Vec<Chat>, Vec<Chat>) = changed.into_iter().partition(|c| v.chats.iter().any(|x| x.id == c.id));
                if !known.is_empty() {
                    let n = known.len();
                    v.merge(known);
                    v.flash(format!("Updated {n} imported conversation{}", if n == 1 { "" } else { "s" }), cx);
                }
                if new.is_empty() {
                    v.found = None;
                } else {
                    let mut by: std::collections::BTreeMap<String, usize> = Default::default();
                    for c in &new {
                        *by.entry(c.folder.clone().unwrap_or_default()).or_default() += 1;
                    }
                    let label = by.iter().map(|(s, n)| format!("{n} {s}")).collect::<Vec<_>>().join(" · ");
                    v.found = Some((new, format!("{label} · not imported yet")));
                    // Dev hook: open the review pane (and preview the first) for screenshots.
                    if std::env::var_os("KOJIRO_REVIEW").is_some() && !v.reviewing {
                        v.review_found(cx);
                        if let Some(id) = v.found.as_ref().and_then(|(f, _)| f.first()).map(|c| c.id) {
                            v.preview_found(id, cx);
                        }
                    }
                }
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
            cx.background_executor().timer(std::time::Duration::from_secs(300)).await;
        })
        .detach();
    }

    /// Push + pull against Turso Cloud; reload chats when the remote had changes.
    pub(super) fn sync_now(&mut self, cx: &mut Context<Self>) {
        self.sync_bg(true, cx);
    }

    fn sync_bg(&mut self, report: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let res = super::RT
                .spawn(async {
                    let changed = crate::db::sync().await?;
                    anyhow::Ok(if changed { Some(crate::db::load().await?) } else { None })
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
            this.update(cx, |v, cx| {
                match res {
                    Ok(Some(chats)) => {
                        v.chats = chats;
                        if report { v.flash("Synced: pulled changes".into(), cx) }
                    }
                    Ok(None) if report => v.flash(if crate::db::synced() { "Synced: up to date".into() } else { "Sync is off (Settings › Data)".into() }, cx),
                    Err(e) if report => v.flash(format!("Sync failed: {e:#}"), cx),
                    Err(e) => eprintln!("sync: {e:#}"),
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Initial pull, then every minute while sync is on.
    pub(super) fn sync_loop(&mut self, cx: &mut Context<Self>) {
        if !crate::db::synced() {
            return;
        }
        cx.spawn(async move |this, cx| loop {
            if this.update(cx, |v, cx| v.sync_bg(false, cx)).is_err() {
                break;
            }
            cx.background_executor().timer(std::time::Duration::from_secs(60)).await;
        })
        .detach();
    }

    pub(super) fn import_found(&mut self, cx: &mut Context<Self>) {
        if let Some((chats, _)) = self.found.take() {
            let stats = self.merge(chats);
            self.flash(format!("Imported: {stats}"), cx);
        }
    }

    /// `all`: every chat into a folder; otherwise the current chat.
    pub(super) fn export_markdown(&mut self, all: bool, cx: &mut Context<Self>) {
        let chats: Vec<Chat> = if all { self.chats.clone() } else { self.chat().cloned().into_iter().collect() };
        if chats.is_empty() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Export here".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut dirs))) = rx.await else { return };
            let Some(dir) = dirs.pop() else { return };
            let res = cx.background_executor().spawn(async move { io::export_markdown(&chats, &dir).map(|n| (n, dir)) }).await;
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
        let chats = self.chats.clone();
        let home = dirs::home_dir().unwrap_or_default();
        let rx = cx.prompt_for_new_path(&home, Some("kojiro-chats.json"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(file))) = rx.await else { return };
            let res = cx.background_executor().spawn({
                let file = file.clone();
                async move { io::export_json(&chats, &file) }
            }).await;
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
