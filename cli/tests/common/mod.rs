//! Shared by the end-to-end tests: a scratch data folder and HOME (their own kernel, never the
//! real one) and a stub OpenAI-compatible server that always answers "pong".
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Answers every chat completion with a two-chunk stream; anything else (embeddings) is a 404.
pub async fn stub() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let mut buf = vec![0; 1 << 16];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.starts_with("POST") && req.contains("/chat/completions") {
                    let chunk = |t: &str| format!("data: {}\n\n", json!({"choices": [{"index": 0, "delta": {"content": t}}]}));
                    let body = format!("{}{}data: [DONE]\n\n", chunk("po"), chunk("ng"));
                    format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                } else {
                    "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".into()
                };
                s.write_all(resp.as_bytes()).await.ok();
            });
        }
    });
    format!("http://{addr}/v1")
}

pub fn settings(dir: &Path, base: &str) {
    let mut v = serde_json::to_value(kojiro_commons::store::Settings::default()).unwrap();
    v["providers"] = json!([{"name": "stub", "kind": "openai", "base": base, "key": "sk-secret", "model": "m", "image_model": null}]);
    v["embed"]["enabled"] = json!(false);
    v["distill"]["enabled"] = json!(false);
    std::fs::write(dir.join("settings.json"), serde_json::to_string(&v).unwrap()).unwrap();
}


/// Output without ANSI colour codes.
fn plain(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            it.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}

pub struct Scratch {
    pub root: PathBuf,
    pub home: PathBuf,
    pub data: PathBuf,
}

impl Scratch {
    pub async fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("kojiro-{name}-{}", std::process::id()));
        let (home, data) = (root.join("home"), root.join("data"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        settings(&data, &stub().await);
        Self { root, home, data }
    }

    pub fn cmd(&self) -> std::process::Command {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_kojiro"));
        c.env("HOME", &self.home).env("KOJIRO_DIR", &self.data).env("NO_COLOR", "1");
        c
    }

    /// Runs `kojiro args…`: (stdout, stderr), failing the test on a non-zero exit.
    pub fn run(&self, args: &[&str]) -> (String, String) {
        let out = self.cmd().args(args).output().unwrap();
        let (o, e) = (plain(&out.stdout), plain(&out.stderr));
        assert!(out.status.success(), "kojiro {args:?} failed:\n{o}\n{e}");
        (o, e)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.cmd().args(["kernel", "stop"]).output().ok();
        std::fs::remove_dir_all(&self.root).ok();
    }
}
