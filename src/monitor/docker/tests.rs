use std::collections::HashSet;

use super::Metrics;
use super::stats::Stats;

#[test]
fn one_shot_cpu_requires_a_valid_interval_and_can_exceed_one_core() {
    let read = |total: u64, system: u64, previous: Option<&super::Cpu>| {
        let stats: Stats = serde_json::from_value(serde_json::json!({
            "cpu_stats": {
                "cpu_usage": { "total_usage": total }, "online_cpus": 4, "system_cpu_usage": system
            }
        }))
        .unwrap();
        let mut metrics = Metrics::new();
        let cpu = stats.record(&mut metrics, previous).unwrap();
        (cpu, metrics.get("cpu_pct").copied())
    };
    let (baseline, initial) = read(100, 1000, None);
    assert_eq!(initial, None);
    assert_eq!(read(250, 1400, Some(&baseline)).1, Some(150.0));
    assert_eq!(read(10, 1400, Some(&baseline)).1, None);
    assert_eq!(read(110, 1000, Some(&baseline)).1, None);
}

#[test]
fn container_memory_excludes_inactive_pages_and_preserves_missing_limits() {
    let stats: Stats = serde_json::from_str(r#"{
        "memory_stats":{"usage":1000,"limit":2000,"stats":{"total_inactive_file":400,"inactive_file":100,"total_swap":40}},
        "networks":{"eth0":{"rx_bytes":10,"tx_bytes":20},"eth1":{"rx_bytes":12,"tx_bytes":8}}
    }"#).unwrap();
    let mut metrics = Metrics::new();
    stats.record(&mut metrics, None);
    assert_eq!(metrics["memory_used"], 600.0);
    assert_eq!(metrics["memory_pct"], 30.0);
    assert_eq!(metrics["swap_used"], 40.0);
    assert_eq!(metrics["net_rx_bytes"], 22.0);
    assert_eq!(metrics["net_tx_bytes"], 28.0);

    let stats: Stats = serde_json::from_str(
        r#"{
        "memory_stats":{"usage":500,"stats":{"inactive_file":125}}
    }"#,
    )
    .unwrap();
    let mut metrics = Metrics::new();
    stats.record(&mut metrics, None);
    assert_eq!(metrics["memory_used"], 375.0);
    assert!(!metrics.contains_key("memory_pct"));
    assert!(!metrics.contains_key("swap_used"));
    assert!(!metrics.contains_key("net_rx_bytes"));
}

#[test]
fn container_events_retain_oom_exit_and_transient_restarts() {
    let id = "a".repeat(64);
    let event = |action: &str, code: Option<&str>| {
        serde_json::json!({
            "timeNano":2_750_000_000u64, "Action":action,
            "Actor":{"ID":id, "Attributes":{"name":"job","exitCode":code}}
        })
        .to_string()
    };
    let batch = [
        event("start", None),
        event("oom", None),
        event("die", Some("137")),
        event("start", None),
        event("restart", None),
        event("die", Some("0")),
    ]
    .join("\n");
    let incidents = super::events::decode(batch.as_bytes(), &HashSet::new()).unwrap();
    assert_eq!(
        incidents
            .iter()
            .map(|e| e.kind.as_str())
            .collect::<Vec<_>>(),
        [
            "docker_start",
            "docker_oom",
            "docker_exit",
            "docker_restart",
            "docker_stop"
        ]
    );
    assert_eq!(incidents[2].value, Some(137.0));
    assert_eq!(incidents[2].at, 2);
    assert_eq!(incidents[2].name, "job");
    let incidents =
        super::events::decode(event("start", None).as_bytes(), &HashSet::from([id])).unwrap();
    assert_eq!(incidents[0].kind, "docker_restart");
}
