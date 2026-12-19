use std::time::Duration;

use super::*;

#[test]
fn cpu_excludes_wait_and_does_not_count_guest_ticks_twice() {
    let a = Cpu::parse("cpu 10 1 2 100 30 0 0 0 8 0\ncpu0 10 1").unwrap();
    let b = Cpu::parse("cpu 30 1 7 160 40 5 0 0 18 0\ncpu0 30 1").unwrap();
    let mut m = Metrics::new();
    b.usage(&a, &mut m);
    assert_eq!(m["cpu_pct"], 30.0);
    assert_eq!(m["iowait_pct"], 10.0);

    let mut missing = Metrics::new();
    a.usage(&b, &mut missing);
    b.usage(&b, &mut missing);
    assert!(missing.is_empty());
}

#[test]
fn memory_uses_available_instead_of_free_and_distinguishes_missing_swap() {
    let mut m = Metrics::new();
    memory(
        "MemTotal: 100 kB\nMemFree: 1 kB\nCached: 30 kB\nMemAvailable: 40 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB",
        &mut m,
    )
    .unwrap();
    assert_eq!(m["memory_used"], 60.0 * 1024.0);
    assert_eq!(m["memory_pct"], 60.0);
    assert_eq!(m["memory_cached"], 30.0 * 1024.0);
    assert_eq!(m["swap_used"], 0.0);
    assert!(!m.contains_key("swap_pct"));

    let mut missing = Metrics::new();
    memory(
        "MemTotal: 100 kB\nSwapTotal: 40 kB\nSwapFree: 10 kB",
        &mut missing,
    )
    .unwrap();
    assert!(!missing.contains_key("memory_used"));
    assert_eq!(missing["swap_pct"], 75.0);
}

#[test]
fn rates_use_elapsed_time_and_the_correct_units_per_source() {
    let mut m = Metrics::new();
    let swap = vmstat("pswpin 9\npswpout 5\noom_kill 3", 65536, &mut m).unwrap();
    let disks = disk_counters(
        "8 0 sda 1 2 14 4 5 6 24 8\n8 1 sda1 1 2 14 4 5 6 24 8",
        |name| Ok(name == "sda"),
    )
    .unwrap();
    let net = net_counters(
        "header\nfields\nlo: 100\nveth0: 101\nbr-xyz: 30\ndocker0: 10\n eth0: 150 1 2 3 4 5 6 7 50 9",
    ).unwrap();
    let previous = Counters {
        at: Instant::now(),
        cpu: None,
        swap: Some([65536, 65536]),
        disks: Some(Devices::from([("sda".into(), [10, 12])])),
        network: Some(Devices::from([("eth0".into(), [50, 30])])),
    };
    let current = Counters {
        at: previous.at + Duration::from_secs(2),
        cpu: None,
        swap: Some(swap),
        disks: Some(disks),
        network: Some(net),
    };
    current.rates(&previous, &mut m);
    assert_eq!(m["oom_kill"], 3.0);
    assert_eq!(m["swap_in_bps"], 262144.0);
    assert_eq!(m["swap_out_bps"], 131072.0);
    assert_eq!(m["disk_read_bps"], 1024.0);
    assert_eq!(m["disk_write_bps"], 3072.0);
    assert_eq!(m["net_rx_bps"], 50.0);
    assert_eq!(m["net_tx_bps"], 10.0);
}

#[test]
fn topology_changes_and_counter_resets_do_not_create_false_spikes() {
    let devices = |device: &str, value| {
        Some(Devices::from([
            ("a".into(), [value, 1]),
            (device.into(), [100 - value, 1]),
        ]))
    };
    let before = devices("b", 10);
    assert_eq!(device_delta(&devices("b", 90), &before), None);
    assert_eq!(device_delta(&devices("c", 10), &before), None);
    assert_eq!(device_delta(&before, &None), None);
}

#[test]
fn pressure_uses_recent_some_window_and_rejects_invalid_values() {
    assert_eq!(
        pressure("some avg10=1.25 avg60=5.00\nfull avg10=0.9").unwrap(),
        1.25
    );
    assert!(pressure("some avg10=NaN").is_err());
    assert!(pressure("full avg10=1.00").is_err());
}
