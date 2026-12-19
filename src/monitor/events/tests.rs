use super::*;
use crate::monitor::{Container, Metrics};

#[test]
fn a_single_spike_is_detected_and_container_memory_is_independent() {
    let mut frame = Snapshot::empty(&Default::default());
    frame.host = Metrics::from([
        ("cpu_pct".into(), 90.),
        ("cores".into(), 2.),
        ("load1".into(), 1.8),
        ("memory_pct".into(), 89.9),
        ("io_pressure_pct".into(), 22.),
    ]);
    frame.containers.push(Container {
        id: "db-1".into(),
        name: "db".into(),
        state: "running".into(),
        metrics: Metrics::from([("memory_pct".into(), 99.)]),
    });
    let high = crossings(&frame);
    assert_eq!(high[&("cpu_pct", "")].1, 90.);
    assert_eq!(high[&("io_pressure_pct", "")].1, 22.);
    assert_eq!(high[&("memory_pct", "db-1")], ("db", 99.));
    assert!(!high.contains_key(&("memory_pct", "")));
    assert!(!high.contains_key(&("load1", "")));
    frame.host.insert("load1".into(), 2.1);
    assert!(crossings(&frame).contains_key(&("load1", "")));
}

#[test]
fn oom_incidents_require_a_counter_increase() {
    assert_eq!(oom_delta(None, Some(2.)), None);
    assert_eq!(oom_delta(Some(2.), Some(2.)), None);
    assert_eq!(oom_delta(Some(2.), Some(0.)), None);
    assert_eq!(oom_delta(Some(2.), Some(5.)), Some(3.));
}
