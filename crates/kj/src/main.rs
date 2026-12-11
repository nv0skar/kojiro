//! `kj`: kojiro on the command line. Same data, providers and agents as the app (kojiro-core).

mod tui;

use std::{io::Write, net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result, bail};
use clap::{
    CommandFactory, Parser, Subcommand,
    builder::styling::{AnsiColor, Effects, Styles},
};
use kojiro_core::{
    acp::Acp,
    db, io,
    llm::Ev,
    store::{Backend, Chat, Role, Settings},
    ws,
};
use owo_colors::OwoColorize;

const STYLES: Styles = Styles::styled()
    .header(AnsiColor::Magenta.on_default().effects(Effects::BOLD))
    .usage(AnsiColor::Magenta.on_default().effects(Effects::BOLD))
    .literal(AnsiColor::Cyan.on_default().effects(Effects::BOLD))
    .placeholder(AnsiColor::BrightBlack.on_default())
    .valid(AnsiColor::Green.on_default())
    .invalid(AnsiColor::Red.on_default());

/// kojiro from the terminal: chat with your providers and agents, manage chats, bridge agents.
/// Run without a subcommand to open the TUI.
#[derive(Parser)]
#[command(name = "kj", version, styles = STYLES, propagate_version = true)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the interactive TUI (default)
    Tui,
    /// Send a message and stream the reply
    Chat {
        /// Message (reads stdin when omitted)
        message: Option<String>,
        /// Continue a chat (id prefix or title substring) instead of starting a new one
        #[arg(short, long)]
        chat: Option<String>,
        /// Use this provider for this message (name) instead of the active one
        #[arg(short, long)]
        provider: Option<String>,
        /// Attach files
        #[arg(short, long)]
        file: Vec<PathBuf>,
    },
    /// List chats, newest first
    Ls {
        /// Only chats in this folder
        #[arg(long)]
        folder: Option<String>,
        /// Only pinned chats
        #[arg(long)]
        pinned: bool,
        /// Title/content filter
        #[arg(short, long)]
        query: Option<String>,
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: usize,
    },
    /// Print a chat (current branch) as Markdown
    Show { chat: String },
    /// Delete a chat
    Rm { chat: String },
    /// Import Markdown chats, kojiro JSON, or folders of them (deduplicated, merged with existing)
    Import {
        paths: Vec<PathBuf>,
        /// Also scan this machine for Claude Code and octomind conversations
        #[arg(long)]
        scan: bool,
    },
    /// Export chats (Markdown folder, or lossless JSON with --json)
    Export {
        /// Folder (Markdown) or file (--json)
        dest: PathBuf,
        #[arg(long)]
        json: bool,
        /// Only this chat
        #[arg(short, long)]
        chat: Option<String>,
    },
    /// List providers, or switch the active one
    Providers {
        /// Make this provider active
        #[arg(long)]
        use_: Option<String>,
    },
    /// Show an agent's modes, options and slash commands
    Agent {
        /// Provider name (default: active)
        provider: Option<String>,
    },
    /// Serve a stdio ACP agent over WebSocket (one agent process per connection)
    Bridge {
        /// Address to listen on
        #[arg(short, long, default_value = "127.0.0.1:7777")]
        listen: SocketAddr,
        /// Required bearer token (mandatory when listening beyond loopback)
        #[arg(short, long, env = "KOJIRO_BRIDGE_TOKEN")]
        token: Option<String>,
        /// Confine the agent's file writes to its working dir (macOS sandbox-exec)
        #[arg(long)]
        sandbox: bool,
        /// Agent working directory
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Agent command line, e.g. `-- claude-agent-acp`
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Run the settings MCP server on stdio
    Mcp,
    /// Print shell completions
    Completions { shell: clap_complete::Shell },
}

/// Chat by id prefix, else by title substring (most recent match).
fn find<'a>(chats: &'a [Chat], q: &str) -> Result<&'a Chat> {
    chats
        .iter()
        .find(|c| c.id.to_string().starts_with(q))
        .or_else(|| chats.iter().find(|c| c.title.to_lowercase().contains(&q.to_lowercase())))
        .with_context(|| format!("no chat matches {q:?}"))
}

fn ago(t: u64) -> String {
    let s = kojiro_core::store::now().saturating_sub(t);
    match s {
        0..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// Stream one reply to stdout; returns the assistant text and generated files.
pub(crate) async fn stream(set: &Settings, chat: &Chat, agent: Option<&Acp>) -> Result<(String, Vec<kojiro_core::store::Attachment>)> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    kojiro_core::acp::reply(set, chat, agent, false, None, tx).await;
    let (mut text, mut files, mut out) = (String::new(), vec![], std::io::stdout());
    while let Some(ev) = rx.recv().await {
        match ev {
            Ev::Delta(d) => {
                text.push_str(&d);
                write!(out, "{d}")?;
                out.flush()?;
            }
            Ev::Thought(t) => eprint!("{}", t.bright_black()),
            Ev::Tool(t) => eprintln!("{} {}", "⚙".cyan(), t.bright_black()),
            Ev::File(f) => {
                eprintln!("{} {}", "↳".green(), f.path.display());
                files.push(f);
            }
            Ev::Done(r) => {
                println!();
                r?;
                break;
            }
        }
    }
    Ok((text, files))
}

/// Connect to a provider's agent (if it is one) and wait until it has introduced itself.
pub(crate) async fn agent_for(set: &Settings) -> Result<Option<Acp>> {
    let Some(p) = set.provider() else { bail!("no provider configured — add one in the app or settings.json") };
    let Some(acp) = Acp::for_provider(&tokio::runtime::Handle::current(), p, &set.mcp_servers) else { return Ok(None) };
    let mut st = acp.state.clone();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !st.borrow().connected && st.borrow().error.is_none() {
            st.changed().await.ok();
        }
    })
    .await
    .ok();
    if let Some(e) = &st.borrow().error {
        bail!("{}: {e}", p.name);
    }
    Ok(Some(acp))
}

#[tokio::main]
async fn main() -> Result<()> {
    kojiro_core::adopt_login_path();
    let cli = Cli::parse();
    match cli.cmd.unwrap_or(Cmd::Tui) {
        Cmd::Tui => tui::run().await,
        Cmd::Chat { message, chat, provider, file } => {
            let mut set = Settings::load();
            if let Some(name) = provider {
                set.active = set.providers.iter().position(|p| p.name.eq_ignore_ascii_case(&name)).with_context(|| format!("no provider {name:?}"))?;
            }
            let text = match message {
                Some(m) => m,
                None => std::io::read_to_string(std::io::stdin())?,
            };
            let chats = db::load().await?;
            let mut c = match chat {
                Some(q) => find(&chats, &q)?.clone(),
                None => {
                    let mut c = Chat::new();
                    c.title = text.lines().next().unwrap_or_default().chars().take(60).collect();
                    c
                }
            };
            let files = file.iter().map(|p| kojiro_core::store::Attachment::import(p)).collect::<Result<Vec<_>>>()?;
            // Connect first: a provider that can't be reached shouldn't leave a dangling message.
            let agent = agent_for(&set).await?;
            c.push(c.head, Role::User, text, files, None);
            db::save(c.clone()).await?;
            let (reply, files) = stream(&set, &c, agent.as_ref()).await?;
            c.push(c.head, Role::Assistant, reply, files, None);
            db::save(c.clone()).await?;
            eprintln!("{} {}", "chat".bright_black(), (&c.id.to_string()[..8]).bright_black());
            Ok(())
        }
        Cmd::Ls { folder, pinned, query, limit } => {
            let q = query.map(|q| q.to_lowercase());
            for c in db::load().await?.iter().filter(|c| {
                folder.as_ref().is_none_or(|f| c.folder.as_ref() == Some(f))
                    && (!pinned || c.pinned)
                    && q.as_ref().is_none_or(|q| c.title.to_lowercase().contains(q) || c.msgs.iter().any(|m| m.text.to_lowercase().contains(q)))
            }).take(limit)
            {
                println!(
                    "{}  {:>5}  {}{}{}",
                    (&c.id.to_string()[..8]).bright_black(),
                    ago(c.updated).bright_black(),
                    if c.pinned { "📌 " } else { "" },
                    c.title.bold(),
                    c.folder.as_ref().map(|f| format!("  {}", f.magenta())).unwrap_or_default()
                );
            }
            Ok(())
        }
        Cmd::Show { chat } => {
            let chats = db::load().await?;
            print!("{}", io::to_markdown(find(&chats, &chat)?));
            Ok(())
        }
        Cmd::Rm { chat } => {
            let chats = db::load().await?;
            let c = find(&chats, &chat)?;
            db::delete(c.id).await?;
            eprintln!("{} {}", "deleted".red(), c.title);
            Ok(())
        }
        Cmd::Import { paths, scan } => {
            let mut chats = if paths.is_empty() { vec![] } else { io::import(&paths)? };
            if scan {
                for (src, found) in kojiro_core::scan::scan() {
                    eprintln!("{} {} {} conversations", "found".cyan(), found.len(), src.name());
                    chats.extend(found);
                }
            }
            let (changed, stats) = io::merge(&db::load().await?, chats);
            for c in changed {
                db::save(c).await?;
            }
            eprintln!("{} {stats}", "imported".green());
            Ok(())
        }
        Cmd::Export { dest, json, chat } => {
            let all = db::load().await?;
            let chats: Vec<Chat> = match chat {
                Some(q) => vec![find(&all, &q)?.clone()],
                None => all,
            };
            if json {
                io::export_json(&chats, &dest)?;
            } else {
                io::export_markdown(&chats, &dest)?;
            }
            eprintln!("{} {} chats → {}", "exported".green(), chats.len(), dest.display());
            Ok(())
        }
        Cmd::Providers { use_ } => {
            let mut set = Settings::load();
            if let Some(name) = use_ {
                set.active = set.providers.iter().position(|p| p.name.eq_ignore_ascii_case(&name)).with_context(|| format!("no provider {name:?}"))?;
                set.save()?;
            }
            for (i, p) in set.providers.iter().enumerate() {
                let kind = match &p.backend {
                    Backend::Openai { model, base, .. } => format!("openai  {model} @ {base}"),
                    Backend::Acp { command, sandbox, .. } => format!("acp     {command}{}", if *sandbox { "  (sandboxed)" } else { "" }),
                    Backend::AcpWs { url, .. } => format!("acp-ws  {url}"),
                };
                let mark = if i == set.active { "●".green().to_string() } else { " ".into() };
                println!("{mark} {:<16} {}", p.name.bold(), kind.bright_black());
            }
            Ok(())
        }
        Cmd::Agent { provider } => {
            let mut set = Settings::load();
            if let Some(name) = provider {
                set.active = set.providers.iter().position(|p| p.name.eq_ignore_ascii_case(&name)).with_context(|| format!("no provider {name:?}"))?;
            }
            let Some(acp) = agent_for(&set).await? else { bail!("the provider isn't an ACP agent") };
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await; // commands arrive after session/new
            let s = acp.state.borrow().clone();
            println!("{} {}", s.name.bold(), s.version.bright_black());
            if !s.modes.is_empty() {
                println!("\n{}", "Modes".magenta().bold());
                for m in &s.modes {
                    let cur = if Some(&m.id) == s.mode.as_ref() { "●".green().to_string() } else { " ".into() };
                    println!("{cur} {:<20} {}", m.name, m.description.bright_black());
                }
            }
            if !s.config.is_empty() {
                println!("\n{}", "Options".magenta().bold());
                for o in &s.config {
                    println!("  {:<20} {:?}", o.name, o.value);
                }
            }
            if !s.commands.is_empty() {
                println!("\n{}", "Commands".magenta().bold());
                for c in &s.commands {
                    println!("  {:<24} {}", format!("/{}", c.name).cyan(), c.description.bright_black());
                }
            }
            Ok(())
        }
        Cmd::Bridge { listen, token, sandbox, cwd, command } => {
            ws::bridge(ws::BridgeConfig { listen, token, command: command.join(" "), cwd, sandbox }).await
        }
        Cmd::Mcp => kojiro_core::mcp::serve().await,
        Cmd::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "kj", &mut std::io::stdout());
            Ok(())
        }
    }
}
