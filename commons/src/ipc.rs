//! The kernel over iceoryx2. Four services, named per data folder so a test or dev
//! `KOJIRO_DIR` never reaches the real kernel:
//!
//! - `rpc`: request–response of serde_json bytes ([`Req`] → [`Resp`]);
//! - `events`: publish–subscribe of serde_json [`Event`]s;
//! - `wake` / `notify`: event services that wake the kernel after a request, and clients after a
//!   response or an event, so nobody polls while idle.

use std::{
    fs::File,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use iceoryx2::prelude::*;
use tokio::sync::broadcast;

use crate::{
    kernel::Kernel,
    proto::{Event, Req, Resp},
    store::dir,
};

/// Thread-safe ports: events are published straight from tokio tasks.
type Ipc = iceoryx2::service::ipc_threadsafe::Service;

/// How long a client waits for an answer (a full `List` of a large archive takes ~100 ms).
const TIMEOUT: Duration = Duration::from_secs(30);

fn name(kind: &str) -> Result<ServiceName> {
    let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, dir().to_string_lossy().as_bytes()).simple().to_string();
    Ok(ServiceName::new(&format!("kojiro/{}/{kind}", &id[..12]))?)
}

fn node() -> Result<Node<Ipc>> {
    // iceoryx2 prints a config notice to stdout otherwise.
    iceoryx2_log::set_log_level(iceoryx2_log::LogLevel::Error);
    cleanup_dead_nodes();
    Ok(NodeBuilder::new().create::<Ipc>()?)
}

/// Removes the iceoryx2 resources of dead processes (a crashed kernel or client); without this
/// their services stay "marked for destruction" and every later open fails.
fn cleanup_dead_nodes() {
    Node::<Ipc>::list(iceoryx2::config::Config::global_config(), |state| {
        if let NodeState::Dead(view) = state {
            view.blocking_remove_stale_resources(Duration::from_secs(2)).ok();
        }
        CallbackProgression::Continue
    })
    .ok();
}

fn encode<T: serde::Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).expect("protocol types serialize")
}

/// Runs the kernel until [`Req::Shutdown`]. Holds `kernel.lock`, so a second kernel for the same
/// data folder (launchd and a client racing to start one) exits at once, successfully: one is
/// running, which is what both wanted. The OS drops the lock with the process, even on a crash.
pub fn run() -> Result<()> {
    let lock = File::options().create(true).truncate(false).write(true).open(dir().join("kernel.lock"))?;
    if lock.try_lock().is_err() {
        eprintln!("kernel: one is already running for {}", dir().display());
        return Ok(());
    }
    let rt = tokio::runtime::Runtime::new()?;
    let kernel = rt.block_on(Kernel::open())?;
    let node = node()?;
    let server = node
        .service_builder(&name("rpc")?)
        .request_response::<[u8], [u8]>()
        .open_or_create()?
        .server_builder()
        .initial_max_slice_len(4096)
        .allocation_strategy(AllocationStrategy::PowerOfTwo)
        .create()?;
    let wake = node.service_builder(&name("wake")?).event().open_or_create()?.listener_builder().create()?;
    let notify = Arc::new(node.service_builder(&name("notify")?).event().open_or_create()?.notifier_builder().create()?);
    let publisher = node
        .service_builder(&name("events")?)
        .publish_subscribe::<[u8]>()
        .subscriber_max_buffer_size(1024)
        .open_or_create()?
        .publisher_builder()
        .initial_max_slice_len(1024)
        .allocation_strategy(AllocationStrategy::PowerOfTwo)
        .create()?;
    let (mut events, n) = (kernel.subscribe(), notify.clone());
    rt.spawn(async move {
        loop {
            match events.recv().await {
                Ok(ev) => {
                    let bytes = encode(&ev);
                    if let Err(e) = publisher.loan_slice_uninit(bytes.len()).map(|s| s.write_from_slice(&bytes)).map(|s| s.send()) {
                        eprintln!("kernel: publish failed: {e:?}");
                    }
                    n.notify().ok();
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    eprintln!("kernel: serving {} (pid {})", dir().display(), std::process::id());
    while !kernel.stopping() {
        // Requests wake the kernel; the timeout only bounds how late a shutdown is noticed.
        wake.timed_wait(|_| {}, Duration::from_secs(5))?;
        while let Some(req) = server.receive()? {
            let resp = match serde_json::from_slice::<Req>(req.payload()) {
                Ok(r) => rt.block_on(kernel.handle(r)),
                Err(e) => Resp::Err(format!("bad request: {e}")),
            };
            let bytes = encode(&resp);
            req.loan_slice_uninit(bytes.len())?.write_from_slice(&bytes).send()?;
            notify.notify()?;
        }
    }
    // Let clients take the last responses: samples of an exited process are dropped.
    std::thread::sleep(Duration::from_millis(300));
    eprintln!("kernel: stopped");
    Ok(())
}

type Rpc = iceoryx2::port::client::Client<Ipc, [u8], (), [u8], ()>;

/// A connection to a running kernel.
pub struct Client {
    rpc: Mutex<Rpc>,
    wake: iceoryx2::port::notifier::Notifier<Ipc>,
    answers: iceoryx2::port::listener::Listener<Ipc>,
    // Keeps the ports' node alive.
    _node: Node<Ipc>,
}

impl Client {
    pub fn open() -> Result<Self> {
        let node = node()?;
        let rpc = node
            .service_builder(&name("rpc")?)
            .request_response::<[u8], [u8]>()
            .open_or_create()?
            .client_builder()
            .initial_max_slice_len(4096)
            .allocation_strategy(AllocationStrategy::PowerOfTwo)
            .create()?;
        let wake = node.service_builder(&name("wake")?).event().open_or_create()?.notifier_builder().create()?;
        let answers = node.service_builder(&name("notify")?).event().open_or_create()?.listener_builder().create()?;
        Ok(Self { rpc: Mutex::new(rpc), wake, answers, _node: node })
    }

    /// One request, one response. Requests from one client are answered in order.
    pub fn call(&self, req: &Req) -> Result<Resp> {
        let rpc = self.rpc.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = encode(req);
        let pending = rpc.loan_slice_uninit(bytes.len())?.write_from_slice(&bytes).send()?;
        if pending.number_of_server_connections() == 0 {
            bail!("no kojiro kernel is running");
        }
        self.wake.notify()?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(r) = pending.receive()? {
                return serde_json::from_slice(r.payload()).context("bad response");
            }
            if !pending.is_connected() {
                bail!("the kernel went away");
            }
            if Instant::now() > deadline {
                bail!("the kernel did not answer within {TIMEOUT:?}");
            }
            self.answers.timed_wait(|_| {}, Duration::from_millis(100))?;
        }
    }

    /// Forwards the kernel's events to `tx` from a thread of its own, until `tx` has no receivers.
    pub fn events(tx: broadcast::Sender<Event>) -> Result<()> {
        let node = node()?;
        let sub = node
            .service_builder(&name("events")?)
            .publish_subscribe::<[u8]>()
            .subscriber_max_buffer_size(1024)
            .open_or_create()?
            .subscriber_builder()
            .create()?;
        let wakeups = node.service_builder(&name("notify")?).event().open_or_create()?.listener_builder().create()?;
        std::thread::spawn(move || -> Result<()> {
            let _node = node;
            loop {
                while let Some(s) = sub.receive()? {
                    if let Ok(ev) = serde_json::from_slice(s.payload())
                        && tx.send(ev).is_err()
                    {
                        return Ok(());
                    }
                }
                wakeups.timed_wait(|_| {}, Duration::from_secs(5))?;
                if tx.receiver_count() == 0 {
                    return Ok(());
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Chat, Role};

    /// A client saves through a kernel served on another thread, sees the event, reads the chat
    /// back; a second kernel for the same folder is refused; shutdown stops the first.
    #[test]
    fn over_iceoryx2() -> Result<()> {
        // SAFETY: test-local; every test sets the same value before the DB is first opened.
        let d = std::env::temp_dir().join(format!("kojiro-test-{}", std::process::id()));
        std::fs::create_dir_all(&d)?;
        std::fs::write(d.join("settings.json"), r#"{"embed": {"enabled": false}}"#)?; // no embedder calls
        unsafe { std::env::set_var("KOJIRO_DIR", &d) };
        let kernel = std::thread::spawn(run);
        let deadline = Instant::now() + Duration::from_secs(5);
        let c = loop {
            match Client::open().and_then(|c| c.call(&Req::Status).map(|_| c)) {
                Ok(c) => break c,
                Err(e) if Instant::now() > deadline => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        run()?; // a second kernel returns at once; the first keeps serving
        assert!(matches!(c.call(&Req::Status)?, Resp::Status(_)));

        let (tx, mut events) = broadcast::channel(16);
        Client::events(tx)?;
        let mut chat = Chat::new();
        chat.push(None, Role::User, "over shared memory".into(), vec![], None);
        assert!(matches!(c.call(&Req::Save(chat.clone()))?, Resp::Ok));
        let ev = loop {
            match events.try_recv() {
                Ok(ev) => break ev,
                Err(_) if Instant::now() > deadline => panic!("no event"),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        assert!(matches!(ev, Event::Changed(id) if id == chat.id));
        assert!(matches!(c.call(&Req::Get(chat.id))?, Resp::Chat(Some(got)) if got == chat));

        c.call(&Req::Delete(chat.id))?;
        assert!(matches!(c.call(&Req::Shutdown)?, Resp::Ok));
        kernel.join().unwrap()?;
        assert!(c.call(&Req::Status).is_err());
        Ok(())
    }
}
