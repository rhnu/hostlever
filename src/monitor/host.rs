//! Sample Linux kernel counters without subprocesses or a per-process scan.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, ensure};

use super::Metrics;

type Pair = [u64; 2];
type Devices = BTreeMap<String, Pair>;

/// Only adjacent samples can produce rates. Keep counters in integer units
/// until after subtraction to preserve small deltas on long-running hosts.
#[derive(Default)]
pub(super) struct Host {
    previous: Option<Counters>,
    failed: BTreeSet<&'static str>,
}

struct Counters {
    at: Instant,
    cpu: Option<Cpu>,
    swap: Option<Pair>,
    disks: Option<Devices>,
    network: Option<Devices>,
}

impl Host {
    pub(super) fn sample(&mut self) -> Result<Metrics> {
        let mut metrics = Metrics::new();
        let at = Instant::now();
        let cpu = self.read("/proc/stat", Cpu::parse);
        if let Some(cpu) = &cpu {
            metrics.insert("cores".into(), cpu.cores as f64);
        }
        self.read("/proc/loadavg", |s| load(s, &mut metrics));
        self.read("/proc/meminfo", |s| memory(s, &mut metrics));
        let swap = self.read("/proc/vmstat", |s| vmstat(s, page_size()?, &mut metrics));
        self.record("/", root_space(&mut metrics));
        let disks = self.read("/proc/diskstats", |s| {
            // Partitions have no entry in /sys/block. Stacked devices such
            // as dm-*, software RAID and loop devices have no device link.
            disk_counters(s, |name| {
                Path::new("/sys/block")
                    .join(name)
                    .join("device")
                    .try_exists()
            })
        });
        let network = self.read("/proc/net/dev", net_counters);
        if let Some(network) = &network {
            for (index, key) in ["net_rx_bytes", "net_tx_bytes"].into_iter().enumerate() {
                let total = network.values().map(|v| v[index] as f64).sum();
                metrics.insert(key.into(), total);
            }
        }
        for (path, key) in [
            ("/proc/pressure/memory", "memory_pressure_pct"),
            ("/proc/pressure/io", "io_pressure_pct"),
        ] {
            if let Some(value) = self.read(path, pressure) {
                metrics.insert(key.into(), value);
            }
        }

        let current = Counters {
            at,
            cpu,
            swap,
            disks,
            network,
        };
        if let Some(previous) = &self.previous {
            current.rates(previous, &mut metrics);
        }
        self.previous = Some(current);
        ensure!(!metrics.is_empty(), "no host metrics available");
        Ok(metrics)
    }

    fn read<T>(&mut self, path: &'static str, parse: impl FnOnce(&str) -> Result<T>) -> Option<T> {
        let result = match fs::read_to_string(path) {
            Ok(data) => parse(&data),
            // PSI is optional and can be disabled at boot.
            Err(e)
                if path.starts_with("/proc/pressure/")
                    && matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::Unsupported
                    ) =>
            {
                return None;
            }
            Err(e) => Err(e.into()),
        };
        self.record(path, result)
    }

    fn record<T>(&mut self, source: &'static str, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => {
                if self.failed.remove(source) {
                    tracing::info!(source, "host metric source recovered");
                }
                Some(value)
            }
            Err(error) => {
                if self.failed.insert(source) {
                    tracing::warn!(source, ?error, "host metric source unavailable");
                }
                None
            }
        }
    }
}

impl Counters {
    fn rates(&self, previous: &Self, metrics: &mut Metrics) {
        if let (Some(cpu), Some(before)) = (&self.cpu, &previous.cpu) {
            cpu.usage(before, metrics);
        }
        let elapsed = self.at.duration_since(previous.at).as_secs_f64();
        if elapsed == 0.0 {
            return;
        }
        for (change, keys, unit) in [
            (
                self.swap.zip(previous.swap).and_then(|(a, b)| delta(a, b)),
                ["swap_in_bps", "swap_out_bps"],
                1.0,
            ),
            // Linux diskstats counts 512-byte sectors regardless of block size.
            (
                device_delta(&self.disks, &previous.disks),
                ["disk_read_bps", "disk_write_bps"],
                512.0,
            ),
            (
                device_delta(&self.network, &previous.network),
                ["net_rx_bps", "net_tx_bps"],
                1.0,
            ),
        ] {
            if let Some(bytes) = change {
                for (key, count) in keys.into_iter().zip(bytes) {
                    metrics.insert(key.into(), count as f64 * unit / elapsed);
                }
            }
        }
    }
}

fn delta(current: Pair, previous: Pair) -> Option<Pair> {
    Some([
        current[0].checked_sub(previous[0])?,
        current[1].checked_sub(previous[1])?,
    ])
}

// Never interpret hotplug or a reset masked by other devices as a traffic spike.
fn device_delta(current: &Option<Devices>, previous: &Option<Devices>) -> Option<Pair> {
    let (current, previous) = (current.as_ref()?, previous.as_ref()?);
    if current.len() != previous.len() {
        return None;
    }
    let mut total = [0_u64; 2];
    for (name, &counters) in current {
        let diff = delta(counters, *previous.get(name)?)?;
        for (sum, value) in total.iter_mut().zip(diff) {
            *sum = sum.checked_add(value)?;
        }
    }
    Some(total)
}

struct Cpu {
    cores: usize,
    ticks: [u64; 8],
}

impl Cpu {
    fn parse(source: &str) -> Result<Self> {
        let mut lines = source.lines();
        let mut fields = lines
            .next()
            .context("missing CPU totals")?
            .split_ascii_whitespace();
        ensure!(fields.next() == Some("cpu"), "expected CPU totals");
        // guest and guest_nice are already included in user and nice.
        let mut ticks = [0; 8];
        for tick in &mut ticks {
            *tick = fields.next().context("missing CPU time")?.parse()?;
        }
        let cores = lines.take_while(|line| line.starts_with("cpu")).count();
        ensure!(cores > 0, "missing per-CPU lines");
        Ok(Self { cores, ticks })
    }

    fn usage(&self, previous: &Self, metrics: &mut Metrics) {
        if self.cores != previous.cores {
            return;
        }
        let mut changes = [0.0; 8];
        for ((now, before), change) in self.ticks.into_iter().zip(previous.ticks).zip(&mut changes)
        {
            // Even iowait can decrease on multicore systems.
            let Some(delta) = now.checked_sub(before) else {
                return;
            };
            *change = delta as f64;
        }
        let total: f64 = changes.iter().sum();
        if total > 0.0 {
            let idle = changes[3];
            let wait = changes[4];
            metrics.insert("cpu_pct".into(), (total - idle - wait) * 100.0 / total);
            metrics.insert("iowait_pct".into(), wait * 100.0 / total);
        }
    }
}

fn load(input: &str, metrics: &mut Metrics) -> Result<()> {
    let mut fields = input.split_ascii_whitespace();
    for key in ["load1", "load5", "load15"] {
        let value: f64 = fields.next().context("missing load average")?.parse()?;
        ensure!(value.is_finite() && value >= 0.0, "invalid load average");
        metrics.insert(key.into(), value);
    }
    Ok(())
}

fn memory(input: &str, metrics: &mut Metrics) -> Result<()> {
    let mut free_swap = None;
    for line in input.lines() {
        let mut fields = line.split_ascii_whitespace();
        let key = match fields.next() {
            Some("MemTotal:") => "memory_total",
            Some("MemAvailable:") => "memory_available",
            Some("Cached:") => "memory_cached",
            Some("SwapTotal:") => "swap_total",
            Some("SwapFree:") => "swap_free",
            _ => continue,
        };
        let kb: u64 = fields.next().context("missing memory size")?.parse()?;
        ensure!(fields.next() == Some("kB"), "unexpected memory unit");
        let bytes = kb as f64 * 1024.0;
        if key == "swap_free" {
            free_swap = Some(bytes);
        } else {
            metrics.insert(key.into(), bytes);
        }
    }
    if let (Some(&total), Some(&available)) =
        (metrics.get("memory_total"), metrics.get("memory_available"))
    {
        ensure!(total > 0.0 && total >= available, "invalid memory counters");
        metrics.insert("memory_used".into(), total - available);
        metrics.insert("memory_pct".into(), (total - available) * 100.0 / total);
    }
    if let (Some(&total), Some(free)) = (metrics.get("swap_total"), free_swap) {
        ensure!(total >= free, "invalid swap counters");
        metrics.insert("swap_used".into(), total - free);
        if total > 0.0 {
            metrics.insert("swap_pct".into(), (total - free) * 100.0 / total);
        }
    }
    Ok(())
}

fn vmstat(input: &str, size: u64, metrics: &mut Metrics) -> Result<Pair> {
    let mut pages = [None; 2];
    for line in input.lines() {
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        match key {
            "pswpin" => pages[0] = Some(value.parse::<u64>()?),
            "pswpout" => pages[1] = Some(value.parse::<u64>()?),
            "oom_kill" => {
                metrics.insert("oom_kill".into(), value.parse::<u64>()? as f64);
            }
            _ => (),
        }
    }
    let bytes = |n: Option<u64>| {
        n.context("missing swap counter")?
            .checked_mul(size)
            .context("swap byte counter overflow")
    };
    Ok([bytes(pages[0])?, bytes(pages[1])?])
}

#[cfg(unix)]
fn page_size() -> Result<u64> {
    // SAFETY: _SC_PAGESIZE is a valid sysconf selector with no pointer arguments.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if size <= 0 {
        return Err(io::Error::last_os_error()).context("query page size");
    }
    Ok(size as u64)
}

#[cfg(unix)]
fn root_space(metrics: &mut Metrics) -> Result<()> {
    let mut stat = std::mem::MaybeUninit::zeroed();
    // SAFETY: the path is NUL-terminated, the output is valid for writes
    // and statvfs initializes the structure on success.
    let stat = unsafe {
        if libc::statvfs(c"/".as_ptr(), stat.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error()).context("statvfs /");
        }
        stat.assume_init()
    };
    let size = stat.f_frsize as f64;
    let used = stat
        .f_blocks
        .checked_sub(stat.f_bfree)
        .context("invalid free blocks")? as f64;
    let capacity = used + stat.f_bavail as f64;
    ensure!(
        size > 0.0 && capacity > 0.0,
        "root filesystem has no capacity"
    );
    metrics.insert("disk_total".into(), stat.f_blocks as f64 * size);
    metrics.insert("disk_used".into(), used * size);
    // As in df, reserved blocks are unavailable to an unprivileged service.
    metrics.insert("disk_pct".into(), used * 100.0 / capacity);
    Ok(())
}

#[cfg(not(unix))]
fn page_size() -> Result<u64> {
    anyhow::bail!("swap monitoring requires Linux")
}

#[cfg(not(unix))]
fn root_space(_: &mut Metrics) -> Result<()> {
    anyhow::bail!("filesystem monitoring requires Linux")
}

fn disk_counters(input: &str, whole: impl Fn(&str) -> io::Result<bool>) -> Result<Devices> {
    let mut devices = Devices::new();
    for line in input.lines() {
        let mut fields = line.split_ascii_whitespace();
        let name = fields.nth(2).context("missing disk name")?;
        if !whole(name)? {
            continue;
        }
        let read = fields.nth(2).context("missing sectors read")?.parse()?;
        let written = fields.nth(3).context("missing sectors written")?.parse()?;
        devices.insert(name.to_owned(), [read, written]);
    }
    ensure!(!devices.is_empty(), "no whole disk counters");
    Ok(devices)
}

fn net_counters(input: &str) -> Result<Devices> {
    let mut devices = Devices::new();
    for line in input.lines().skip(2) {
        let (name, counters) = line.rsplit_once(':').context("invalid network counters")?;
        let name = name.trim();
        if name == "lo"
            || ["veth", "docker", "br-"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        {
            continue;
        }
        let mut fields = counters.split_ascii_whitespace();
        let rx = fields.next().context("missing received bytes")?.parse()?;
        let tx = fields
            .nth(7)
            .context("missing transmitted bytes")?
            .parse()?;
        devices.insert(name.to_owned(), [rx, tx]);
    }
    ensure!(!devices.is_empty(), "no network interfaces to monitor");
    Ok(devices)
}

fn pressure(input: &str) -> Result<f64> {
    let some = input
        .lines()
        .find_map(|line| line.strip_prefix("some "))
        .context("missing PSI some")?;
    let value = some
        .split_ascii_whitespace()
        .find_map(|field| field.strip_prefix("avg10="))
        .context("missing PSI avg10")?
        .parse()?;
    ensure!((0.0..=100.0).contains(&value), "invalid pressure");
    Ok(value)
}
