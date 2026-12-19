use super::{Sample, Strain, available_percent, psi_average};
use crate::config::PressureThresholds;
use std::time::{Duration, Instant};

const LIMITS: PressureThresholds = PressureThresholds {
    memory_high: 20,
    memory_low: 10,
    io_high: 20,
    io_low: 10,
    available_low: 10,
    available_high: 15,
    hold_down: Duration::from_millis(500),
};

const CLEAR: Sample = Sample {
    memory_some_avg10: 0.0,
    io_full_avg60: 0.0,
    mem_available_percent: 50.0,
};

fn with(change: impl Fn(&mut Sample)) -> Sample {
    let mut sample = CLEAR;
    change(&mut sample);
    sample
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-002"))]
fn proc_pressure_files_parse_into_percentages() {
    let memory = "some avg10=12.50 avg60=3.00 avg300=1.00 total=99\n\
                  full avg10=4.00 avg60=1.00 avg300=0.50 total=42\n";
    assert_eq!(psi_average(memory, "some", "avg10"), Some(12.5));
    assert_eq!(psi_average(memory, "full", "avg60"), Some(1.0));
    assert_eq!(psi_average(memory, "full", "avg900"), None);
    assert_eq!(psi_average("", "some", "avg10"), None);
    let meminfo = "MemTotal:       1000 kB\nMemFree:         100 kB\nMemAvailable:    250 kB\n";
    assert_eq!(available_percent(meminfo), Some(25.0));
    assert_eq!(
        available_percent("MemTotal: 0 kB\nMemAvailable: 0 kB\n"),
        None
    );
    assert_eq!(available_percent("MemTotal: 1000 kB\n"), None);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-003"))]
fn strain_starts_exactly_at_each_enter_threshold() {
    let now = Instant::now();
    let below = [
        with(|sample| sample.memory_some_avg10 = 19.99),
        with(|sample| sample.io_full_avg60 = 19.99),
        with(|sample| sample.mem_available_percent = 10.01),
    ];
    let at = [
        with(|sample| sample.memory_some_avg10 = 20.0),
        with(|sample| sample.io_full_avg60 = 20.0),
        with(|sample| sample.mem_available_percent = 10.0),
    ];
    for (below, at) in below.into_iter().zip(at) {
        let mut strain = Strain::new(LIMITS);
        assert_eq!(strain.observe(below, now), None);
        assert!(!strain.strained());
        assert_eq!(strain.observe(at, now), Some(true));
        assert!(strain.strained());
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-003"))]
fn strain_ends_only_once_every_value_clears_for_the_hold_down() {
    let mut now = Instant::now();
    let mut strain = Strain::new(LIMITS);
    assert_eq!(
        strain.observe(with(|s| s.memory_some_avg10 = 25.0), now),
        Some(true)
    );
    // Between the thresholds the state holds, in either direction.
    for sample in [
        with(|s| s.memory_some_avg10 = 10.0),
        with(|s| s.io_full_avg60 = 10.0),
        with(|s| s.mem_available_percent = 15.0),
    ] {
        now += LIMITS.hold_down * 2;
        assert_eq!(strain.observe(sample, now), None);
        assert!(strain.strained(), "{sample:?}");
    }
    // Clear, but not yet for the whole window.
    assert_eq!(strain.observe(CLEAR, now), None);
    now += LIMITS.hold_down - Duration::from_millis(1);
    assert_eq!(strain.observe(CLEAR, now), None);
    // A relapse restarts the window.
    assert_eq!(
        strain.observe(with(|s| s.mem_available_percent = 14.0), now),
        None
    );
    now += Duration::from_millis(1);
    assert_eq!(strain.observe(CLEAR, now), None);
    now += LIMITS.hold_down - Duration::from_millis(1);
    assert_eq!(strain.observe(CLEAR, now), None);
    now += Duration::from_millis(1);
    assert_eq!(strain.observe(CLEAR, now), Some(false));
    assert!(!strain.strained());
}
