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
                    Ok(chats) => {
                        let n = chats.len();
                        v.merge(chats);
                        format!("Imported {n} chats")
                    }
                    Err(e) => format!("Import failed: {e:#}"),
                };
                v.flash(msg, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn merge(&mut self, chats: Vec<Chat>) {
        for c in chats {
            persist(&c);
            self.chats.retain(|x| x.id != c.id);
            self.chats.push(c);
        }
        self.chats.sort_by_key(|c| std::cmp::Reverse(c.updated));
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
