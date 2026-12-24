//! ACP over WebSocket.
//!
//! Framing: one WebSocket text frame = one JSON-RPC message (the stdio transport's lines).
//! - [`connect`]: client side, an ACP transport for [`crate::acp`] (desktop and mobile).
//! - [`bridge`]: server side (`kojiro bridge`): every connection gets its own agent process and the
//!   frames are relayed verbatim to its stdio, so any stdio agent becomes reachable over the
//!   network. Auth: `Authorization: Bearer <token>` or `?token=<token>`.

use std::{net::SocketAddr, path::PathBuf, process::Stdio};

use agent_client_protocol::Lines;
use anyhow::{Context, Result, bail};
use futures::{SinkExt, StreamExt, TryStreamExt};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::Command,
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        handshake::server::{ErrorResponse, Request, Response},
        http::{HeaderValue, StatusCode},
    },
};

type Io<T> = std::io::Result<T>;

/// Open `url` (ws:// or wss://) and expose it as an ACP line transport.
pub async fn connect(
    url: &str,
    token: Option<&str>,
) -> Result<Lines<impl futures::Sink<String, Error = std::io::Error> + Send + 'static, impl futures::Stream<Item = Io<String>> + Send + 'static>> {
    let mut req = url.into_client_request().context("invalid WebSocket URL")?;
    if let Some(t) = token {
        req.headers_mut().insert("Authorization", HeaderValue::from_str(&format!("Bearer {t}"))?);
    }
    let (ws, _) = connect_async(req).await.with_context(|| format!("connecting to {url}"))?;
    let (sink, stream) = ws.split();
    let outgoing = sink.sink_map_err(std::io::Error::other).with(|line: String| async move { Ok::<_, std::io::Error>(Message::text(line)) });
    let incoming = stream.map_err(std::io::Error::other).try_filter_map(|m| async move {
        Ok(match m {
            Message::Text(t) => Some(t.to_string()),
            Message::Binary(b) => String::from_utf8(b.to_vec()).ok(),
            _ => None, // ping/pong/close handled by tungstenite
        })
    });
    Ok(Lines::new(outgoing, incoming))
}

pub struct BridgeConfig {
    pub listen: SocketAddr,
    pub token: Option<String>,
    /// Agent command line, e.g. `claude-agent-acp`.
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub sandbox: bool,
}

/// Serve `config.command` over WebSocket until the process is stopped.
pub async fn bridge(config: BridgeConfig) -> Result<()> {
    if config.token.is_none() && !config.listen.ip().is_loopback() {
        bail!("refusing to expose an agent on {} without --token", config.listen);
    }
    let listener = TcpListener::bind(config.listen).await?;
    let config = std::sync::Arc::new(config);
    eprintln!("kojiro bridge: {} on ws://{}", config.command, config.listen);
    loop {
        let (tcp, peer) = listener.accept().await?;
        let config = config.clone();
        tokio::spawn(async move {
            if let Err(e) = serve(tcp, &config).await {
                eprintln!("[{peer}] {e:#}");
            }
        });
    }
}

fn authorized(req: &Request, token: &str) -> bool {
    let bearer = req.headers().get("authorization").and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer "));
    let query = req.uri().query().into_iter().flat_map(|q| q.split('&')).find_map(|kv| kv.strip_prefix("token="));
    bearer == Some(token) || query == Some(token)
}

async fn serve(tcp: tokio::net::TcpStream, config: &BridgeConfig) -> Result<()> {
    let token = config.token.clone();
    let ws = tokio_tungstenite::accept_hdr_async(tcp, |req: &Request, res: Response| -> std::result::Result<Response, ErrorResponse> {
        match &token {
            Some(t) if !authorized(req, t) => {
                let mut e = ErrorResponse::new(Some("unauthorized".into()));
                *e.status_mut() = StatusCode::UNAUTHORIZED;
                Err(e)
            }
            _ => Ok(res),
        }
    })
    .await?;

    let cwd = config.cwd.clone().unwrap_or_else(|| {
        if config.sandbox { std::env::temp_dir().join("kojiro-agent").join("bridge") } else { dirs::home_dir().unwrap_or_default() }
    });
    std::fs::create_dir_all(&cwd).ok();
    let line = if config.sandbox { crate::acp::sandboxed(&config.command, &cwd).map_err(anyhow::Error::msg)? } else { config.command.clone() };
    let mut child = Command::new("/bin/sh")
        .args(["-c", &format!("exec {line}")])
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("spawning {line}"))?;
    let (mut stdin, stdout) = (child.stdin.take().context("stdin")?, child.stdout.take().context("stdout")?);
    let (mut tx, mut rx) = ws.split();

    let to_agent = async {
        while let Some(m) = rx.next().await {
            match m? {
                Message::Text(t) => {
                    stdin.write_all(t.as_bytes()).await?;
                    stdin.write_all(b"\n").await?;
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        anyhow::Ok(())
    };
    let to_client = async {
        let mut lines = BufReader::new(stdout).lines();
        while let Some(l) = lines.next_line().await? {
            tx.send(Message::text(l)).await?;
        }
        tx.close().await.ok();
        anyhow::Ok(())
    };
    // Whichever side ends first tears the session down; dropping `child` kills the agent.
    tokio::select! { r = to_agent => r?, r = to_client => r? }
    Ok(())
}
