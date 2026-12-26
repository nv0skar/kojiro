//! Slash commands (ACP agent commands, or skills for OpenAI providers) and the agent controls
//! (modes / config options) and prompt-preset picker shown in the composer's tool row.

use gpui_kit::{
    component::{
        ActiveTheme, Sizable, h_flex, v_flex,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};

use super::Kojiro;
use crate::{
    acp::ConfigValue,
    skills,
};

pub struct Item {
    pub name: String,
    pub description: String,
    pub hint: Option<String>,
}

impl Kojiro {
    /// Commands matching what follows `/` in the prompt (until the first space).
    pub(super) fn slash_items(&self, cx: &App) -> Vec<Item> {
        let text = self.input.read(cx).value();
        let Some(q) = text.strip_prefix('/').filter(|q| !q.contains(char::is_whitespace)) else { return vec![] };
        let q = q.to_lowercase();
        let mut v: Vec<Item> = self.commands().into_iter().filter(|i| i.name.to_lowercase().contains(&q)).collect();
        v.sort_by_key(|i| !i.name.to_lowercase().starts_with(&q));
        v
    }

    /// The names of the commands, for the prompt's rendering.
    pub(super) fn command_names(&self, _: &App) -> Vec<String> {
        self.commands().into_iter().map(|i| i.name).collect()
    }

    fn commands(&self) -> Vec<Item> {
        // kojiro's own, for every provider; then the agent's (or the skills).
        let own = Item { name: "diff".into(), description: "What changed in this chat's working folder (git diff)".into(), hint: Some("[path]".into()) };
        let mut v = vec![own];
        v.extend(self.provider_commands());
        v
    }

    fn provider_commands(&self) -> Vec<Item> {
        match self.set.provider().map(|p| &p.backend) {
            Some(b) if b.is_acp() => self.acp_state.commands.iter().map(|c| Item { name: c.name.clone(), description: c.description.clone(), hint: c.hint.clone() }).collect(),
            // kojiro's own /compact, then the skills.
            _ => std::iter::once(Item { name: "compact".into(), description: "Summarize the conversation and continue from the summary".into(), hint: Some("[focus]".into()) })
                .chain(skills::skills(self.set.skills_dir.as_deref()).into_iter().map(|s| Item { name: s.name, description: s.description, hint: Some("skill".into()) }))
                .collect(),
        }
    }

    pub(super) fn complete_slash(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("/{name} ");
        self.input.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
        self.slash_open = false;
        cx.notify();
    }

    /// Tab / ↑ / ↓ while the popup is open.
    pub(super) fn slash_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.slash_open {
            return false;
        }
        let items = self.slash_items(cx);
        if items.is_empty() {
            return false;
        }
        match key {
            "down" => self.slash_sel = (self.slash_sel + 1) % items.len(),
            "up" => self.slash_sel = (self.slash_sel + items.len() - 1) % items.len(),
            "tab" => {
                let name = items[self.slash_sel.min(items.len() - 1)].name.clone();
                self.complete_slash(&name, window, cx);
            }
            "enter" => {
                // A complete command (`/compact`) sends; a partial one (`/comp`) completes.
                let typed = self.input.read(cx).value().trim().trim_start_matches('/').to_string();
                if items.iter().any(|i| i.name == typed) {
                    return false;
                }
                let name = items[self.slash_sel.min(items.len() - 1)].name.clone();
                self.complete_slash(&name, window, cx);
            }
            "escape" => self.slash_open = false,
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn slash_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.slash_open {
            return None;
        }
        let items = self.slash_items(cx);
        if items.is_empty() {
            return None;
        }
        let t = cx.theme().clone();
        let sel = self.slash_sel.min(items.len() - 1);
        // Every match is reachable; only an 8-row window around the selection is drawn.
        const ROWS: usize = 8;
        let total = items.len();
        let start = sel.saturating_sub(ROWS / 2).min(total.saturating_sub(ROWS));
        // Floating popup above the prompt box, painted over the conversation.
        Some(deferred(
            v_flex()
                .id("slash-popup")
                .occlude()
                .absolute()
                .left_0()
                .right_0()
                .bottom_full()
                .mb_2()
                .p_1()
                .rounded_lg()
                .border_1()
                .border_color(t.colors.border)
                .bg(t.colors.muted)
                .shadow_lg()
                .overflow_hidden()
                .on_scroll(cx.listener(move |v, e: &ScrollEvent, _, cx| {
                    let dy = f32::from(e.delta.pixel_delta(px(20.)).y);
                    if dy.abs() >= 1. {
                        v.slash_sel = if dy < 0. { (v.slash_sel + 1).min(total - 1) } else { v.slash_sel.saturating_sub(1) };
                        cx.notify();
                    }
                }))
                .children(items.into_iter().enumerate().skip(start).take(ROWS).map(|(i, it)| {
                    let name = it.name.clone();
                    h_flex()
                        .id(("slash", i))
                        .gap_3()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_size(px(13.))
                        .when(i == sel, |d| d.bg(t.colors.sidebar_accent))
                        .hover(|s| s.bg(t.colors.sidebar_accent))
                        .child(div().font_family(t.mono_font_family.clone()).text_color(t.colors.primary).child(format!("/{}", it.name)))
                        .child(div().flex_1().truncate().text_color(t.colors.muted_foreground).child(it.description))
                        .children(it.hint.map(|h| div().text_size(px(11.)).text_color(t.colors.muted_foreground).child(h)))
                        .on_click(cx.listener(move |v, _, w, cx| v.complete_slash(&name, w, cx)))
                }))
                .child(div().px_2().pt_1().text_size(px(11.)).text_color(t.colors.muted_foreground).child(format!("{}/{total}{} · Tab to complete · ↑↓ to choose · Esc to close", sel + 1, if total > ROWS { " (scrolls)" } else { "" }))),
        )
        .with_priority(1)
        .into_any_element())
    }

    /// Agent modes / config options (ACP) or prompt presets (OpenAI), as compact dropdowns.
    fn set_agent_cwd(&mut self, dir: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        let mut s = self.set.clone();
        if let Some(crate::store::Backend::Acp { cwd, .. }) = s.providers.get_mut(s.active).map(|p| &mut p.backend) {
            *cwd = dir;
            self.settings_changed(s, cx); // new key → agent respawns in the new directory
        }
    }

    pub(super) fn agent_controls(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = cx.theme().clone();
        let muted = t.colors.muted_foreground;
        let pill = |id: SharedString, label: String| {
            Button::new(id).ghost().with_size(px(26.)).text_color(muted).child(div().text_size(px(12.)).child(label))
        };
        let mut out = vec![];
        // Documents: passages from the knowledge folders go with the question, cited as [n].
        let cite = self.cite;
        out.push(pill("cite".into(), if cite { "Docs".into() } else { "No docs".into() })
            .tooltip(if cite { "Passages from your folders are sent with the question and cited" } else { "Answers without your folders" })
            .on_click(cx.listener(|v, _, _, cx| { v.cite = !v.cite; cx.notify() }))
            .into_any_element());
        // Local agent: working directory chip (sandbox writes are confined to it). Picking a
        // folder saves it on the provider and respawns the agent there; ⌥-click resets it.
        if let Some(p) = self.set.provider() && let crate::store::Backend::Acp { cwd, sandbox, .. } = &p.backend {
            let dir = crate::acp::work_dir(&p.name, cwd.as_deref(), *sandbox);
            let name = dir.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned());
            let tip = format!("{} working directory: {}{}\nClick to change · ⌥-click to reset", if *sandbox { "Sandboxed" } else { "Agent" }, dir.display(), if cwd.is_none() { " (default)" } else { "" });
            out.push(
                Button::new("acp-cwd").ghost().with_size(px(26.)).text_color(muted).tooltip(tip)
                    .child(h_flex().gap_1().items_center()
                        .child(super::sf::sf(if *sandbox { "lock.shield" } else { "folder" }).with_size(px(14.)))
                        .child(div().text_size(px(12.)).max_w(px(140.)).truncate().child(name)))
                    .on_click(cx.listener(|v, e: &ClickEvent, _, cx| {
                        if e.modifiers().alt {
                            v.set_agent_cwd(None, cx);
                            return;
                        }
                        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use as working directory".into()) });
                        cx.spawn(async move |this, cx| {
                            let Ok(Ok(Some(mut d))) = rx.await else { return };
                            this.update(cx, |v, cx| v.set_agent_cwd(d.pop(), cx)).ok();
                        })
                        .detach();
                    }))
                    .into_any_element(),
            );
        }
        match self.set.provider().map(|p| &p.backend) {
            Some(b) if b.is_acp() => {
                let s = &self.acp_state;
                if !s.modes.is_empty() {
                    let cur = s.modes.iter().find(|m| Some(&m.id) == s.mode.as_ref()).map_or("Mode".into(), |m| m.name.clone());
                    let (modes, acp) = (s.modes.clone(), self.acp.clone());
                    out.push(pill("acp-mode".into(), cur).dropdown_menu(move |mut m, _, _| {
                        for md in &modes {
                            let (acp, id) = (acp.clone(), md.id.clone());
                            m = m.item(PopupMenuItem::new(md.name.clone()).on_click(move |_, _, _| if let Some(a) = &acp { a.set_mode(id.clone()) }));
                        }
                        m
                    }).into_any_element());
                }
                for (i, o) in s.config.iter().enumerate() {
                    let acp = self.acp.clone();
                    match &o.value {
                        ConfigValue::Select { current, options } => {
                            let cur = options.iter().find(|c| &c.id == current).map_or(current.clone(), |c| c.name.clone());
                            let (opts, id) = (options.clone(), o.id.clone());
                            out.push(pill(SharedString::from(format!("acp-cfg-{i}")), format!("{}: {cur}", o.name)).dropdown_menu(move |mut m, _, _| {
                                for c in &opts {
                                    let (acp, id, v) = (acp.clone(), id.clone(), c.id.clone());
                                    m = m.item(PopupMenuItem::new(c.name.clone()).on_click(move |_, _, _| if let Some(a) = &acp { a.set_config(id.clone(), v.clone().into()) }));
                                }
                                m
                            }).into_any_element());
                        }
                        ConfigValue::Bool(b) => {
                            let (id, b) = (o.id.clone(), *b);
                            out.push(pill(SharedString::from(format!("acp-cfg-{i}")), format!("{}: {}", o.name, if b { "on" } else { "off" }))
                                .on_click(move |_, _, _| if let Some(a) = &acp { a.set_config(id.clone(), (!b).into()) })
                                .into_any_element());
                        }
                    }
                }
            }
            _ => {
                let presets = skills::presets(self.set.prompts_dir.as_deref());
                if !presets.is_empty() {
                    let cur = self.set.prompt_preset.clone().unwrap_or("Default prompt".into());
                    let e = cx.entity();
                    out.push(pill("preset".into(), cur).dropdown_menu(move |mut m, _, _| {
                        for name in std::iter::once(None).chain(presets.iter().map(|(n, _)| Some(n.clone()))) {
                            let e = e.clone();
                            m = m.item(PopupMenuItem::new(name.clone().unwrap_or("Default prompt".into())).on_click(move |_, _, cx| e.update(cx, |v, cx| {
                                let mut s = v.set.clone();
                                s.prompt_preset = name.clone();
                                v.settings_changed(s, cx);
                            })));
                        }
                        m
                    }).into_any_element());
                }
            }
        }
        out
    }
}
