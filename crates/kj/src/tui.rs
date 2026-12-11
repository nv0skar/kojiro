//! `kj tui`: chat list · thread · prompt, on kojiro-core (same DB, providers and agents as the app).
//! Keys: Tab switches focus · ↑↓ choose chat · Enter open / send · Ctrl-N new chat · Esc quit.

use std::sync::{Arc, Mutex};

use iocraft::prelude::*;
use kojiro_core::{
    acp::Acp,
    db,
    llm::Ev,
    store::{Chat, Role, Settings},
};

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    List,
    Input,
}

/// The agent connection is created once per TUI session and reused across turns.
#[derive(Clone, Default)]
struct Shared {
    agent: Arc<Mutex<Option<Option<Acp>>>>,
}

pub async fn run() -> anyhow::Result<()> {
    let chats = db::load().await?;
    element!(App(chats: chats)).fullscreen().await?;
    Ok(())
}

#[derive(Default, Props)]
struct AppProps {
    chats: Vec<Chat>,
}

#[component]
fn App(props: &AppProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let (w, h) = hooks.use_terminal_size();
    let system = hooks.use_context_mut::<SystemContext>();
    let mut chats = hooks.use_state(|| props.chats.clone());
    let mut sel = hooks.use_state(|| 0usize);
    let mut open = hooks.use_state(|| None::<uuid::Uuid>);
    let mut focus = hooks.use_state(|| Focus::Input);
    let mut input = hooks.use_state(String::new);
    let mut live = hooks.use_state(|| None::<String>);
    let mut status = hooks.use_state(|| Settings::load().provider().map_or("no provider".into(), |p| p.name.clone()));
    let mut quit = hooks.use_state(|| false);
    let shared = hooks.use_const(Shared::default);

    // One turn: persist the user message, stream the reply into `live`, persist the answer.
    let send = hooks.use_async_handler({
        let shared = shared.clone();
        move |text: String| {
            let shared = shared.clone();
            async move {
                let set = Settings::load();
                let mut c = open.get().and_then(|id| chats.read().iter().find(|c| c.id == id).cloned()).unwrap_or_else(|| {
                    let mut c = Chat::new();
                    c.title = text.lines().next().unwrap_or_default().chars().take(60).collect();
                    c
                });
                c.push(c.head, Role::User, text, vec![], None);
                open.set(Some(c.id));
                upsert(&mut chats, c.clone());
                db::save(c.clone()).await.ok();
                let cached = shared.agent.lock().unwrap().clone();
                let agent = match cached {
                    Some(a) => a,
                    None => {
                        status.set("connecting…".into());
                        let a = crate::agent_for(&set).await.unwrap_or(None);
                        *shared.agent.lock().unwrap() = Some(a.clone());
                        a
                    }
                };
                status.set("thinking…".into());
                live.set(Some(String::new()));
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                kojiro_core::acp::reply(&set, &c, agent.as_ref(), false, None, tx).await;
                let mut buf = String::new();
                while let Some(ev) = rx.recv().await {
                    match ev {
                        Ev::Delta(d) => {
                            buf.push_str(&d);
                            live.set(Some(buf.clone()));
                            status.set("streaming…".into());
                        }
                        Ev::Tool(t) => status.set(format!("⚙ {t}")),
                        Ev::Thought(_) | Ev::File(_) => {}
                        Ev::Done(r) => {
                            if let Err(e) = r {
                                buf += &format!("\n\n[error] {e:#}");
                            }
                            break;
                        }
                    }
                }
                c.push(c.head, Role::Assistant, buf, vec![], None);
                upsert(&mut chats, c.clone());
                db::save(c).await.ok();
                live.set(None);
                status.set(set.provider().map_or("no provider".into(), |p| p.name.clone()));
            }
        }
    });

    hooks.use_terminal_events(move |e| {
        let TerminalEvent::Key(KeyEvent { code, kind, modifiers, .. }) = e else { return };
        if kind == KeyEventKind::Release {
            return;
        }
        match (code, focus.get()) {
            (KeyCode::Esc, _) => quit.set(true),
            (KeyCode::Char('c'), _) if modifiers.contains(KeyModifiers::CONTROL) => quit.set(true),
            (KeyCode::Char('n'), _) if modifiers.contains(KeyModifiers::CONTROL) => {
                open.set(None);
                focus.set(Focus::Input);
            }
            (KeyCode::Tab, f) => focus.set(if f == Focus::List { Focus::Input } else { Focus::List }),
            (KeyCode::Up, Focus::List) => sel.set(sel.get().saturating_sub(1)),
            (KeyCode::Down, Focus::List) => sel.set((sel.get() + 1).min(chats.read().len().saturating_sub(1))),
            (KeyCode::Enter, Focus::List) => {
                open.set(chats.read().get(sel.get()).map(|c| c.id));
                focus.set(Focus::Input);
            }
            (KeyCode::Enter, Focus::Input) if live.read().is_none() => {
                let text = input.read().trim().to_string();
                if !text.is_empty() {
                    input.set(String::new());
                    send(text);
                }
            }
            _ => {}
        }
    });
    if quit.get() {
        system.exit();
    }

    // Visible window of the list around the selection.
    let rows = (h as usize).saturating_sub(4).max(1);
    let start = sel.get().saturating_sub(rows / 2);
    let list: Vec<(bool, bool, String)> = chats.read().iter().enumerate().skip(start).take(rows)
        .map(|(i, c)| (i == sel.get(), Some(c.id) == open.get(), c.title.clone()))
        .collect();
    let thread: Vec<(Role, String)> = open.get()
        .and_then(|id| chats.read().iter().find(|c| c.id == id).map(|c| c.thread().into_iter().map(|m| (m.role, m.text)).collect()))
        .unwrap_or_default();
    let title = open.get().and_then(|id| chats.read().iter().find(|c| c.id == id).map(|c| c.title.clone())).unwrap_or("New chat".into());
    let accent = Color::Rgb { r: 0x8f, g: 0x8f, b: 0xff };
    let dim = Color::DarkGrey;

    element! {
        View(width: w, height: h, flex_direction: FlexDirection::Row) {
            View(width: 34, flex_direction: FlexDirection::Column, border_style: BorderStyle::Round,
                 border_color: if focus.get() == Focus::List { accent } else { dim }) {
                Text(content: " Chats", color: dim, weight: Weight::Bold)
                #(list.into_iter().map(|(selected, opened, t)| element! {
                    Text(content: format!("{}{}", if opened { "▍" } else { " " }, t), wrap: TextWrap::NoWrap,
                         color: if selected { accent } else { Color::Reset }, weight: if selected { Weight::Bold } else { Weight::Normal })
                }))
            }
            View(flex_grow: 1.0, flex_direction: FlexDirection::Column) {
                View(padding_left: 1, flex_direction: FlexDirection::Row) {
                    Text(content: title, weight: Weight::Bold)
                    Text(content: format!("  · {}", *status.read()), color: dim)
                }
                View(flex_grow: 1.0, flex_direction: FlexDirection::Column) {
                ScrollView(auto_scroll: true) {
                    View(flex_direction: FlexDirection::Column, padding_left: 1, padding_right: 1) {
                        #(thread.into_iter().map(|(role, text)| element! {
                            View(flex_direction: FlexDirection::Column, margin_bottom: 1) {
                                Text(content: if role == Role::User { "you" } else { "assistant" }, color: if role == Role::User { accent } else { dim }, weight: Weight::Bold)
                                Text(content: text)
                            }
                        }))
                        #(live.read().clone().map(|t| element! {
                            View(flex_direction: FlexDirection::Column) {
                                Text(content: "assistant", color: dim, weight: Weight::Bold)
                                Text(content: if t.is_empty() { "…".to_string() } else { t })
                            }
                        }))
                    }
                }
                }
                View(border_style: BorderStyle::Round, border_color: if focus.get() == Focus::Input { accent } else { dim }, padding_left: 1) {
                    TextInput(has_focus: focus.get() == Focus::Input, value: input.to_string(), on_change: move |v| input.set(v))
                }
                Text(content: " Tab focus · ↑↓ chats · Enter open/send · Ctrl-N new · Esc quit", color: dim)
            }
        }
    }
}

fn upsert(chats: &mut State<Vec<Chat>>, c: Chat) {
    let mut v = chats.write();
    v.retain(|x| x.id != c.id);
    v.insert(0, c);
}
