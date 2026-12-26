//! Attachments: file picker, drag-and-drop, clipboard paste (images, files, long text), screenshots.

use std::path::PathBuf;

use gpui_kit::*;

use super::{Kojiro, RT};
use crate::store::Attachment;

impl Kojiro {
    pub(super) fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        self.files.extend(paths.iter().filter(|p| p.is_file()).filter_map(|p| Attachment::import(p).ok()));
        cx.notify();
    }

    pub(super) fn attach(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                this.update(cx, |v, cx| v.attach_paths(&paths, cx)).ok();
            }
        })
        .detach();
    }

    /// Attaches whatever the clipboard holds that isn't plain short text.
    /// Returns false when it should fall through to the normal text paste.
    pub(super) fn paste_attachment(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else { return false };
        let mut took = false;
        for e in item.entries() {
            match e {
                ClipboardEntry::Image(img) => {
                    let ext = img.format.extension();
                    if let Ok(a) = Attachment::from_bytes(&format!("pasted.{ext}"), &format!("image/{ext}"), &img.bytes) {
                        self.files.push(a);
                        took = true;
                    }
                }
                ClipboardEntry::ExternalPaths(p) => {
                    self.attach_paths(p.paths(), cx);
                    took = true;
                }
                ClipboardEntry::String(_) => {}
            }
        }
        cx.notify();
        took
    }

    /// Long text from the clipboard becomes a `.txt` attachment instead of flooding the prompt.
    pub(super) fn paste_as_file(&mut self, cx: &mut Context<Self>) {
        if self.paste_attachment(cx) {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()).filter(|t| !t.is_empty())
            && let Ok(a) = Attachment::from_bytes("pasted.txt", "text/plain", text.as_bytes())
        {
            self.files.push(a);
            cx.notify();
        }
    }

    /// Interactive screenshot, attached when the user finishes: `screencapture -i` on macOS, the
    /// XDG screenshot portal on Linux (GNOME, KDE and COSMIC all implement it).
    pub(super) fn screenshot(&mut self, cx: &mut Context<Self>) {
        let path = crate::store::dir().join("files").join(format!("{}-screenshot.png", uuid::Uuid::new_v4()));
        let p2 = path.clone();
        let job = RT.spawn(async move { capture(&p2).await });
        cx.spawn(async move |this, cx| {
            if matches!(job.await, Ok(Ok(true))) && path.exists() {
                this.update(cx, |v, cx| {
                    v.files.push(Attachment { name: "screenshot.png".into(), mime: "image/png".into(), path });
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

#[cfg(target_os = "macos")]
async fn capture(to: &std::path::Path) -> anyhow::Result<bool> {
    Ok(tokio::process::Command::new("screencapture").args(["-i", "-x"]).arg(to).status().await?.success())
}

#[cfg(target_os = "linux")]
async fn capture(to: &std::path::Path) -> anyhow::Result<bool> {
    use ashpd::desktop::screenshot::Screenshot;
    let shot = Screenshot::request().interactive(true).modal(true).send().await?.response()?;
    // ashpd's `Uri` is a string: a `file://` URI, percent-encoded (`%20` for a space).
    let uri = shot.uri().as_str();
    let path = uri.strip_prefix("file://").ok_or_else(|| anyhow::anyhow!("the portal returned a non-file URI: {uri}"))?;
    std::fs::copy(percent_decoded(path), to)?;
    Ok(true)
}

/// `%XX` escapes decoded (a portal's file URI to a path).
#[cfg(target_os = "linux")]
fn percent_decoded(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn capture(_: &std::path::Path) -> anyhow::Result<bool> {
    anyhow::bail!("screenshots aren't supported on this platform")
}
