//! Write one compact row per source and time. Summarize a closed minute or
//! hour just once, without rewriting a growing aggregate on every tick.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Metrics, MonitorConfig, Snapshot, now, store::cutoff};

pub(super) const RAW: i64 = 0;
pub(super) const MINUTE: i64 = 60;
pub(super) const HOUR: i64 = 3600;

// These positions are part of the SQLite format. Append new metrics only.
// Missing values remain null and never contribute to the denominator.
const HOST: &[&str] = &[
    "cpu_pct",
    "iowait_pct",
    "load1",
    "load5",
    "load15",
    "cores",
    "memory_total",
    "memory_available",
    "memory_used",
    "memory_cached",
    "memory_pct",
    "swap_total",
    "swap_used",
    "swap_pct",
    "swap_in_bps",
    "swap_out_bps",
    "disk_total",
    "disk_used",
    "disk_pct",
    "disk_read_bps",
    "disk_write_bps",
    "net_rx_bytes",
    "net_tx_bytes",
    "net_rx_bps",
    "net_tx_bps",
    "memory_pressure_pct",
    "io_pressure_pct",
    "oom_kill",
];
const CONTAINER: &[&str] = &[
    "running_pct",
    "cpu_pct",
    "memory_used",
    "memory_limit",
    "memory_pct",
    "swap_used",
    "net_rx_bytes",
    "net_tx_bytes",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesQuery {
    pub from: i64,
    pub to: i64,
    pub metric: String,
    #[serde(default)]
    pub container: String,
}

impl SeriesQuery {
    fn position(&self) -> Option<usize> {
        let keys = if self.container.is_empty() {
            HOST
        } else {
            CONTAINER
        };
        keys.iter().position(|key| *key == self.metric)
    }

    pub fn valid_metric(&self) -> bool {
        self.position().is_some() && self.container.len() <= 64
    }
}

#[derive(Serialize)]
pub struct History {
    step: i64,
    points: Vec<Point>,
    containers: Vec<Source>,
}

#[derive(Serialize)]
struct Source {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct Point {
    at: i64,
    min: f64,
    max: f64,
    avg: f64,
}

/// Compact on-disk tuple: minimum, maximum, sum, number of valid samples.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Stats(f64, f64, f64, u32);

impl Stats {
    pub(super) fn single(value: f64) -> Self {
        Self(value, value, value, 1)
    }

    pub(super) fn merge(&mut self, Self(min, max, sum, count): Self) {
        self.0 = self.0.min(min);
        self.1 = self.1.max(max);
        self.2 += sum;
        self.3 += count;
    }

    fn point(self, at: i64) -> Point {
        let Self(min, max, sum, count) = self;
        Point {
            at,
            min,
            max,
            avg: sum / f64::from(count),
        }
    }
}

fn raw_values(keys: &[&str], metrics: &Metrics) -> Result<String> {
    // SQLite returns NULL for missing array positions. A stopped container
    // needs only the first slot, with no empty CPU or memory fields.
    let mut values: Vec<_> = keys.iter().map(|&key| metrics.get(key)).collect();
    while values.last() == Some(&None) {
        values.pop();
    }
    Ok(serde_json::to_string(&values)?)
}

pub(super) fn insert(db: &Connection, at: i64, frame: &Snapshot) -> Result<()> {
    let mut insert = db
        .prepare_cached("INSERT OR REPLACE INTO samples(tier,at,source,data) VALUES(0,?1,?2,?3)")?;
    insert.execute(params![at, 0, raw_values(HOST, &frame.host)?])?;
    let mut register = db.prepare_cached(
        "INSERT INTO sources(container,name) VALUES(?1,?2)
         ON CONFLICT(container) DO UPDATE SET name=excluded.name WHERE name<>excluded.name",
    )?;
    let mut lookup = db.prepare_cached("SELECT id FROM sources WHERE container=?1")?;
    for container in &frame.containers {
        register.execute(params![container.id, container.name])?;
        let source: i64 = lookup.query_row([&container.id], |row| row.get(0))?;
        insert.execute(params![
            at,
            source,
            raw_values(CONTAINER, &container.metrics)?
        ])?;
    }
    Ok(())
}

pub(super) fn roll_up(db: &Connection, at: i64, tier: i64) -> Result<()> {
    let input = if tier == MINUTE { RAW } else { MINUTE };
    let mut sources = BTreeMap::<i64, Vec<Option<Stats>>>::new();
    let mut rows =
        db.prepare_cached("SELECT source,data FROM samples WHERE tier=?1 AND at>=?2 AND at<?3")?;
    let mut rows = rows.query(params![input, at, at + tier])?;
    while let Some(row) = rows.next()? {
        let source = row.get(0)?;
        let json = row.get_ref(1)?.as_str()?;
        let values: Vec<Option<Stats>> = if input == RAW {
            serde_json::from_str::<Vec<Option<f64>>>(json)?
                .into_iter()
                .map(|value| value.map(Stats::single))
                .collect()
        } else {
            serde_json::from_str(json)?
        };
        let totals = sources.entry(source).or_default();
        if totals.len() < values.len() {
            totals.resize(values.len(), None);
        }
        for (slot, value) in totals.iter_mut().zip(values) {
            if let Some(stat) = value {
                if let Some(current) = slot {
                    current.merge(stat);
                } else {
                    *slot = Some(stat);
                }
            }
        }
    }
    let mut insert = db.prepare_cached(
        "INSERT OR REPLACE INTO samples(tier,at,source,data) VALUES(?1,?2,?3,?4)",
    )?;
    for (source, stats) in sources {
        insert.execute(params![tier, at, source, serde_json::to_string(&stats)?])?;
    }
    Ok(())
}

fn resolution(config: &MonitorConfig, from: i64, to: i64, now: i64) -> (i64, i64) {
    let span = to - from;
    let tier = if from < cutoff(now, config.minute_retention_days) || span > 7 * 86400 {
        HOUR
    } else if from < cutoff(now, config.raw_retention_days) || span > 2 * HOUR {
        MINUTE
    } else {
        RAW
    };
    let base = tier.max(1);
    let desired = ((span + 719) / 720).max(i64::from(config.interval_seconds));
    (tier, (desired + base - 1) / base * base)
}

// Each tier stops where its unfinished bucket begins. Read the open hour
// from completed minutes and the open minute from raw rows, even after downtime.
fn ranges(tier: i64, from: i64, to: i64, last: i64) -> Vec<(i64, i64, i64)> {
    let mut ranges = Vec::with_capacity(3);
    let mut start = from / tier.max(1) * tier.max(1);
    for level in [HOUR, MINUTE, RAW] {
        if level > tier || start >= to {
            continue;
        }
        let end = if level == RAW {
            to
        } else {
            (last / level * level).min(to)
        };
        if start < end {
            ranges.push((level, start, end));
            start = end;
        }
    }
    ranges
}

pub(super) fn query(
    db: &Connection,
    config: &MonitorConfig,
    query: SeriesQuery,
) -> Result<History> {
    let SeriesQuery { from, to, .. } = query;
    let position = query.position().context("unknown metric")?;
    let path = format!("$[{position}]");
    let (tier, step) = resolution(config, from, to, now());
    let last: i64 = db
        .query_row(
            "SELECT at FROM samples WHERE tier=0 ORDER BY at DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let source: Option<i64> = db
        .query_row(
            "SELECT id FROM sources WHERE container=?1",
            [&query.container],
            |r| r.get(0),
        )
        .optional()?;
    let mut points = BTreeMap::<i64, Stats>::new();
    let mut containers = BTreeMap::new();
    let mut list = db.prepare_cached(
        "SELECT container,name FROM sources WHERE id<>0 AND EXISTS(
            SELECT 1 FROM samples WHERE source=sources.id AND tier=?1 AND at>=?2 AND at<?3
         )",
    )?;
    let mut statement = db.prepare_cached(
        "SELECT at,json_extract(data,?1) FROM samples
         WHERE source=?2 AND tier=?3 AND at>=?4 AND at<?5 ORDER BY at",
    )?;
    for (level, start, end) in ranges(tier, from, to, last) {
        let mut names = list.query(params![level, start, end])?;
        while let Some(row) = names.next()? {
            containers.insert(row.get::<_, String>(0)?, row.get::<_, String>(1)?);
        }
        let Some(source) = source else { continue };
        let mut rows = statement.query(params![path, source, level, start, end])?;
        while let Some(row) = rows.next()? {
            let at: i64 = row.get(0)?;
            let value = if level == RAW {
                row.get::<_, Option<f64>>(1)?.map(Stats::single)
            } else {
                row.get::<_, Option<String>>(1)?
                    .as_deref()
                    .map(serde_json::from_str::<Stats>)
                    .transpose()?
            };
            if let Some(stats) = value {
                points
                    .entry(at / step * step)
                    .and_modify(|v| v.merge(stats))
                    .or_insert(stats);
            }
        }
    }
    Ok(History {
        step,
        points: points
            .into_iter()
            .map(|(at, stats)| stats.point(at))
            .collect(),
        containers: containers
            .into_iter()
            .map(|(id, name)| Source { id, name })
            .collect(),
    })
}

#[cfg(test)]
mod tests;
