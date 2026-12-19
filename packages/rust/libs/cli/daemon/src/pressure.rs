//! The pressure gate: live memory and I/O pressure samples and the strain
//! state they drive, with separate enter and leave thresholds plus a hold-down
//! window so admission does not flap around one threshold.

use crate::config::PressureThresholds;
use std::time::Instant;

/// One pressure sample, in percent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// PSI memory `some` average over ten seconds.
    pub memory_some_avg10: f64,
    /// PSI I/O `full` average over sixty seconds.
    pub io_full_avg60: f64,
    /// `MemAvailable` as a share of `MemTotal`.
    pub mem_available_percent: f64,
}

/// What one read of a pressure source found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reading {
    Sample(Sample),
    /// The source samples nothing by design: admission follows the caps alone.
    Off,
    /// The source could not read its inputs, so pressure is unknown.
    Unavailable,
}

/// Where samples come from.
pub trait PressureSource: Send {
    fn sample(&mut self) -> Reading;
}

/// Linux PSI and `/proc/meminfo`.
#[derive(Debug, Default)]
pub struct ProcPressure;

impl PressureSource for ProcPressure {
    fn sample(&mut self) -> Reading {
        let read = |path: &str| std::fs::read_to_string(path).ok();
        let sample = (|| {
            Some(Sample {
                memory_some_avg10: psi_average(&read("/proc/pressure/memory")?, "some", "avg10")?,
                io_full_avg60: psi_average(&read("/proc/pressure/io")?, "full", "avg60")?,
                mem_available_percent: available_percent(&read("/proc/meminfo")?)?,
            })
        })();
        sample.map_or(Reading::Unavailable, Reading::Sample)
    }
}

/// A source that never samples: admission follows the caps alone.
#[derive(Debug, Default)]
pub struct NoPressure;

impl PressureSource for NoPressure {
    fn sample(&mut self) -> Reading {
        Reading::Off
    }
}

/// The `field` average of the `line` line of a PSI file, such as
/// `some avg10=1.50 avg60=0.20 avg300=0.00 total=1234`.
pub fn psi_average(text: &str, line: &str, field: &str) -> Option<f64> {
    let values = text
        .lines()
        .find_map(|candidate| candidate.strip_prefix(line)?.strip_prefix(' '))?;
    values
        .split_whitespace()
        .find_map(|pair| pair.strip_prefix(field)?.strip_prefix('='))?
        .parse()
        .ok()
}

/// `MemAvailable` as a percentage of `MemTotal` from `/proc/meminfo` text.
pub fn available_percent(text: &str) -> Option<f64> {
    let kib = |key: &str| -> Option<f64> {
        let line = text.lines().find_map(|line| line.strip_prefix(key))?;
        line.trim_start_matches(':')
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    let total = kib("MemTotal")?;
    (total > 0.0).then(|| kib("MemAvailable").map(|available| available * 100.0 / total))?
}

/// The strained admission state with hysteresis.
#[derive(Debug)]
pub struct Strain {
    thresholds: PressureThresholds,
    strained: bool,
    /// When every leave condition started holding, while strained.
    clear_since: Option<Instant>,
}

impl Strain {
    pub fn new(thresholds: PressureThresholds) -> Self {
        Self {
            thresholds,
            strained: false,
            clear_since: None,
        }
    }

    pub fn strained(&self) -> bool {
        self.strained
    }

    /// Leave the strained state at once; returns whether it was strained.
    pub fn clear(&mut self) -> bool {
        self.clear_since = None;
        std::mem::take(&mut self.strained)
    }

    /// Fold in a sample; returns the new state when it changed.
    pub fn observe(&mut self, sample: Sample, now: Instant) -> Option<bool> {
        let limits = &self.thresholds;
        if !self.strained {
            let enter = sample.memory_some_avg10 >= f64::from(limits.memory_high)
                || sample.io_full_avg60 >= f64::from(limits.io_high)
                || sample.mem_available_percent <= f64::from(limits.available_low);
            self.strained = enter;
            return enter.then_some(true);
        }
        let clear = sample.memory_some_avg10 < f64::from(limits.memory_low)
            && sample.io_full_avg60 < f64::from(limits.io_low)
            && sample.mem_available_percent > f64::from(limits.available_high);
        if !clear {
            self.clear_since = None;
            return None;
        }
        let since = *self.clear_since.get_or_insert(now);
        if now.duration_since(since) < limits.hold_down {
            return None;
        }
        self.strained = false;
        self.clear_since = None;
        Some(false)
    }
}

#[cfg(test)]
mod tests;
