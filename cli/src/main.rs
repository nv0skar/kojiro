//! `kojiro`: kojiro on the command line. Same data, providers and agents as the app (kojiro-commons).

mod inline;
mod highlight;
mod markdown;
mod theme;
mod tui;

use std::{io::Write, net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result, bail};
use clap::{
    CommandFactory, Parser, Subcommand,
    builder::styling::{AnsiColor, Effects, Styles},
};
use kojiro_commons::{
    acp::Acp,
    client::Link,
    io,
    llm::Ev,
    proto::{Event, Meta, Req, Resp},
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
#[command(name = "kojiro", version, styles = STYLES, propagate_version = true)]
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
        /// Don't give the model passages from the knowledge folders
        #[arg(long)]
        no_docs: bool,
        /// Let the model generate an image (OpenAI-compatible providers with an image model)
        #[arg(long)]
        image: bool,
        /// Reasoning effort (OpenAI-compatible reasoning models)
        #[arg(long, value_parser = ["low", "medium", "high"])]
        effort: Option<String>,
        /// Reply to (quote) this message: id prefix, see `show --ids`
        #[arg(long)]
        reply_to: Option<String>,
    },
    /// Generate the last reply again, as a new branch
    Retry {
        chat: String,
        #[arg(short, long)]
        provider: Option<String>,
        #[arg(long)]
        no_docs: bool,
    },
    /// Stop a reply being generated (keeps what streamed so far)
    Stop { chat: String },
    /// Pin a chat
    Pin { chat: String },
    /// Unpin a chat
    Unpin { chat: String },
    /// Rename a chat
    Rename { chat: String, title: String },
    /// Move a chat to a folder (`-` takes it out of its folder)
    Mv { chat: String, folder: String },
    /// Copy a chat (up to a message) into a new chat
    Fork {
        chat: String,
        /// Up to this message (id prefix); default: the current branch's last message
        #[arg(long)]
        at: Option<String>,
    },
    /// Sync now: with your other kernels (peer to peer, see `sync add`) and with Turso Cloud, as
    /// configured. `sync serve` lets other kernels (the iPhone app, another Mac) sync with this one
    Sync {
        #[command(subcommand)]
        action: Option<SyncCmd>,
    },
    /// Show or set a chat's working folder (agents start there; Claude Code continues there)
    Cwd {
        chat: String,
        /// A folder, or `-` for none (the provider's)
        folder: Option<String>,
    },
    /// Claude Code: kojiro as its memory, and chats that continue in it
    Claude {
        #[command(subcommand)]
        action: ClaudeCmd,
    },
    /// What Claude Code's hooks run (installed by `kojiro claude install`)
    #[command(hide = true)]
    Hook { event: String },
    /// Read or change settings (API keys and tokens show as "…" unless --reveal)
    Settings {
        #[command(subcommand)]
        action: Option<SettingsCmd>,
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
    Show {
        chat: String,
        /// List the chat's branches instead: each one's last message and its id
        #[arg(long)]
        tree: bool,
        /// Print the branch that ends at (or passes through) this message (id prefix)
        #[arg(long)]
        branch: Option<String>,
        /// Show each message's id (for --branch, --reply-to, fork --at)
        #[arg(long)]
        ids: bool,
    },
    /// Delete a chat, or (`--msg`) one message of it and what follows it on its branches
    Rm {
        chat: String,
        /// Message id prefix (see `show --ids`)
        #[arg(long)]
        msg: Option<String>,
    },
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
    /// Show an agent's modes, options and slash commands, or change them
    Agent {
        /// Provider name (default: active)
        provider: Option<String>,
        /// Switch the active agent's mode (id or name)
        #[arg(long)]
        mode: Option<String>,
        /// Set one of the active agent's options: `option=value` (a choice's id or name, or true/false)
        #[arg(long)]
        set: Option<String>,
    },
    /// Serve a stdio ACP agent over WebSocket (one agent process per connection)
    Bridge {
        /// Where to listen: a port (`7777`, loopback), an address (`0.0.0.0`, the LAN IP; port 7777),
        /// or address:port (`localhost:7777`, `[::]:7777`)
        #[arg(short, long, default_value = "127.0.0.1:7777", value_parser = kojiro_commons::ws::listen_addr)]
        listen: SocketAddr,
        /// Required bearer token (mandatory when listening beyond loopback)
        #[arg(short, long, env = "KOJIRO_BRIDGE_TOKEN")]
        token: Option<String>,
        /// Confine the agent's file writes to its working dir (macOS sandbox-exec, Linux bwrap)
        #[arg(long)]
        sandbox: bool,
        /// Agent working directory
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Agent command line, e.g. `-- claude-agent-acp`
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Serve kojiro over MCP on stdio: chats, search, document pages, settings, and `ask`
    Mcp,
    /// Run the kernel, the one owner of the chat database (clients start it when it isn't running)
    Kernel {
        #[command(subcommand)]
        action: Option<KernelCmd>,
    },
    /// Search titles and messages, by words and by meaning (= words, ≈ meaning, ≡ both)
    Search {
        query: String,
        #[arg(short, long, default_value_t = 20)]
        limit: usize,
    },
    /// Distill a chat now: what is worth keeping becomes Octobrain memories and notes
    Distill {
        /// Chat id prefix or title (omit with --stats)
        chat: Option<String>,
        /// Show what the distiller has done instead
        #[arg(long)]
        stats: bool,
        /// Set the chat's distillation instead of running it: auto (follow the distiller), on, off
        #[arg(long, value_parser = ["auto", "on", "off"])]
        mode: Option<String>,
    },
    /// Reclaim database space: orphaned vectors, pages and page text; fold the WAL back
    Compact,
    /// Knowledge folders kojiro reads, searches and cites (without copying the files)
    Roots {
        #[command(subcommand)]
        action: Option<RootsCmd>,
    },
    /// Print shell completions
    Completions { shell: clap_complete::Shell },
    /// Print shell functions for your shell's config: `kq <question>` asks kojiro from the
    /// prompt (in the repository you're in), `kq` alone opens it. E.g. `kojiro shell-init fish | source`
    ShellInit { shell: String },
}

#[derive(Subcommand)]
enum SyncCmd {
    /// Let other kernels sync with this one: listen on an address (saved in settings, so the
    /// kernel serves from then on). Prints the secret they need, generating one if there's none
    Serve {
        /// Address and port: `0.0.0.0:7790`, or a Tailscale address
        #[arg(long, default_value = "0.0.0.0:7790")]
        listen: String,
        /// The secret peers present (default: the configured one, or a new random one)
        #[arg(long, env = "KOJIRO_PEER_TOKEN")]
        token: Option<String>,
        /// Stop serving
        #[arg(long)]
        stop: bool,
    },
    /// Sync with the configured peers now (or only the one named)
    Now { peer: Option<String> },
    /// Serving, peers, and how the last exchanges went
    Status,
    /// Add (or update) a peer: another kernel's `sync serve` address and its secret
    Add {
        name: String,
        /// `ws://host:7790` (Tailscale, LAN), or `wss://` behind a TLS proxy
        url: String,
        #[arg(long, env = "KOJIRO_PEER_TOKEN")]
        token: Option<String>,
    },
    /// Remove a peer
    Remove { name: String },
}

#[derive(Subcommand)]
enum RootsCmd {
    /// Add a folder. Its files are listed and read only when asked for (`roots read`), unless --all
    Add {
        name: String,
        path: PathBuf,
        /// Read every file in the background now (text, vision, embeddings, then the distiller)
        #[arg(long)]
        all: bool,
    },
    /// A folder's files as a tree, with how far each was read (○ not asked for, ◐ reading, ● read)
    Files {
        name: String,
        /// Only under this path inside the folder
        path: Option<String>,
    },
    /// Read a file, a folder inside the root, or (no path) all of it
    Read { name: String, path: Option<String> },
    /// Stop reading a file or folder (what was read stays)
    Skip { name: String, path: Option<String> },
    /// Stop reading a folder and forget what was read (the files are untouched)
    Rm { name: String },
    /// Rename a folder (what was read stays)
    Mv { name: String, new: String },
    /// Read again, with the vision model, pages that needed one when none was set
    Reread { name: Option<String> },
    /// Take over index-knowledge's folders (~/.config/index-knowledge/roots.tsv)
    Adopt,
    /// Remove what index-knowledge left: each root's `.box/`, its Octobrain rows, its manifests.
    /// Lists what it would do unless --yes; never touches the files themselves or `.git`.
    Retire {
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum ClaudeCmd {
    /// Add kojiro to Claude Code: the MCP server (every project) and two hooks — SessionStart
    /// tells a new session what kojiro remembers about its folder; SessionEnd imports it at once
    Install,
    /// Remove exactly what `install` added
    Uninstall,
    /// Continue a chat in Claude Code (a kojiro chat is written as a Claude Code transcript)
    Resume {
        chat: String,
        /// The folder to continue in (default: the chat's, else here)
        #[arg(long = "in")]
        folder: Option<PathBuf>,
        /// Print the command instead of running it
        #[arg(long)]
        print: bool,
    },
}

#[derive(Subcommand)]
enum SettingsCmd {
    /// Print the settings, or one value (JSON pointer, e.g. /providers/0/name)
    Get {
        pointer: Option<String>,
        #[arg(long)]
        reveal: bool,
    },
    /// Apply a JSON merge-patch, e.g. '{"auto_sort": false}' (keys given as "…" are kept)
    Set { patch: String },
    /// Edit settings.json in $EDITOR; saved only if it still reads as settings
    Edit,
}

#[derive(Subcommand)]
enum KernelCmd {
    /// Show the running kernel (starting one if needed)
    Status,
    /// Stop the running kernel
    Stop,
}

/// Chat by id prefix, else by title substring (most recent match).
fn find<'a>(chats: &'a [Meta], q: &str) -> Result<&'a Meta> {
    chats
        .iter()
        .find(|c| c.id.to_string().starts_with(q))
        .or_else(|| chats.iter().find(|c| c.title.to_lowercase().contains(&q.to_lowercase())))
        .with_context(|| format!("no chat matches {q:?}"))
}

fn ago(t: u64) -> String {
    let s = kojiro_commons::store::now().saturating_sub(t);
    match s {
        0..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// Undoes index-knowledge's indexing: per root, its Octobrain rows (`box://local/<parent>/<name>/<file>`,
/// PDFs as `<file>.pdf.txt`, as it stored them), the `.box/` of symlinks in the folder, and its
/// manifest. kojiro's own knowledge box replaces them. Dry run unless `yes`.
fn retire_index_knowledge(yes: bool) -> Result<()> {
    let home = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let tsv = std::fs::read_to_string(home.join(".config/index-knowledge/roots.tsv")).context("no index-knowledge roots")?;
    for (name, path) in tsv.lines().filter_map(|l| l.split_once('\t')) {
        let root = std::path::Path::new(path);
        let parts: Vec<String> = root.components().filter_map(|c| c.as_os_str().to_str()).filter(|s| *s != "/").map(str::to_lowercase).collect();
        let id = match parts.len() {
            0 => "local/box".to_string(),
            1 => format!("local/{}", parts[0]),
            n => format!("local/{}/{}", parts[n - 2], parts[n - 1]),
        };
        let manifest = home.join(".local/state/index-knowledge").join(format!("{name}.tsv"));
        let files: Vec<String> = std::fs::read_to_string(&manifest).unwrap_or_default().lines().filter_map(|l| l.split('\t').next().map(String::from)).collect();
        let boxdir = root.join(".box");
        println!("{} {name} ({path})", if yes { "retiring".red().to_string() } else { "would retire".yellow().to_string() });
        println!("  {} Octobrain rows under box://{id}/", files.len());
        println!("  {}{}", boxdir.display(), if boxdir.exists() { "" } else { " (absent)" });
        println!("  {}{}", manifest.display(), if manifest.exists() { "" } else { " (absent)" });
        if !yes {
            continue;
        }
        for rel in &files {
            let key = if rel.to_lowercase().ends_with(".pdf") { format!("{rel}.txt") } else { rel.clone() };
            std::process::Command::new("octobrain")
                .args(["knowledge", "delete", &format!("box://{id}/{key}")])
                .current_dir(root)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .ok();
        }
        std::fs::remove_dir_all(&boxdir).ok();
        std::fs::remove_file(&manifest).ok();
    }
    if !yes {
        println!("{}", "dry run: nothing changed; --yes to do it".bright_black());
    }
    Ok(())
}

/// Every chat without its messages, from the kernel.
async fn list(link: &Link) -> Result<Vec<Meta>> {
    match link.ask(Req::List).await? {
        Resp::Index(c) => Ok(c),
        r => bail!("unexpected answer {r:?}"),
    }
}

/// One chat with its messages.
async fn get(link: &Link, id: uuid::Uuid) -> Result<Chat> {
    match link.ask(Req::Get(id)).await? {
        Resp::Chat(Some(c)) => Ok(c),
        Resp::Chat(None) => bail!("chat {id} is gone"),
        r => bail!("unexpected answer {r:?}"),
    }
}

/// A root's files under `under`, as an indented tree: ○ not asked for, ◐ being read, ● read.
fn print_files(files: &[kojiro_commons::db::DocFile], under: &str) {
    let under = under.trim_matches('/');
    let mut shown: Vec<&str> = vec![];
    for f in files.iter().filter(|f| under.is_empty() || f.rel == under || f.rel.starts_with(&format!("{under}/"))) {
        let parts: Vec<&str> = f.rel.split('/').collect();
        // Folders not printed yet, from the shallowest.
        for depth in 0..parts.len() - 1 {
            let folder = &f.rel[..parts[..=depth].iter().map(|p| p.len() + 1).sum::<usize>() - 1];
            if !shown.contains(&folder) {
                shown.push(folder);
                println!("{}{}/", "  ".repeat(depth), parts[depth].blue().bold());
            }
        }
        let mark = match (f.queued, f.read) {
            (_, r) if r >= f.pages && f.pages > 0 => "●".green().to_string(),
            (true, _) => "◐".yellow().to_string(),
            (false, 0) => "○".bright_black().to_string(),
            (false, _) => "◑".bright_black().to_string(),
        };
        let errors = if f.errors > 0 { format!(" · {} failed", f.errors).red().to_string() } else { String::new() };
        println!("{}{mark} {}  {}{errors}", "  ".repeat(parts.len() - 1), parts[parts.len() - 1], format!("{}/{} pages", f.read, f.pages).bright_black());
    }
}

/// The `kojiro` hooks and the MCP server run: the stable symlink when there is one.
fn kojiro_bin() -> String {
    let link = dirs::home_dir().unwrap_or_default().join(".local/bin/kojiro");
    if link.exists() {
        return link.to_string_lossy().into_owned();
    }
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "kojiro".into())
}

fn shell_quote(p: &std::path::Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"))
}

/// A message of `c` by id prefix.
fn msg_id(c: &Chat, prefix: &str) -> Result<uuid::Uuid> {
    let mut hits = c.msgs.iter().filter(|m| m.id.to_string().starts_with(prefix));
    let m = hits.next().with_context(|| format!("no message {prefix:?} in “{}”", c.title))?;
    if hits.next().is_some() {
        bail!("message prefix {prefix:?} is ambiguous");
    }
    Ok(m.id)
}

/// Streams a turn to the terminal: the reply on stdout, reasoning, tools and files on stderr.
async fn stream(link: &Link, c: &Chat, image: bool, effort: Option<String>, provider: Option<String>, cite: bool) -> Result<()> {
    let mut out = std::io::stdout();
    link.turn(c, image, effort, provider, cite, |ev| match ev {
        Ev::Delta(d) => {
            write!(out, "{d}").ok();
            out.flush().ok();
        }
        Ev::Thought(t) => eprint!("{}", t.bright_black()),
        Ev::Step(s) if matches!(s.status.as_str(), "completed" | "failed") => {
            let mark = if s.status == "failed" { "✗".red().to_string() } else { "✓".green().to_string() };
            eprintln!("{} {} {mark}", "⏺".cyan(), s.title);
            if let Some(first) = s.output.lines().find(|l| !l.trim().is_empty()) {
                eprintln!("  {} {}", "⎿".bright_black(), first.chars().take(120).collect::<String>().bright_black());
            }
        }
        Ev::Step(_) => {}
        Ev::Plan(p) => {
            for item in p {
                eprintln!("  {} {}", if item.status == "completed" { "☑" } else { "☐" }, item.text.bright_black());
            }
        }
        Ev::Refs(r) => eprintln!("{} {}", "context:".bright_black(), r.iter().map(|r| if r.page > 0 { format!("{} p.{}", r.label, r.page) } else { r.label.clone() }).collect::<Vec<_>>().join(", ").bright_black()),
        Ev::File(f) => eprintln!("{} {}", "↳".green(), f.path.display()),
        Ev::Tokens(k) => eprintln!("{}", format!("tokens: {} in · {} cached ({:.0}% hit) · {} cache write · {} out", k.input, k.cache_read, k.hit_rate() * 100., k.cache_write, k.output).bright_black()),
        Ev::Usage { .. } | Ev::Done(_) => {}
    })
    .await?;
    println!();
    eprintln!("{} {}", "chat".bright_black(), (&c.id.to_string()[..8]).bright_black());
    Ok(())
}

/// Applies `f` to a chat (by id prefix or title) and saves it.
async fn change(chat: &str, f: impl Fn(&mut Chat), done: &str) -> Result<()> {
    let link = Link::connect().await?;
    let mut c = link.find(chat).await?;
    f(&mut c);
    link.ask(Req::Save(c.clone())).await?;
    eprintln!("{} {}", done.green(), c.title);
    Ok(())
}

/// Edits `text` in $EDITOR (vi when unset); the file's new contents.
pub(crate) fn edit_in_editor(text: &str, suffix: &str) -> Result<String> {
    let path = std::env::temp_dir().join(format!("kojiro-{}{suffix}", std::process::id()));
    std::fs::write(&path, text)?;
    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".into());
    let mut parts = editor.split_whitespace();
    let status = std::process::Command::new(parts.next().unwrap_or("vi")).args(parts).arg(&path).status().with_context(|| format!("running {editor}"))?;
    let out = std::fs::read_to_string(&path);
    std::fs::remove_file(&path).ok();
    if !status.success() {
        bail!("{editor} exited with {status}");
    }
    Ok(out?)
}

/// `kojiro settings edit`, and the TUI's "Edit settings…": the editor reopens on a file that no
/// longer reads as settings, until it does or the user gives up.
pub(crate) fn edit_settings() -> Result<bool> {
    let mut text = serde_json::to_string_pretty(&Settings::load())?;
    loop {
        let new = edit_in_editor(&text, ".json")?;
        if new == text {
            return Ok(false);
        }
        match serde_json::from_str::<Settings>(&new) {
            Ok(s) => {
                s.save()?;
                return Ok(true);
            }
            Err(e) => {
                eprint!("{} {e}\nEdit again? [Y/n] ", "not valid settings:".red());
                std::io::stderr().flush().ok();
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if answer.trim().eq_ignore_ascii_case("n") {
                    return Ok(false);
                }
                text = new;
            }
        }
    }
}

/// Connect to a provider's agent (if it is one) and wait until it has introduced itself.
/// `kojiro sync serve | now | status | add | remove`.
async fn sync_peers(action: SyncCmd) -> Result<()> {
    let mut set = Settings::load();
    match action {
        SyncCmd::Serve { listen, token, stop } => {
            if stop {
                set.peers.listen = None;
            } else {
                listen.parse::<SocketAddr>().with_context(|| format!("{listen} isn't an address:port"))?;
                if let Some(t) = token {
                    set.peers.token = t;
                }
                if set.peers.secret().is_empty() {
                    set.peers.token = uuid::Uuid::new_v4().simple().to_string();
                }
                set.peers.listen = Some(listen);
            }
            set.save()?;
            let Resp::Text(state) = Link::connect().await?.ask(Req::PeerServe).await? else { bail!("unexpected answer") };
            eprintln!("{} {state}", "sync".green());
            if !stop {
                eprintln!("on the other device: kojiro sync add <name> ws://<this machine>:<port> --token {}", set.peers.secret());
            }
            Ok(())
        }
        SyncCmd::Now { peer } => {
            let Resp::Text(report) = Link::connect().await?.ask(Req::PeerSync(peer)).await? else { bail!("unexpected answer") };
            println!("{report}");
            Ok(())
        }
        SyncCmd::Status => {
            let Resp::Text(report) = Link::connect().await?.ask(Req::PeerStatus).await? else { bail!("unexpected answer") };
            println!("{report}");
            Ok(())
        }
        SyncCmd::Add { name, url, token } => {
            check_peer_url(&url)?;
            set.peers.list.retain(|p| !p.name.eq_ignore_ascii_case(&name));
            set.peers.list.push(kojiro_commons::store::Peer { name: name.clone(), url, token: token.unwrap_or_default(), token_env: None });
            set.save()?;
            eprintln!("{} {name} (the kernel syncs with it within seconds; `kojiro sync now` to wait for it)", "added".green());
            Ok(())
        }
        SyncCmd::Remove { name } => {
            let before = set.peers.list.len();
            set.peers.list.retain(|p| !p.name.eq_ignore_ascii_case(&name));
            if set.peers.list.len() == before {
                bail!("no peer named {name:?}");
            }
            set.save()?;
            eprintln!("{} {name}", "removed".green());
            Ok(())
        }
    }
}

/// A peer address kojiro can dial: `ws://` or `wss://`, with a host.
fn check_peer_url(url: &str) -> Result<()> {
    let host = url.strip_prefix("ws://").or_else(|| url.strip_prefix("wss://"));
    if host.is_none_or(|h| h.is_empty()) {
        bail!("{url} isn't a peer address: use ws://host:7790 (or wss:// behind a TLS proxy)");
    }
    Ok(())
}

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
    kojiro_commons::adopt_login_path();
    let cli = Cli::parse();
    match cli.cmd.unwrap_or(Cmd::Tui) {
        Cmd::Tui => {
            let rt = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || tui::run(rt)).await?
        }
        // The kernel owns its runtime, so it runs outside this one.
        Cmd::Kernel { action: None } => std::thread::spawn(kojiro_commons::ipc::run).join().map_err(|_| anyhow::anyhow!("kernel panicked"))?,
        Cmd::Kernel { action: Some(KernelCmd::Status) } => {
            let Resp::Status(s) = Link::connect().await?.ask(Req::Status).await? else { anyhow::bail!("unexpected answer") };
            let up = kojiro_commons::store::now().saturating_sub(s.started);
            println!(
                "{} pid {} · up {}h{:02}m · {} chats · {:.1} MB · {} · embeddings {}/{} · distiller {}",
                "kernel".green().bold(),
                s.pid,
                up / 3600,
                up / 60 % 60,
                s.chats,
                s.db_bytes as f64 / 1e6,
                if s.synced { "Turso sync on" } else { "local only" },
                s.embedded.0,
                s.embedded.0 + s.embedded.1,
                s.distill,
            );
            Ok(())
        }
        Cmd::Kernel { action: Some(KernelCmd::Stop) } => match kojiro_commons::ipc::Client::open()?.call(&Req::Shutdown) {
            Ok(_) => {
                eprintln!("{}", "kernel stopped".green());
                Ok(())
            }
            Err(e) => Err(e),
        },
        Cmd::Chat { message, chat, provider, file, no_docs, image, effort, reply_to } => {
            let text = match message {
                Some(m) => m,
                None => std::io::read_to_string(std::io::stdin())?,
            };
            let link = Link::connect().await?;
            let mut c = match chat {
                Some(q) => get(&link, find(&list(&link).await?, &q)?.id).await?,
                None => {
                    let mut c = Chat::new();
                    c.title = text.lines().next().unwrap_or_default().chars().take(60).collect();
                    c.cwd = tui::here();
                    c
                }
            };
            let files = file.iter().map(|p| kojiro_commons::store::Attachment::import(p)).collect::<Result<Vec<_>>>()?;
            let reply = reply_to.map(|r| msg_id(&c, &r)).transpose()?;
            c.push(c.head, Role::User, text, files, reply);
            stream(&link, &c, image, effort, provider, !no_docs).await
        }
        Cmd::Retry { chat, provider, no_docs } => {
            let link = Link::connect().await?;
            let mut c = link.find(&chat).await?;
            // The current branch ends at a reply: answer its question again, beside it.
            let last = c.head.and_then(|h| c.get(h)).context("the chat is empty")?;
            if last.role == Role::Assistant {
                c.head = last.parent;
            }
            stream(&link, &c, false, None, provider, !no_docs).await
        }
        Cmd::Stop { chat } => {
            let link = Link::connect().await?;
            let c = link.find(&chat).await?;
            link.ask(Req::Cancel(c.id)).await?;
            eprintln!("{} {}", "stopped".yellow(), c.title);
            Ok(())
        }
        Cmd::Pin { chat } => change(&chat, |c| c.pinned = true, "pinned").await,
        Cmd::Unpin { chat } => change(&chat, |c| c.pinned = false, "unpinned").await,
        Cmd::Rename { chat, title } => change(&chat, move |c| c.title = title.clone(), "renamed").await,
        Cmd::Mv { chat, folder } => {
            let to = (folder != "-").then_some(folder);
            if let Some(f) = &to {
                let mut set = Settings::load();
                if !set.folders.contains(f) {
                    set.folders.push(f.clone());
                    set.save()?;
                }
            }
            change(&chat, move |c| c.folder = to.clone(), "moved").await
        }
        Cmd::Fork { chat, at } => {
            let link = Link::connect().await?;
            let c = link.find(&chat).await?;
            let at = match at {
                Some(p) => msg_id(&c, &p)?,
                None => c.head.context("the chat is empty")?,
            };
            let f = c.fork(at);
            link.ask(Req::Save(f.clone())).await?;
            eprintln!("{} {}  {}", "forked".green(), f.title, (&f.id.to_string()[..8]).bright_black());
            Ok(())
        }
        Cmd::Sync { action: Some(action) } => sync_peers(action).await,
        Cmd::Sync { action: None } => {
            let set = Settings::load();
            let link = Link::connect().await?;
            if !set.peers.list.is_empty() {
                let Resp::Text(report) = link.ask(Req::PeerSync(None)).await? else { bail!("unexpected answer") };
                eprintln!("{}\n{report}", "peers".green());
            }
            if set.sync.as_ref().is_none_or(|r| r.url.is_empty()) {
                if set.peers.list.is_empty() {
                    bail!("nothing to sync with: add a peer (kojiro sync add <name> ws://host:7790) or set Turso Cloud (settings › sync)");
                }
                return Ok(());
            }
            let mut events = link.events()?;
            link.ask(Req::Sync).await?;
            let outcome = tokio::time::timeout(std::time::Duration::from_secs(120), async {
                loop {
                    match events.recv().await {
                        Ok(Event::Synced { pulled, error }) => return Ok((pulled, error)),
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => bail!("the kernel went away"),
                        _ => {}
                    }
                }
            })
            .await
            .context("sync took over 2 minutes")??;
            match outcome {
                (_, Some(e)) => bail!("sync: {e}"),
                (pulled, None) => eprintln!("{} {}", "synced".green(), if pulled { "(pulled changes)" } else { "" }),
            }
            Ok(())
        }
        Cmd::Cwd { chat, folder } => {
            let link = Link::connect().await?;
            let mut c = link.find(&chat).await?;
            match folder {
                None => println!("{}", c.cwd.as_deref().unwrap_or("(none: the provider's folder)")),
                Some(f) => {
                    c.cwd = if f == "-" { None } else { Some(std::fs::canonicalize(&f).with_context(|| format!("no folder {f}"))?.to_string_lossy().into_owned()) };
                    link.ask(Req::Save(c.clone())).await?;
                    eprintln!("{} {} → {}", "folder".green(), c.title, c.cwd.as_deref().unwrap_or("none"));
                }
            }
            Ok(())
        }
        Cmd::Claude { action: ClaudeCmd::Install } => {
            let bin = kojiro_bin();
            let (_, after) = kojiro_commons::claude::set_hooks(true, &bin)?;
            eprintln!("{} SessionStart and SessionEnd hooks in {}", "added".green(), kojiro_commons::claude::settings_path().display());
            let _ = after;
            match std::process::Command::new("claude").args(["mcp", "add", "--scope", "user", "kojiro", "--", &bin, "mcp"]).output() {
                Ok(o) if o.status.success() => eprintln!("{} the kojiro MCP server (every project)", "added".green()),
                Ok(o) => eprintln!("{} {}", "MCP server:".yellow(), String::from_utf8_lossy(&o.stderr).trim()),
                Err(_) => eprintln!("{} `claude` isn't on PATH; add the server with: claude mcp add --scope user kojiro -- {bin} mcp", "MCP server:".yellow()),
            }
            Ok(())
        }
        Cmd::Claude { action: ClaudeCmd::Uninstall } => {
            kojiro_commons::claude::set_hooks(false, &kojiro_bin())?;
            eprintln!("{} kojiro's hooks from {}", "removed".green(), kojiro_commons::claude::settings_path().display());
            if std::process::Command::new("claude").args(["mcp", "remove", "--scope", "user", "kojiro"]).output().is_ok_and(|o| o.status.success()) {
                eprintln!("{} the kojiro MCP server", "removed".green());
            }
            Ok(())
        }
        Cmd::Claude { action: ClaudeCmd::Resume { chat, folder, print } } => {
            let link = Link::connect().await?;
            let mut c = link.find(&chat).await?;
            let (folder, path) = kojiro_commons::claude::resume_target(&mut c, folder)?;
            link.ask(Req::Save(c.clone())).await?;
            if print {
                println!("cd {} && claude --resume {}", shell_quote(&folder), shell_quote(&path));
                return Ok(());
            }
            eprintln!("{} “{}” in {}", "continuing".green(), c.title, folder.display());
            let status = std::process::Command::new("claude").arg("--resume").arg(&path).current_dir(&folder).status().context("running claude")?;
            if !status.success() {
                bail!("claude exited with {status}");
            }
            Ok(())
        }
        Cmd::Hook { event } => {
            // The hook's input: JSON on stdin (session_id, transcript_path, cwd, …).
            let input: serde_json::Value = serde_json::from_str(&std::io::read_to_string(std::io::stdin()).unwrap_or_default()).unwrap_or_default();
            let link = Link::connect().await?;
            match event.as_str() {
                "session-start" => {
                    let cwd = std::path::PathBuf::from(input["cwd"].as_str().unwrap_or("."));
                    let here = std::fs::canonicalize(&cwd).unwrap_or(cwd.clone()).to_string_lossy().into_owned();
                    let session = input["session_id"].as_str().unwrap_or_default();
                    let own = uuid::Uuid::new_v5(&kojiro_commons::scan::NS, format!("claude-code:{session}").as_bytes());
                    let mut metas: Vec<Meta> = link.chats().await?.into_iter().filter(|m| m.cwd.as_deref() == Some(here.as_str()) && m.id != own && m.id.to_string() != session).collect();
                    metas.sort_by_key(|m| std::cmp::Reverse(m.updated));
                    let mut chats = vec![];
                    for m in metas.into_iter().take(8) {
                        if let Ok(c) = link.chat(m.id).await {
                            chats.push((c, m.harness));
                        }
                    }
                    println!("{}", kojiro_commons::claude::context(&chats, &cwd));
                }
                "session-end" => {
                    link.ask(Req::Scan).await?;
                }
                e => bail!("unknown hook event {e}"),
            }
            Ok(())
        }
        Cmd::Settings { action } => match action.unwrap_or(SettingsCmd::Get { pointer: None, reveal: false }) {
            SettingsCmd::Get { pointer, reveal } => {
                let set = Settings::load();
                let v = if reveal { serde_json::to_value(&set)? } else { kojiro_commons::mcp::redacted(&set) };
                let v = match &pointer {
                    Some(p) => v.pointer(p).with_context(|| format!("no setting at {p}"))?.clone(),
                    None => v,
                };
                println!("{}", serde_json::to_string_pretty(&v)?);
                Ok(())
            }
            SettingsCmd::Set { patch } => {
                let patch: serde_json::Value = serde_json::from_str(&patch).context("the patch isn't JSON")?;
                kojiro_commons::mcp::patch_settings(&patch)?;
                eprintln!("{}", "settings saved".green());
                Ok(())
            }
            SettingsCmd::Edit => {
                if edit_settings()? {
                    eprintln!("{}", "settings saved".green());
                } else {
                    eprintln!("{}", "unchanged".bright_black());
                }
                Ok(())
            }
        },
        Cmd::Ls { folder, pinned, query, limit } => {
            let link = Link::connect().await?;
            let all = list(&link).await?;
            // A query searches titles and messages in the kernel; chats keep its order.
            let hits: Option<Vec<uuid::Uuid>> = match query {
                Some(q) => match link.ask(Req::Search { query: q, limit: 500 }).await? {
                    Resp::Hits(h) => Some(h.into_iter().filter_map(|h| h.chat()).collect()),
                    r => bail!("unexpected answer {r:?}"),
                },
                None => None,
            };
            let mut shown: Vec<&Meta> = match &hits {
                Some(ids) => ids.iter().filter_map(|id| all.iter().find(|c| c.id == *id)).collect(),
                None => all.iter().collect(),
            };
            let mut seen = std::collections::HashSet::new();
            shown.retain(|c| seen.insert(c.id));
            for c in shown.into_iter().filter(|c| folder.as_ref().is_none_or(|f| c.folder.as_ref() == Some(f)) && (!pinned || c.pinned)).take(limit) {
                println!(
                    "{}  {:>5}  {}{}{}",
                    (&c.id.to_string()[..8]).bright_black(),
                    ago(c.updated).bright_black(),
                    if c.pinned { "📌 " } else { "" },
                    c.title.bold(),
                    c.folder.as_ref().or(c.via.as_ref()).map(|f| format!("  {}", f.magenta())).unwrap_or_default()
                );
            }
            Ok(())
        }
        Cmd::Show { chat, tree, branch, ids } => {
            let link = Link::connect().await?;
            let mut c = link.find(&chat).await?;
            if tree {
                for leaf in c.leaves() {
                    let m = c.get(leaf).context("leaf")?;
                    let cur = if Some(leaf) == c.head { "●".green().to_string() } else { " ".into() };
                    let depth = Chat { head: Some(leaf), ..c.clone() }.thread().len();
                    let line: String = m.text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().chars().take(80).collect();
                    println!("{cur} {}  {:>3} msgs  {}", (&leaf.to_string()[..8]).bright_black(), depth, line);
                }
                return Ok(());
            }
            if let Some(b) = branch {
                c.head = Some(c.leaf(msg_id(&c, &b)?));
            }
            if ids {
                for m in c.thread() {
                    let who = if m.role == Role::User { "you" } else { "assistant" };
                    let line: String = m.text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().chars().take(80).collect();
                    println!("{}  {:<9}  {}", (&m.id.to_string()[..8]).bright_black(), who, line);
                }
                return Ok(());
            }
            let md = io::to_markdown(&c);
            // A terminal that draws images: formulas typeset, image attachments shown.
            print!("{}", if inline::supported() { inline::render(&md) } else { md });
            Ok(())
        }
        Cmd::Rm { chat, msg } => {
            let link = Link::connect().await?;
            let chats = list(&link).await?;
            let c = find(&chats, &chat)?;
            if let Some(prefix) = msg {
                let full = link.chat(c.id).await?;
                let id = msg_id(&full, &prefix)?;
                if let Resp::Err(e) = link.ask(Req::Prune { chat: c.id, msg: id }).await? {
                    bail!(e);
                }
                eprintln!("{} a message (and what followed it) from {}", "removed".red(), c.title);
                return Ok(());
            }
            link.ask(Req::Delete(c.id)).await?;
            eprintln!("{} {}", "deleted".red(), c.title);
            Ok(())
        }
        Cmd::Import { paths, scan } => {
            let link = Link::connect().await?;
            let chats = if paths.is_empty() { vec![] } else { io::import(&paths)? };
            // Imports carry stable ids, so only the chats they share ids with are fetched.
            let known: std::collections::HashSet<uuid::Uuid> = list(&link).await?.into_iter().map(|m| m.id).collect();
            let mut existing = vec![];
            for c in chats.iter().filter(|c| known.contains(&c.id)) {
                existing.push(get(&link, c.id).await?);
            }
            let (changed, stats) = io::merge(&existing, chats);
            for c in changed {
                link.ask(Req::Save(c)).await?;
            }
            eprintln!("{} {stats}", "imported".green());
            if scan {
                // Imported sessions already update by themselves; this takes the new ones too.
                link.ask(Req::Scan).await?;
                let Resp::Chats(found) = link.ask(Req::Found).await? else { bail!("unexpected answer") };
                eprintln!("{} {} new harness conversations", "imported".green(), found.len());
                link.ask(Req::Import(found.iter().map(|c| c.id).collect())).await?;
            }
            Ok(())
        }
        Cmd::Export { dest, json, chat } => {
            let link = Link::connect().await?;
            let all = list(&link).await?;
            let ids: Vec<uuid::Uuid> = match chat {
                Some(q) => vec![find(&all, &q)?.id],
                None => all.iter().map(|m| m.id).collect(),
            };
            let mut chats = Vec::with_capacity(ids.len());
            for id in ids {
                chats.push(get(&link, id).await?);
            }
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
        Cmd::Agent { provider, mode, set: opt } if mode.is_some() || opt.is_some() => {
            if provider.is_some() {
                bail!("--mode and --set act on the active provider's agent (switch with `providers --use`)");
            }
            // The kernel's agent, the one chats talk to.
            let link = Link::connect().await?;
            let Resp::Agent(st) = link.ask(Req::Agent).await? else { bail!("unexpected answer") };
            if !st.connected {
                bail!("the active provider's agent isn't connected{}", st.error.map(|e| format!(": {e}")).unwrap_or_default());
            }
            if let Some(m) = mode {
                let c = st.modes.iter().find(|c| c.id == m || c.name.eq_ignore_ascii_case(&m)).with_context(|| format!("no mode {m:?}; modes: {}", st.modes.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")))?;
                link.ask(Req::SetMode(c.id.clone())).await?;
                eprintln!("{} {}", "mode".green(), c.name);
            }
            if let Some(kv) = opt {
                let (k, v) = kv.split_once('=').context("--set takes option=value")?;
                let o = st.config.iter().find(|o| o.id == k || o.name.eq_ignore_ascii_case(k)).with_context(|| format!("no option {k:?}"))?;
                let value = match &o.value {
                    kojiro_commons::acp::ConfigValue::Bool(_) => serde_json::Value::Bool(v.parse().context("a true/false option")?),
                    kojiro_commons::acp::ConfigValue::Select { options, .. } => {
                        let c = options.iter().find(|c| c.id == v || c.name.eq_ignore_ascii_case(v)).with_context(|| format!("{} is one of: {}", o.name, options.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")))?;
                        serde_json::Value::String(c.id.clone())
                    }
                };
                link.ask(Req::SetConfig(o.id.clone(), value)).await?;
                eprintln!("{} {} = {v}", "set".green(), o.name);
            }
            Ok(())
        }
        Cmd::Agent { provider, .. } => {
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
        Cmd::Mcp => kojiro_commons::mcp::serve().await,
        Cmd::Compact => {
            let Resp::Text(report) = Link::connect().await?.ask(Req::Compact).await? else { bail!("unexpected answer") };
            eprintln!("{} {report}", "compacted".green());
            Ok(())
        }
        // index-knowledge's leftovers: no kernel involved.
        Cmd::Roots { action: Some(RootsCmd::Retire { yes }) } => retire_index_knowledge(yes),
        Cmd::Roots { action } => {
            let link = Link::connect().await?;
            match action {
                Some(RootsCmd::Retire { .. }) => unreachable!("handled above"),
                Some(RootsCmd::Add { name, path, all }) => {
                    link.ask(Req::AddRoot { name: name.clone(), path: path.to_string_lossy().into_owned(), on_demand: !all }).await?;
                    if all {
                        eprintln!("{} {name}: reading in the background", "added".green());
                    } else {
                        eprintln!("{} {name}: files are listed; `kojiro roots read {name} <path>` reads them", "added".green());
                    }
                }
                Some(RootsCmd::Files { name, path }) => {
                    let Resp::Files(files) = link.ask(Req::Files(name.clone())).await? else { bail!("unexpected answer") };
                    print_files(&files, path.as_deref().unwrap_or(""));
                    return Ok(());
                }
                Some(RootsCmd::Read { name, path }) => {
                    link.ask(Req::Queue { root: name.clone(), path: path.clone(), on: true }).await?;
                    eprintln!("{} {name}/{}", "reading".green(), path.unwrap_or_default());
                    return Ok(());
                }
                Some(RootsCmd::Skip { name, path }) => {
                    link.ask(Req::Queue { root: name.clone(), path: path.clone(), on: false }).await?;
                    eprintln!("{} {name}/{}", "skipping".yellow(), path.unwrap_or_default());
                    return Ok(());
                }
                Some(RootsCmd::Mv { name, new }) => {
                    link.ask(Req::RenameRoot(name.clone(), new.clone())).await?;
                    eprintln!("{} {name} → {new}", "renamed".green());
                }
                Some(RootsCmd::Rm { name }) => {
                    link.ask(Req::RemoveRoot(name.clone())).await?;
                    eprintln!("{} {name}", "removed".red());
                }
                Some(RootsCmd::Reread { name }) => {
                    link.ask(Req::Reread(name)).await?;
                    eprintln!("{} pages that wanted a vision model", "queued".green());
                }
                Some(RootsCmd::Adopt) => {
                    let tsv = std::fs::read_to_string(std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".config/index-knowledge/roots.tsv")).context("no index-knowledge roots")?;
                    for (name, path) in tsv.lines().filter_map(|l| l.split_once('\t')) {
                        // The Markdown chat archive is already in kojiro, as chats.
                        if path.ends_with("knowledge/chats") {
                            eprintln!("{} {name} ({path}): your chat archive, already imported as chats", "skipped".yellow());
                            continue;
                        }
                        link.ask(Req::AddRoot { name: name.into(), path: path.into(), on_demand: false }).await?;
                        eprintln!("{} {name} {}", "adopted".green(), path.bright_black());
                    }
                }
                None => {}
            }
            let Resp::Roots(roots) = link.ask(Req::Roots).await? else { bail!("unexpected answer") };
            for r in roots {
                let read = r.text + r.vision + r.wanted;
                println!("{}  {}{}", r.name.bold(), r.path.bright_black(), if r.on_demand { format!("  · on demand, {} of {} files asked for", r.queued, r.docs).bright_black().to_string() } else { String::new() });
                println!(
                    "  {} docs · {read}/{} pages read ({} text, {} vision{}{}){}",
                    r.docs,
                    r.pages,
                    r.text,
                    r.vision,
                    if r.wanted > 0 { format!(", {} {}", r.wanted, "await a vision model".yellow()) } else { String::new() },
                    if r.errors > 0 { format!(", {} {}", r.errors, "failed".red()) } else { String::new() },
                    if r.waiting > 0 { format!(" · {} waiting", r.waiting) } else { String::new() },
                );
            }
            Ok(())
        }
        Cmd::Search { query, limit } => {
            let link = Link::connect().await?;
            let all = list(&link).await?;
            let Resp::Hits(hits) = link.ask(Req::Search { query, limit }).await? else { bail!("unexpected answer") };
            for h in hits {
                let badge = match h.how {
                    kojiro_commons::proto::How::Text => "=".cyan().to_string(),
                    kojiro_commons::proto::How::Meaning => "≈".magenta().to_string(),
                    kojiro_commons::proto::How::Both => "≡".green().to_string(),
                };
                let (id, title) = match &h.source {
                    kojiro_commons::proto::Source::Chat { chat, .. } => (chat.to_string()[..8].to_string(), all.iter().find(|c| c.id == *chat).map_or("(gone)".to_string(), |c| c.title.clone())),
                    kojiro_commons::proto::Source::Doc { path, page, .. } => ("document".into(), format!("{path} · p.{page}")),
                };
                println!("{badge} {}  {}  {}", id.bright_black(), title.bold(), h.snippet.chars().take(100).collect::<String>().bright_black());
            }
            Ok(())
        }
        Cmd::Distill { stats: true, .. } => {
            let Resp::DistillStats(st) = Link::connect().await?.ask(Req::DistillStats).await? else { bail!("unexpected answer") };
            let n = |op: &str| st.ops.iter().find(|(o, ..)| o == op).map_or((0, 0), |(_, all, week)| (*all, *week));
            let max = st.daily.iter().copied().max().unwrap_or(0).max(1);
            let spark: String = st.daily.iter().map(|d| ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][(d * 7 / max).min(7)]).collect();
            println!("{} memories · {} notes kept from {} chats", st.memories.to_string().bold(), st.notes, st.chats);
            for (label, i) in [("last 7 days", 1), ("all time", 0)] {
                let pick = |op: &str| if i == 1 { n(op).1 } else { n(op).0 };
                println!("{:<12} {} added · {} updated · {} forgotten · {} skipped · {} errors", label.bright_black(), pick("add"), pick("update"), pick("forget"), pick("skip"), pick("error"));
            }
            println!("{:<12} {}", "added/day".bright_black(), spark.magenta());
            println!("{:<12} {}", "last run".bright_black(), st.last.map_or("never".into(), |t| format!("{} ago", ago(t))));
            if let Some((at, e)) = st.last_error {
                println!("{:<12} {} ago: {}", "last error".bright_black(), ago(at), e.red());
            }
            for (at, op, title) in st.recent.iter().take(10) {
                println!("  {:>5}  {:<7} {}", ago(*at).bright_black(), op.cyan(), title);
            }
            Ok(())
        }
        Cmd::Distill { chat: Some(chat), mode: Some(mode), .. } => {
            let link = Link::connect().await?;
            let mut c = link.find(&chat).await?;
            c.distill = match mode.as_str() { "on" => Some(true), "off" => Some(false), _ => None };
            link.ask(Req::Save(c.clone())).await?;
            eprintln!("{} {} → {mode}", "distillation".green(), c.title);
            Ok(())
        }
        Cmd::Distill { chat, .. } => {
            let chat = chat.context("which chat? (or --stats)")?;
            let link = Link::connect().await?;
            let id = find(&list(&link).await?, &chat)?.id;
            let mut events = link.events()?;
            link.ask(Req::Distill(id)).await?;
            loop {
                match events.recv().await {
                    Ok(Event::Distilled { chat, memories, notes, error }) if chat == id => {
                        if let Some(e) = error {
                            bail!(e);
                        }
                        eprintln!("{} {memories} memories, {notes} notes", "distilled".green());
                        return Ok(());
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => bail!("the kernel went away"),
                    _ => {}
                }
            }
        }
        Cmd::ShellInit { shell } => {
            print!("{}", match shell.as_str() {
                "fish" => "# kojiro: `kq <question>` asks from the prompt (in the repository you're in); `kq` opens kojiro.\nfunction kq\n    if test (count $argv) -eq 0\n        kojiro\n    else\n        kojiro chat -- \"$argv\"\n    end\nend\n",
                "zsh" | "bash" | "sh" => "# kojiro: `kq <question>` asks from the prompt (in the repository you're in); `kq` opens kojiro.\nkq() { if [ $# -eq 0 ]; then kojiro; else kojiro chat -- \"$*\"; fi; }\n",
                other => bail!("no shell functions for {other:?}: fish, zsh or bash"),
            });
            Ok(())
        }
        Cmd::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "kojiro", &mut std::io::stdout());
            Ok(())
        }
    }
}
