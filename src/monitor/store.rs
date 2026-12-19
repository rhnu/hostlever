//! One writer per sampling loop and one bounded, independent WAL reader.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, params};
use tokio::sync::Mutex;

use super::history::{self, HOUR, MINUTE, RAW};
use super::{Incident, MonitorConfig, Snapshot, events};

pub(super) struct Writer {
    db: Connection,
    config: MonitorConfig,
    previous: Option<i64>,
    previous_oom: Option<f64>,
    next_cleanup: i64,
}

#[derive(Clone)]
pub(super) struct Reader {
    db: Arc<Mutex<Connection>>,
    config: Arc<MonitorConfig>,
}

pub(super) fn open(dir: &Path, config: &MonitorConfig) -> Result<(Writer, Reader)> {
    let path = dir.join("monitor.sqlite3");
    let mut db = Connection::open(&path).with_context(|| format!("open {}", path.display()))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA cache_size=-1024;
         PRAGMA wal_autocheckpoint=256;",
    )?;
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(version <= 1, "unsupported monitoring schema {version}");
    let tx = db.transaction()?;
    if version == 0 {
        tx.execute_batch(
            "CREATE TABLE sources (
                 id INTEGER PRIMARY KEY, container TEXT NOT NULL UNIQUE, name TEXT NOT NULL
             );
             INSERT INTO sources VALUES (0, '', '');
             CREATE TABLE samples (
                 tier INTEGER NOT NULL, at INTEGER NOT NULL, source INTEGER NOT NULL,
                 data TEXT NOT NULL, PRIMARY KEY(tier, at, source)
             ) WITHOUT ROWID;
             CREATE INDEX series ON samples(source, tier, at);
             CREATE TABLE incidents (
                 id INTEGER PRIMARY KEY,
                 kind TEXT NOT NULL, container TEXT NOT NULL, name TEXT NOT NULL,
                 started_at INTEGER NOT NULL, ended_at INTEGER, peak REAL,
                 peak_at INTEGER NOT NULL
             );
             CREATE UNIQUE INDEX active ON incidents(kind, container) WHERE ended_at IS NULL;
             CREATE INDEX expiry ON incidents(ended_at);
             PRAGMA user_version=1;",
        )?;
    }
    // Every commit closes the previous buckets and inserts the next sample
    // atomically. The latest raw timestamp is also the restart cursor.
    let previous: Option<i64> =
        tx.query_row("SELECT MAX(at) FROM samples WHERE tier=0", [], |row| {
            row.get(0)
        })?;
    if let Some(last) = previous {
        events::interrupt(&tx, last)?;
    }
    tx.commit()?;
    let read = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    read.pragma_update(None, "cache_size", -512)?;
    Ok((
        Writer {
            db,
            config: config.clone(),
            previous,
            previous_oom: None,
            next_cleanup: 0,
        },
        Reader {
            db: Arc::new(Mutex::new(read)),
            config: Arc::new(config.clone()),
        },
    ))
}

impl Writer {
    pub(super) fn write(
        &mut self,
        at: i64,
        frame: &Snapshot,
        mut incidents: Vec<Incident>,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        if let Some(last) = self.previous {
            for tier in [MINUTE, HOUR] {
                if last / tier < at / tier {
                    history::roll_up(&tx, last / tier * tier, tier)?;
                }
            }
            if at - last > 2 * i64::from(self.config.interval_seconds) + 1 || at < last {
                events::interrupt(&tx, last)?;
            }
        }
        history::insert(&tx, at, frame)?;
        let oom = frame.host.get("oom_kill").copied();
        if let Some(count) = events::oom_delta(self.previous_oom, oom) {
            incidents.push(Incident {
                at,
                kind: "oom_kill".into(),
                container: String::new(),
                name: String::new(),
                value: Some(count),
            });
        }
        events::record(&tx, at, frame, incidents)?;
        let mut next_cleanup = self.next_cleanup;
        if at >= next_cleanup {
            let backlog = cleanup(&tx, at, &self.config)?;
            next_cleanup = if backlog { at } else { at + HOUR };
        }
        tx.commit().context("commit monitoring sample")?;
        self.previous = Some(at);
        if oom.is_some() {
            self.previous_oom = oom;
        }
        self.next_cleanup = next_cleanup;
        Ok(())
    }
}

impl Reader {
    pub(super) async fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Connection, &MonitorConfig) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // Wait outside the blocking pool even if several tabs request long ranges.
        let mut db = Arc::clone(&self.db).lock_owned().await;
        let config = Arc::clone(&self.config);
        tokio::task::spawn_blocking(move || {
            let tx = db.transaction()?;
            let result = query(&tx, &config)?;
            tx.commit()?;
            Ok(result)
        })
        .await
        .context("join monitoring query")?
    }
}

pub(super) fn cutoff(at: i64, days: u32) -> i64 {
    at - i64::from(days) * 86_400
}

fn cleanup(db: &Connection, at: i64, config: &MonitorConfig) -> Result<bool> {
    // Limit work per transaction even after a large retention reduction.
    const BATCH: i64 = 2048;
    let mut more = false;
    for (tier, days) in [
        (RAW, config.raw_retention_days),
        (MINUTE, config.minute_retention_days),
        (HOUR, config.hour_retention_days),
    ] {
        if days == 0 {
            continue;
        }
        let deleted = db.execute(
            "DELETE FROM samples WHERE (tier,at,source) IN (
                 SELECT tier,at,source FROM samples WHERE tier=?1 AND at<?2 ORDER BY at LIMIT ?3
             )",
            params![tier, cutoff(at, days) - tier, BATCH],
        )?;
        more |= deleted == BATCH as usize;
    }
    if config.event_retention_days != 0 {
        let deleted = db.execute(
            "DELETE FROM incidents WHERE id IN (
                 SELECT id FROM incidents WHERE ended_at<?1 ORDER BY ended_at LIMIT ?2
             )",
            params![cutoff(at, config.event_retention_days), BATCH],
        )?;
        more |= deleted == BATCH as usize;
    }
    if !more {
        db.execute(
            "DELETE FROM sources WHERE id<>0 AND NOT EXISTS (
                        SELECT 1 FROM samples WHERE source=sources.id
                    )",
            [],
        )?;
    }
    Ok(more)
}
