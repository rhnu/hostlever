use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::Metrics;
use super::client::Client;

#[derive(Deserialize)]
pub(super) struct Stats {
    cpu_stats: Option<Cpu>,
    memory_stats: Option<Memory>,
    networks: Option<HashMap<String, Network>>,
}

#[derive(Deserialize)]
pub(super) struct Cpu {
    cpu_usage: Usage,
    system_cpu_usage: Option<u64>,
    online_cpus: Option<u32>,
}

#[derive(Deserialize)]
struct Usage {
    total_usage: u64,
    percpu_usage: Option<Vec<serde::de::IgnoredAny>>,
}

#[derive(Deserialize)]
struct Memory {
    usage: Option<u64>,
    limit: Option<u64>,
    #[serde(default)]
    stats: MemoryStats,
}

#[derive(Default, Deserialize)]
struct MemoryStats {
    total_inactive_file: Option<u64>,
    inactive_file: Option<u64>,
    total_swap: Option<u64>,
    swap: Option<u64>,
}

#[derive(Deserialize)]
struct Network {
    rx_bytes: u64,
    tx_bytes: u64,
}

impl Stats {
    pub(super) async fn read(client: &mut Client<'_>, api: u16, id: &str) -> Result<Self> {
        let path = format!("/v1.{api}/containers/{id}/stats?stream=false&one-shot=true");
        let body = client.get(&path, 256 * 1024).await?;
        let stats: Self = serde_json::from_slice(&body).context("decode Docker stats")?;
        // Docker can return HTTP 200 with an empty record during a restart.
        ensure!(
            stats
                .cpu_stats
                .as_ref()
                .is_some_and(|c| c.system_cpu_usage.is_some())
                || stats
                    .memory_stats
                    .as_ref()
                    .is_some_and(|m| m.usage.is_some()),
            "Docker returned empty container stats"
        );
        Ok(stats)
    }

    pub(super) fn record(self, metrics: &mut Metrics, previous: Option<&Cpu>) -> Option<Cpu> {
        if let (Some(cpu), Some(previous)) = (&self.cpu_stats, previous)
            && let Some(percent) = cpu.percent(previous)
        {
            metrics.insert("cpu_pct".into(), percent);
        }
        if let Some(memory) = self.memory_stats {
            memory.record(metrics);
        }
        if let Some(networks) = self.networks.filter(|networks| !networks.is_empty()) {
            metrics.insert(
                "net_rx_bytes".into(),
                networks.values().map(|n| n.rx_bytes as f64).sum(),
            );
            metrics.insert(
                "net_tx_bytes".into(),
                networks.values().map(|n| n.tx_bytes as f64).sum(),
            );
        }
        self.cpu_stats
    }
}

impl Cpu {
    fn cores(&self) -> Option<u32> {
        self.online_cpus.or_else(|| {
            self.cpu_usage
                .percpu_usage
                .as_ref()
                .map(|cores| cores.len() as u32)
        })
    }

    // One-shot stats lack a previous CPU sample. Use two reads from this
    // container only, preserving values above 100% on multi-core workloads.
    fn percent(&self, previous: &Cpu) -> Option<f64> {
        let usage = self
            .cpu_usage
            .total_usage
            .checked_sub(previous.cpu_usage.total_usage)?;
        let elapsed = self
            .system_cpu_usage?
            .checked_sub(previous.system_cpu_usage?)?;
        let cpus = self.cores()?;
        (elapsed > 0 && cpus > 0 && previous.cores() == Some(cpus))
            .then(|| usage as f64 * 100.0 * f64::from(cpus) / elapsed as f64)
    }
}

impl Memory {
    fn record(&self, metrics: &mut Metrics) {
        if let Some(swap) = self.stats.total_swap.or(self.stats.swap) {
            metrics.insert("swap_used".into(), swap as f64);
        }
        let Some(usage) = self.usage else { return };
        // Match docker stats: cgroup v1 reports total_inactive_file, v2 inactive_file.
        let cache = self
            .stats
            .total_inactive_file
            .or(self.stats.inactive_file)
            .filter(|&cache| cache < usage)
            .unwrap_or(0);
        let used = (usage - cache) as f64;
        metrics.insert("memory_used".into(), used);
        if let Some(limit) = self.limit.filter(|&n| n > 0) {
            metrics.insert("memory_limit".into(), limit as f64);
            metrics.insert("memory_pct".into(), 100.0 * used / limit as f64);
        }
    }
}
