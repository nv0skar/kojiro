//! Chats in a local Turso database. Messages are append-only rows; a chat row carries the head.

use anyhow::Result;
use tokio::sync::OnceCell;
use turso::{Builder, Connection, Database};
use uuid::Uuid;

use crate::store::{Chat, Msg, Role, dir};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS chats (id TEXT PRIMARY KEY, title TEXT NOT NULL, folder TEXT, updated INTEGER NOT NULL, head TEXT);
CREATE TABLE IF NOT EXISTS msgs (
    id TEXT PRIMARY KEY, chat TEXT NOT NULL, parent TEXT, role TEXT NOT NULL, text TEXT NOT NULL,
    files TEXT NOT NULL, reply_to TEXT, created INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS msgs_chat ON msgs (chat, created);";

enum Db {
    Local(#[allow(dead_code)] Database),
    Synced(turso::sync::Database),
}

static DB: OnceCell<(Db, Connection)> = OnceCell::const_new();

async fn migrate(c: &Connection) -> Result<()> {
    c.execute_batch(SCHEMA).await?;
    // v2: pinned chats. Fails harmlessly when the column already exists.
    c.execute("ALTER TABLE chats ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0", ()).await.ok();
    Ok(())
}

/// Local file by default; with `Settings.sync`, an embedded replica of a Turso Cloud database
/// (its own file, so turning sync off falls back to the untouched local db).
async fn conn() -> Result<&'static Connection> {
    let (_, c) = DB
        .get_or_try_init(|| async {
            let local = dir().join("kojiro.db");
            let Some(cfg) = crate::store::Settings::load().sync.filter(|s| !s.url.is_empty()) else {
                let db = Builder::new_local(&local.to_string_lossy()).build().await?;
                let c = db.connect()?;
                migrate(&c).await?;
                return anyhow::Ok((Db::Local(db), c));
            };
            let path = dir().join("kojiro-sync.db");
            let fresh = !path.exists();
            let db = turso::sync::Builder::new_remote(&path.to_string_lossy())
                .with_remote_url(cfg.url)
                .with_auth_token(cfg.token)
                .with_client_name("kojiro")
                .bootstrap_if_empty(true)
                .build()
                .await?;
            let c = db.connect().await?;
            migrate(&c).await?;
            let db = Db::Synced(db);
            if fresh && local.exists() {
                // First sync on this device: carry the local chats over (ids are stable, so
                // replicas from other devices merge instead of duplicating).
                let src = Builder::new_local(&local.to_string_lossy()).build().await?.connect()?;
                for chat in read(&src).await? {
                    write(&c, chat).await?;
                }
            }
            anyhow::Ok((db, c))
        })
        .await?;
    Ok(c)
}

/// Push local writes, then pull remote ones. Ok(true) when remote changes arrived.
/// No-op without sync configured.
pub async fn sync() -> Result<bool> {
    conn().await?;
    let Some((Db::Synced(db), _)) = DB.get() else { return Ok(false) };
    db.push().await?;
    Ok(db.pull().await?)
}

pub fn synced() -> bool {
    matches!(DB.get(), Some((Db::Synced(_), _)))
}

fn id(s: Option<String>) -> Option<Uuid> { s.and_then(|s| s.parse().ok()) }
fn sid(u: Option<Uuid>) -> Option<String> { u.map(|u| u.to_string()) }

pub async fn load() -> Result<Vec<Chat>> {
    read(conn().await?).await
}

async fn read(c: &Connection) -> Result<Vec<Chat>> {
    let mut chats = Vec::new();
    let mut rows = c.query("SELECT id, title, folder, updated, head, pinned FROM chats ORDER BY updated DESC", ()).await?;
    while let Some(r) = rows.next().await? {
        chats.push(Chat {
            id: r.get::<String>(0)?.parse()?,
            title: r.get(1)?,
            folder: r.get(2)?,
            updated: r.get::<i64>(3)? as u64,
            head: id(r.get(4)?),
            pinned: r.get::<i64>(5)? != 0,
            msgs: Vec::new(),
        });
    }
    let mut rows = c.query("SELECT chat, id, parent, role, text, files, reply_to, created FROM msgs ORDER BY created", ()).await?;
    while let Some(r) = rows.next().await? {
        let chat: Uuid = r.get::<String>(0)?.parse()?;
        let Some(ch) = chats.iter_mut().find(|c| c.id == chat) else { continue };
        ch.msgs.push(Msg {
            id: r.get::<String>(1)?.parse()?,
            parent: id(r.get(2)?),
            role: if r.get::<String>(3)? == "user" { Role::User } else { Role::Assistant },
            text: r.get(4)?,
            files: serde_json::from_str(&r.get::<String>(5)?).unwrap_or_default(),
            reply_to: id(r.get(6)?),
            created: r.get::<i64>(7)? as u64,
        });
    }
    Ok(chats)
}

pub async fn save(chat: Chat) -> Result<()> {
    write(conn().await?, chat).await?;
    if let Some((Db::Synced(db), _)) = DB.get() {
        db.push().await?;
    }
    Ok(())
}

async fn write(c: &Connection, chat: Chat) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO chats (id, title, folder, updated, head, pinned) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (chat.id.to_string(), chat.title, chat.folder, chat.updated as i64, sid(chat.head), chat.pinned as i64),
    )
    .await?;
    for m in chat.msgs {
        c.execute(
            "INSERT OR IGNORE INTO msgs (id, chat, parent, role, text, files, reply_to, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            (
                m.id.to_string(),
                chat.id.to_string(),
                sid(m.parent),
                if m.role == Role::User { "user" } else { "assistant" },
                m.text,
                serde_json::to_string(&m.files)?,
                sid(m.reply_to),
                m.created as i64,
            ),
        )
        .await?;
    }
    Ok(())
}

pub async fn delete(chat: Uuid) -> Result<()> {
    let c = conn().await?;
    c.execute("DELETE FROM msgs WHERE chat = ?1", [chat.to_string()]).await?;
    c.execute("DELETE FROM chats WHERE id = ?1", [chat.to_string()]).await?;
    if let Some((Db::Synced(db), _)) = DB.get() {
        db.push().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn roundtrip() -> anyhow::Result<()> {
        // SAFETY: test-local; set before the DB is first opened in this process.
        unsafe { std::env::set_var("KOJIRO_DIR", std::env::temp_dir().join(format!("kojiro-test-{}", std::process::id()))) };
        let mut c = crate::store::Chat::new();
        let u = c.push(None, crate::store::Role::User, "hi $x^2$".into(), vec![], None);
        c.push(Some(u), crate::store::Role::Assistant, "hello".into(), vec![], Some(u));
        super::save(c.clone()).await?;
        let got = super::load().await?.into_iter().find(|x| x.id == c.id).unwrap();
        assert_eq!(got.thread().len(), 2);
        assert_eq!(got.head, c.head);
        super::delete(c.id).await?;
        assert!(super::load().await?.iter().all(|x| x.id != c.id));
        Ok(())
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "seeds a demo chat for screenshots"]
async fn seed_demo() -> anyhow::Result<()> {
    use crate::store::{Chat, Role};
    let mut c = Chat::new();
    c.title = "Galois groups of cyclotomic fields".into();
    let u = c.push(None, Role::User, "Why is $[\\mathbb{Q}(\\zeta_n):\\mathbb{Q}] = \\varphi(n)$?".into(), vec![], None);
    let a = c.push(Some(u), Role::Assistant, "Because the $n$-th cyclotomic polynomial $\\Phi_n$ is **irreducible** over $\\mathbb{Q}$, so it is the minimal polynomial of $\\zeta_n$:\n\n$$[\\mathbb{Q}(\\zeta_n):\\mathbb{Q}] = \\deg \\Phi_n = \\varphi(n)$$\n\n- Its roots are the primitive $n$-th roots of unity.\n- There are exactly $\\varphi(n)$ of them.\n\n```rust\nfn phi(n: u64) -> u64 { (1..=n).filter(|k| gcd(*k, n) == 1).count() as u64 }\n```".into(), vec![], None);
    c.push(Some(a), Role::User, "And the Galois group?".into(), vec![], Some(a));
    let b = c.head;
    c.push(b, Role::Assistant, "$\\mathrm{Gal}(\\mathbb{Q}(\\zeta_n)/\\mathbb{Q}) \\cong (\\mathbb{Z}/n\\mathbb{Z})^\\times$, via $\\sigma_k(\\zeta_n) = \\zeta_n^k$.".into(), vec![], None);
    save(c).await
}

#[cfg(test)]
#[tokio::test]
#[ignore = "adds a branch to the demo chat"]
async fn seed_branch() -> anyhow::Result<()> {
    use crate::store::Role;
    let mut c = load().await?.into_iter().find(|c| c.title == "Galois groups of cyclotomic fields").expect("demo");
    let first = c.thread()[0].id;
    let a = c.push(Some(first), Role::Assistant, "Short answer: $\\Phi_n$ is irreducible (Gauss for prime $n$, Dedekind in general).".into(), vec![], None);
    c.push(Some(a), Role::User, "Prove it for prime $p$.".into(), vec![], None);
    save(c).await
}

#[cfg(test)]
#[tokio::test]
#[ignore = "imports ~/ai/knowledge/chats into the current HOME's db"]
async fn seed_archive() -> anyhow::Result<()> {
    let src = std::path::PathBuf::from(std::env::var("KOJIRO_ARCHIVE")?);
    let t = std::time::Instant::now();
    let chats = crate::io::import(&[src])?;
    let n = chats.len();
    for c in chats {
        save(c).await?;
    }
    println!("saved {n} chats in {:?}; reload {} in {:?}", t.elapsed(), load().await?.len(), t.elapsed());
    Ok(())
}

#[cfg(test)]
#[tokio::test]
#[ignore = "seeds a preview demo chat"]
async fn seed_preview() -> anyhow::Result<()> {
    use crate::store::{Chat, Role};
    let mut c = Chat::new();
    c.title = "Preview demo".into();
    c.pinned = true;
    let u = c.push(None, Role::User, "Draw the kojiro architecture".into(), vec![], None);
    c.push(Some(u), Role::Assistant, "```mermaid\nflowchart LR\n  UI[gpui UI] --> ACP[ACP client]\n  UI --> OAI[OpenAI client]\n  ACP --> Agent((agent))\n  OAI --> MCP[MCP hub]\n  UI --> DB[(Turso)]\n```\n\nAnd a widget:\n\n```html\n<button onclick=\"this.textContent=++window.n||(window.n=1)\" style=\"font:20px -apple-system;padding:12px 20px;border-radius:12px\">Click me</button>\n```".into(), vec![], None);
    save(c).await
}
