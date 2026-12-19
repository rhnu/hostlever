//! A threshold crossing opens an event, subsequent readings only raise its
//! peak. Docker events and changes of the kernel OOM counter are instantaneous.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;

use super::{Incident, Snapshot};

#[derive(Serialize)]
pub struct Event {
    id: i64,
    kind: String,
    container: String,
    name: String,
    started_at: i64,
    ended_at: Option<i64>,
    peak: Option<f64>,
    peak_at: i64,
}

pub(super) fn oom_delta(previous: Option<f64>, current: Option<f64>) -> Option<f64> {
    let delta = current? - previous?;
    (delta > 0.0).then_some(delta)
}

fn crossings(frame: &Snapshot) -> BTreeMap<(&str, &str), (&str, f64)> {
    let mut over = BTreeMap::new();
    for (key, limit) in [
        ("cpu_pct", 90.0),
        ("memory_pct", 90.0),
        ("disk_pct", 90.0),
        ("swap_pct", 90.0),
        ("memory_pressure_pct", 20.0),
        ("io_pressure_pct", 20.0),
        ("iowait_pct", 20.0),
        (
            "load1",
            frame.host.get("cores").copied().unwrap_or(f64::INFINITY),
        ),
    ] {
        if let Some(&value) = frame.host.get(key)
            && value >= limit
        {
            over.insert((key, ""), ("", value));
        }
    }
    for container in &frame.containers {
        if let Some(&value) = container.metrics.get("memory_pct")
            && value >= 90.0
        {
            over.insert(
                ("memory_pct", container.id.as_str()),
                (container.name.as_str(), value),
            );
        }
    }
    over
}

pub(super) fn interrupt(db: &Connection, last: i64) -> Result<()> {
    db.execute(
        "UPDATE incidents SET ended_at=MAX(started_at,?1) WHERE ended_at IS NULL",
        [last],
    )?;
    Ok(())
}

pub(super) fn record(
    db: &Connection,
    at: i64,
    frame: &Snapshot,
    incidents: Vec<Incident>,
) -> Result<()> {
    let mut over = crossings(frame);
    let mut statement = db
        .prepare_cached("SELECT id, kind, container, peak FROM incidents WHERE ended_at IS NULL")?;
    let active = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, f64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, kind, container, peak) in &active {
        match over.remove(&(kind.as_str(), container.as_str())) {
            Some((_, value)) if value > *peak => {
                db.execute(
                    "UPDATE incidents SET peak=?2, peak_at=?3 WHERE id=?1",
                    params![id, value, at],
                )?;
            }
            None => {
                db.execute(
                    "UPDATE incidents SET ended_at=?2 WHERE id=?1",
                    params![id, at],
                )?;
            }
            _ => {}
        }
    }
    let mut insert = db.prepare_cached(
        "INSERT INTO incidents(kind,container,name,started_at,ended_at,peak,peak_at)
         VALUES(?1,?2,?3,?4,?5,?6,?4)",
    )?;
    for ((kind, container), (name, value)) in over {
        insert.execute(params![kind, container, name, at, None::<i64>, value])?;
    }
    for event in incidents {
        insert.execute(params![
            event.kind,
            event.container,
            event.name,
            event.at,
            event.at,
            event.value
        ])?;
    }
    Ok(())
}

pub(super) fn list(db: &Connection, from: i64, to: i64, before: Option<i64>) -> Result<Vec<Event>> {
    let mut select = db.prepare_cached(
        "SELECT id,kind,container,name,started_at,ended_at,peak,peak_at
         FROM incidents WHERE id<?1 AND started_at<?3 AND (ended_at IS NULL OR ended_at>=?2)
         ORDER BY id DESC LIMIT 50",
    )?;
    Ok(select
        .query_map(params![before.unwrap_or(i64::MAX), from, to], |row| {
            Ok(Event {
                id: row.get(0)?,
                kind: row.get(1)?,
                container: row.get(2)?,
                name: row.get(3)?,
                started_at: row.get(4)?,
                ended_at: row.get(5)?,
                peak: row.get(6)?,
                peak_at: row.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests;
