//! How UIs reach the kernel: over iceoryx2 to the kernel process (desktop), or to a kernel
//! running in this process (mobile, tests). Same requests, same events.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use uuid::Uuid;
use tokio::sync::broadcast;

use crate::{
    kernel::Kernel,
    llm::Ev,
    proto::{Event, Meta, Req, Resp},
    store::Chat,
};

#[derive(Clone)]
pub enum Link {
    #[cfg(feature = "ipc")]
    Ipc(Arc<crate::ipc::Client>),
    Local(Arc<Kernel>),
}

impl Link {
    /// The running kernel; when there is none, one is started from this binary (`<exe> kernel`)
    /// and keeps running after this process exits. Without the `ipc` feature: in-process.
    pub async fn connect() -> Result<Self> {
        #[cfg(feature = "ipc")]
        {
            if let Ok(c) = ping().await {
                return Ok(c);
            }
            spawn_kernel()?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                match ping().await {
                    Ok(c) => return Ok(c),
                    Err(e) if std::time::Instant::now() > deadline => bail!("kernel did not start (see kernel.log): {e:#}"),
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
                }
            }
        }
        #[cfg(not(feature = "ipc"))]
        Ok(Self::Local(Kernel::open().await?))
    }

    pub async fn call(&self, req: Req) -> Result<Resp> {
        match self {
            #[cfg(feature = "ipc")]
            Self::Ipc(c) => {
                let c = c.clone();
                tokio::task::spawn_blocking(move || c.call(&req)).await?
            }
            Self::Local(k) => Ok(k.handle(req).await),
        }
    }

    /// Like [`call`](Self::call), with `Resp::Err` turned into an error.
    pub async fn ask(&self, req: Req) -> Result<Resp> {
        match self.call(req).await? {
            Resp::Err(e) => bail!(e),
            r => Ok(r),
        }
    }

    pub fn events(&self) -> Result<broadcast::Receiver<Event>> {
        match self {
            #[cfg(feature = "ipc")]
            Self::Ipc(_) => {
                let (tx, rx) = broadcast::channel(1024);
                crate::ipc::Client::events(tx)?;
                Ok(rx)
            }
            Self::Local(k) => Ok(k.subscribe()),
        }
    }

    /// Every chat without its messages, most recently updated first.
    pub async fn chats(&self) -> Result<Vec<Meta>> {
        match self.ask(Req::List).await? {
            Resp::Index(m) => Ok(m),
            r => bail!("unexpected answer {r:?}"),
        }
    }

    pub async fn chat(&self, id: Uuid) -> Result<Chat> {
        match self.ask(Req::Get(id)).await? {
            Resp::Chat(Some(c)) => Ok(c),
            Resp::Chat(None) => bail!("no chat {id}"),
            r => bail!("unexpected answer {r:?}"),
        }
    }

    /// A chat by id prefix, else by title substring (the most recent match).
    pub async fn find(&self, q: &str) -> Result<Chat> {
        let all = self.chats().await?;
        let ql = q.to_lowercase();
        let m = all
            .iter()
            .find(|c| c.id.to_string().starts_with(q))
            .or_else(|| all.iter().find(|c| c.title.to_lowercase().contains(&ql)))
            .with_context(|| format!("no chat matches {q:?}"))?;
        self.chat(m.id).await
    }

    /// Saves `c` and generates the reply to its current branch, passing each event to `on`
    /// until the turn ends (the kernel saves the reply). Returns the reply's text.
    pub async fn turn(&self, c: &Chat, image: bool, effort: Option<String>, provider: Option<String>, cite: bool, mut on: impl FnMut(&Ev)) -> Result<String> {
        // Subscribe first, so no event of the turn is missed.
        let mut events = self.events()?;
        self.ask(Req::Save(c.clone())).await?;
        self.ask(Req::Turn { chat: c.id, image, effort, provider, cite }).await?;
        let mut text = String::new();
        loop {
            let ev = match events.recv().await {
                Ok(Event::Live { chat, ev }) if chat == c.id => ev,
                Err(broadcast::error::RecvError::Closed) => bail!("the kernel went away"),
                _ => continue,
            };
            on(&ev);
            match ev {
                Ev::Delta(d) => text.push_str(&d),
                Ev::Done(r) => return r.map(|()| text).map_err(anyhow::Error::msg),
                _ => {}
            }
        }
    }
}

#[cfg(feature = "ipc")]
async fn ping() -> Result<Link> {
    let c = Arc::new(tokio::task::spawn_blocking(crate::ipc::Client::open).await??);
    let link = Link::Ipc(c);
    link.ask(Req::Status).await?;
    Ok(link)
}

/// `<this exe> kernel`, detached into its own process group, output appended to `kernel.log`.
#[cfg(feature = "ipc")]
fn spawn_kernel() -> Result<()> {
    use std::os::unix::process::CommandExt;
    let log = std::fs::File::options().create(true).append(true).open(crate::store::dir().join("kernel.log"))?;
    std::process::Command::new(std::env::current_exe()?)
        .arg("kernel")
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    Ok(())
}
