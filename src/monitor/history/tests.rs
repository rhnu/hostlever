use super::*;

#[test]
fn hours_preserve_spikes_and_weight_minutes_by_observation_count() {
    let mut minute = Stats::single(10.);
    minute.merge(Stats::single(20.));
    let mut hour = Stats::single(90.);
    hour.merge(minute);
    let point = hour.point(3600);
    assert_eq!(point.min, 10.);
    assert_eq!(point.max, 90.);
    assert_eq!(point.avg, 40.);
}

#[test]
fn raw_missing_data_stays_distinct_from_a_zero_reading() {
    let values = raw_values(
        &["cpu_pct", "load1"],
        &Metrics::from([("load1".into(), 0.)]),
    )
    .unwrap();
    let values: Vec<Option<f64>> = serde_json::from_str(&values).unwrap();
    assert_eq!(values, [None, Some(0.)]);
}

#[test]
fn the_open_hour_and_minute_are_read_once_even_when_the_sampler_stopped() {
    assert_eq!(
        ranges(HOUR, 0, 9000, 3677),
        [(HOUR, 0, 3600), (MINUTE, 3600, 3660), (RAW, 3660, 9000)]
    );
    assert_eq!(ranges(MINUTE, 3600, 3660, 3677), [(MINUTE, 3600, 3660)]);
    assert_eq!(ranges(RAW, 3605, 3622, 3677), [(RAW, 3605, 3622)]);
    assert_eq!(ranges(MINUTE, 4000, 4100, 3677), [(RAW, 3960, 4100)]);
}

#[test]
fn shorter_retention_uses_coarser_history_even_for_short_old_windows() {
    let config = MonitorConfig {
        raw_retention_days: 1,
        minute_retention_days: 2,
        ..Default::default()
    };
    let today = 4 * 86400;
    assert_eq!(resolution(&config, today - 300, today, today), (RAW, 5));
    assert_eq!(
        resolution(&config, today - 86500, today - 86400, today),
        (MINUTE, 60)
    );
    assert_eq!(resolution(&config, 0, 3600, today), (HOUR, 3600));
    let (_, step) = resolution(&config, 0, 366 * 86400, 366 * 86400);
    assert!(366 * 86400 / step <= 720);
}
