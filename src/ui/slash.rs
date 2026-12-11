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
    store::Backend,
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
        let all: Vec<Item> = match self.set.provider().map(|p| &p.backend) {
            Some(Backend::Acp { .. }) => self.acp_state.commands.iter().map(|c| Item { name: c.name.clone(), description: c.description.clone(), hint: c.hint.clone() }).collect(),
            _ => skills::skills(self.set.skills_dir.as_deref()).into_iter().map(|s| Item { name: s.name, description: s.description, hint: Some("skill".into()) }).collect(),
        };
        let mut v: Vec<Item> = all.into_iter().filter(|i| i.name.to_lowercase().contains(&q)).collect();
        v.sort_by_key(|i| !i.name.to_lowercase().starts_with(&q));
        v.truncate(8);
        v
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
                .max_h(px(320.))
                .overflow_hidden()
                .children(items.into_iter().enumerate().map(|(i, it)| {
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
                .child(div().px_2().pt_1().text_size(px(11.)).text_color(t.colors.muted_foreground).child("Tab to complete · ↑↓ to choose · Esc to close")),
        )
        .with_priority(1)
        .into_any_element())
    }

    /// Agent modes / config options (ACP) or prompt presets (OpenAI), as compact dropdowns.
    pub(super) fn agent_controls(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = cx.theme().clone();
        let muted = t.colors.muted_foreground;
        let pill = |id: SharedString, label: String| {
            Button::new(id).ghost().with_size(px(26.)).text_color(muted).child(div().text_size(px(12.)).child(label))
        };
        let mut out = vec![];
        match self.set.provider().map(|p| &p.backend) {
            Some(Backend::Acp { .. }) => {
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
