//! Slash commands (ACP agent commands, or skills for OpenAI providers) and the agent controls
//! (modes / config options) and prompt-preset picker shown in the composer's tool row.

use gpui_kit::{
    component::{
        ActiveTheme, Sizable, h_flex,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
    },
    *,
};

use gpui_universal::input::popup::{Item as Row, Key};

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
        self.slash.open = false;
        cx.notify();
    }

    /// Tab / ↑ / ↓ while the popup is open.
    pub(super) fn slash_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let items = if self.slash.open { self.slash_items(cx) } else { vec![] };
        // A complete command (`/compact`) sends on Enter; a partial one (`/comp`) completes.
        if key == "enter" && !items.is_empty() {
            let typed = self.input.read(cx).value().trim().trim_start_matches('/').to_string();
            if items.iter().any(|i| i.name == typed) {
                return false;
            }
        }
        match self.slash.key(key, items.len()) {
            Key::Ignored => return false,
            Key::Pick(i) => {
                let name = items[i].name.clone();
                self.complete_slash(&name, window, cx);
            }
            Key::Handled => {}
        }
        cx.notify();
        true
    }

    pub(super) fn slash_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items = if self.slash.open { self.slash_items(cx) } else { return None };
        let rows = items.iter().map(|it| {
            let row = Row::new(format!("/{}", it.name)).mono().detail(it.description.clone());
            match &it.hint {
                Some(h) => row.hint(h.clone()),
                None => row,
            }
        }).collect();
        let names: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
        self.slash.render("slash-popup", rows, "Tab to complete · ↑↓ to choose · Esc to close", cx, move |v, i, w, cx| v.complete_slash(&names[i], w, cx))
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
