//! Validated fixture ingestion and transactional local SQLite snapshots.
pub mod board_file;
pub mod board_http;
pub mod development_store;
pub mod directory_file;
pub mod evidence_store;
pub mod github;
pub mod handoff_store;
pub mod knowledge;
pub mod knowledge_store;
pub mod ledger_export;
pub mod mcp;
pub mod publication_journal;
pub mod registry;
pub mod remind_me;
mod sqlite_guard;
pub mod sync;
use portfolio_app::PortfolioStore;
use portfolio_domain::*;
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use std::path::{Component, Path};
pub fn read_fixture(path: &Path) -> Result<Portfolio> {
    let p: Portfolio = serde_json::from_slice(&std::fs::read(path)?)?;
    p.validate()?;
    let base = path
        .parent()
        .ok_or("fixture needs a parent")?
        .canonicalize()?;
    for e in &p.evidence {
        let rel = Path::new(&e.artifact);
        if rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err("invalid artifact path".into());
        }
        let artifact = base.join(rel).canonicalize()?;
        if !artifact.starts_with(&base) {
            return Err("artifact escapes fixture root".into());
        }
        let bytes = std::fs::read(artifact)?;
        if format!("{:x}", Sha256::digest(&bytes)) != e.sha256 {
            return Err("artifact digest mismatch".into());
        }
        if e.path.ends_with(".docx") {
            use std::io::Read;
            let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes))?;
            let mut xml = String::new();
            archive
                .by_name("word/document.xml")?
                .take(16 * 1024 * 1024)
                .read_to_string(&mut xml)?;
            let document = roxmltree::Document::parse(&xml)?;
            let content = document
                .descendants()
                .filter(|n| {
                    n.has_tag_name((
                        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
                        "p",
                    ))
                })
                .map(|p| {
                    p.descendants()
                        .filter(|n| {
                            n.has_tag_name((
                                "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
                                "t",
                            ))
                        })
                        .filter_map(|n| n.text())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            if content != e.content {
                return Err("DOCX evidence text mismatch".into());
            }
        } else if std::str::from_utf8(&bytes)? != e.content {
            return Err("evidence text mismatch".into());
        }
    }
    Ok(p)
}
pub struct SqliteStore {
    connection: Connection,
}
impl SqliteStore {
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let connection =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != 1 {
            return Err("unsupported database schema".into());
        }
        Ok(Self { connection })
    }
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > 1 {
            return Err("database schema is newer than this application".into());
        }
        // Check compatibility before any persistent connection setup.
        connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL;")?;
        if version == 0 {
            connection.execute_batch("BEGIN IMMEDIATE; CREATE TABLE snapshots(id INTEGER PRIMARY KEY, digest TEXT NOT NULL UNIQUE, payload TEXT NOT NULL); PRAGMA user_version=1; COMMIT;")?;
        }
        Ok(Self { connection })
    }
}
impl PortfolioStore for SqliteStore {
    fn ingest(&mut self, p: &Portfolio) -> Result<bool> {
        p.validate()?;
        let payload = serde_json::to_string(p)?;
        let digest = format!("{:x}", Sha256::digest(payload.as_bytes()));
        let tx = self.connection.transaction()?;
        let inserted = tx.execute(
            "INSERT INTO snapshots(digest,payload) VALUES(?1,?2) ON CONFLICT(digest) DO NOTHING",
            params![digest, payload],
        )?;
        tx.commit()?;
        Ok(inserted == 1)
    }
    fn load(&self) -> Result<Portfolio> {
        let (digest, payload): (String, String) = self.connection.query_row(
            "SELECT digest,payload FROM snapshots ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if format!("{:x}", Sha256::digest(payload.as_bytes())) != digest {
            return Err("snapshot integrity failure".into());
        }
        let p: Portfolio = serde_json::from_str(&payload)?;
        p.validate()?;
        Ok(p)
    }
}
