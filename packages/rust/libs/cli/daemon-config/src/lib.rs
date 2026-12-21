//! Daemon configuration: a TOML file of machine-wide settings.
//!
//! The file is system configuration, not workspace configuration. Every key
//! is optional and falls back to its default; unknown keys and values that
//! break a constraint refuse startup with the offending keys.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The smallest outbound buffer bound, so a connection can always queue a few
/// messages.
pub const MIN_OUTBOUND_BUFFER_BYTES: u64 = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonConfig {
    /// Interval between heartbeats on a queued or idle connection.
    pub heartbeat_interval: Duration,
    /// How long a new connection may take to send its hello.
    pub hello_timeout: Duration,
    /// Queued outbound bytes per connection before the daemon disconnects it.
    pub outbound_buffer_bytes: usize,
    /// Maximum concurrent build job slots, the sum of granted slots.
    pub max_build_jobs: u32,
    /// Additional ceiling on each build grant, unlimited by default.
    pub max_slots_per_lease: u32,
    /// Maximum concurrent eval units, the sum of eval weights.
    pub max_eval_units: u32,
    /// Maximum concurrent leases of both kinds.
    pub max_total: usize,
    /// Weight of the streaming planner eval; other evals weigh one.
    pub planner_eval_weight: u32,
    /// Maximum acquire requests waiting in the queue.
    pub max_queued: usize,
    /// Connections beyond this many receive `Busy` for every acquire, and
    /// beyond twice this many are closed at accept.
    pub max_connections: usize,
    /// Interval between pressure samples.
    pub sample_interval: Duration,
    /// Thresholds of the strained admission state.
    pub pressure: PressureThresholds,
}

/// Enter and leave thresholds of the strained state, in percent. Strain
/// starts when memory or I/O pressure reaches its high threshold or
/// `MemAvailable` falls to its low one, and ends once every value is back
/// past its other threshold for the hold-down window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressureThresholds {
    pub memory_high: u32,
    pub memory_low: u32,
    pub io_high: u32,
    pub io_low: u32,
    pub available_low: u32,
    pub available_high: u32,
    pub hold_down: Duration,
}

impl Default for PressureThresholds {
    fn default() -> Self {
        Self {
            memory_high: 20,
            memory_low: 10,
            io_high: 20,
            io_low: 10,
            available_low: 10,
            available_high: 15,
            hold_down: Duration::from_secs(30),
        }
    }
}

impl Default for DaemonConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(4, |cores| cores.get() as u32);
        Self {
            heartbeat_interval: Duration::from_secs(5),
            hello_timeout: Duration::from_secs(10),
            outbound_buffer_bytes: 256 * 1024,
            max_build_jobs: cores,
            max_slots_per_lease: u32::MAX,
            max_eval_units: 8,
            max_total: (cores as usize + 8).max(32),
            planner_eval_weight: 4,
            max_queued: 256,
            max_connections: 64,
            sample_interval: Duration::from_secs(1),
            pressure: PressureThresholds::default(),
        }
    }
}

/// One offending key and the constraint it breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub key: String,
    pub constraint: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Read {
        path: PathBuf,
        message: String,
    },
    Parse {
        path: PathBuf,
        message: String,
    },
    Invalid {
        path: PathBuf,
        violations: Vec<Violation>,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, message } => write!(
                formatter,
                "cannot read daemon configuration {}: {message}",
                path.display()
            ),
            Self::Parse { path, message } => write!(
                formatter,
                "cannot parse daemon configuration {}: {message}",
                path.display()
            ),
            Self::Invalid { path, violations } => {
                write!(
                    formatter,
                    "invalid daemon configuration {}:",
                    path.display()
                )?;
                for violation in violations {
                    write!(formatter, " {} {};", violation.key, violation.constraint)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// Load the configuration file at `path`.
pub fn load(path: &Path) -> Result<DaemonConfig, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|error| ConfigError::Read {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    parse(&text).map_err(|error| error.at(path))
}

/// A parse or validation failure before it is tied to a file path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseFailure {
    Syntax(String),
    Invalid(Vec<Violation>),
}

impl ParseFailure {
    fn at(self, path: &Path) -> ConfigError {
        let path = path.to_path_buf();
        match self {
            Self::Syntax(message) => ConfigError::Parse { path, message },
            Self::Invalid(violations) => ConfigError::Invalid { path, violations },
        }
    }
}

const TABLES: &[(&str, &[&str])] = &[
    (
        "daemon",
        &[
            "heartbeatIntervalMs",
            "helloTimeoutMs",
            "outboundBufferBytes",
        ],
    ),
    (
        "admission",
        &[
            "maxBuildJobs",
            "maxSlotsPerLease",
            "maxConnections",
            "maxEvalUnits",
            "maxQueued",
            "maxTotal",
            "plannerEvalWeight",
        ],
    ),
    (
        "pressure",
        &[
            "availableHighPercent",
            "availableLowPercent",
            "holdDownMs",
            "ioFullHighPercent",
            "ioFullLowPercent",
            "memorySomeHighPercent",
            "memorySomeLowPercent",
            "sampleIntervalMs",
        ],
    ),
];

/// Parse configuration text, reporting every offending key at once.
pub fn parse(text: &str) -> Result<DaemonConfig, ParseFailure> {
    let table: toml::Table =
        toml::from_str(text).map_err(|error| ParseFailure::Syntax(error.to_string()))?;
    let mut reader = Reader {
        table: &table,
        violations: unknown_keys(&table),
    };
    let mut config = DaemonConfig::default();
    read_daemon(&mut reader, &mut config);
    read_admission(&mut reader, &mut config);
    read_pressure(&mut reader, &mut config);
    if config.planner_eval_weight > config.max_eval_units {
        reader.violations.push(Violation {
            key: "admission.plannerEvalWeight".to_owned(),
            constraint: "must not exceed admission.maxEvalUnits",
        });
    }
    if reader.violations.is_empty() {
        Ok(config)
    } else {
        Err(ParseFailure::Invalid(reader.violations))
    }
}

fn read_daemon(reader: &mut Reader<'_>, config: &mut DaemonConfig) {
    let millis = |duration: Duration| duration.as_millis() as u64;
    config.heartbeat_interval = Duration::from_millis(reader.integer(
        "daemon.heartbeatIntervalMs",
        millis(config.heartbeat_interval),
        1,
    ));
    config.hello_timeout = Duration::from_millis(reader.integer(
        "daemon.helloTimeoutMs",
        millis(config.hello_timeout),
        1,
    ));
    config.outbound_buffer_bytes = reader.integer(
        "daemon.outboundBufferBytes",
        config.outbound_buffer_bytes as u64,
        MIN_OUTBOUND_BUFFER_BYTES,
    ) as usize;
}

fn read_admission(reader: &mut Reader<'_>, config: &mut DaemonConfig) {
    config.max_build_jobs = reader.count("admission.maxBuildJobs", config.max_build_jobs);
    config.max_slots_per_lease =
        reader.count("admission.maxSlotsPerLease", config.max_slots_per_lease);
    config.max_eval_units = reader.count("admission.maxEvalUnits", config.max_eval_units);
    config.planner_eval_weight =
        reader.count("admission.plannerEvalWeight", config.planner_eval_weight);
    let total = u64::from(config.max_build_jobs) + u64::from(config.max_eval_units);
    config.max_total = reader.integer("admission.maxTotal", total.max(32), 1) as usize;
    config.max_queued = reader.integer("admission.maxQueued", config.max_queued as u64, 1) as usize;
    config.max_connections =
        reader.integer("admission.maxConnections", config.max_connections as u64, 1) as usize;
}

fn read_pressure(reader: &mut Reader<'_>, config: &mut DaemonConfig) {
    let millis = |duration: Duration| duration.as_millis() as u64;
    config.sample_interval = Duration::from_millis(reader.integer(
        "pressure.sampleIntervalMs",
        millis(config.sample_interval),
        1,
    ));
    let limits = &mut config.pressure;
    limits.hold_down =
        Duration::from_millis(reader.integer("pressure.holdDownMs", millis(limits.hold_down), 1));
    for (high, low, value_high, value_low) in [
        (
            "memorySomeHighPercent",
            "memorySomeLowPercent",
            &mut limits.memory_high,
            &mut limits.memory_low,
        ),
        (
            "ioFullHighPercent",
            "ioFullLowPercent",
            &mut limits.io_high,
            &mut limits.io_low,
        ),
        (
            "availableHighPercent",
            "availableLowPercent",
            &mut limits.available_high,
            &mut limits.available_low,
        ),
    ] {
        *value_high = reader.percent(&format!("pressure.{high}"), *value_high);
        *value_low = reader.percent(&format!("pressure.{low}"), *value_low);
        if *value_low >= *value_high {
            reader.violations.push(Violation {
                key: format!("pressure.{low}"),
                constraint: "must be below its high threshold",
            });
        }
    }
}

fn unknown_keys(table: &toml::Table) -> Vec<Violation> {
    let mut violations = Vec::new();
    for (name, value) in table {
        let Some((_, keys)) = TABLES.iter().find(|(table, _)| table == name) else {
            violations.push(unknown(name.clone()));
            continue;
        };
        let Some(inner) = value.as_table() else {
            violations.push(Violation {
                key: name.clone(),
                constraint: "must be a table",
            });
            continue;
        };
        for key in inner.keys().filter(|key| !keys.contains(&key.as_str())) {
            violations.push(unknown(format!("{name}.{key}")));
        }
    }
    violations
}

fn unknown(key: String) -> Violation {
    Violation {
        key,
        constraint: "is not a known key",
    }
}

struct Reader<'a> {
    table: &'a toml::Table,
    violations: Vec<Violation>,
}

impl Reader<'_> {
    /// Read a positive count that fits in 32 bits.
    fn count(&mut self, key: &str, default: u32) -> u32 {
        self.integer(key, u64::from(default), 1)
            .min(u64::from(u32::MAX)) as u32
    }

    /// Read a percentage from 1 to 100.
    fn percent(&mut self, key: &str, default: u32) -> u32 {
        let value = self.count(key, default);
        if value > 100 {
            self.violations.push(Violation {
                key: key.to_owned(),
                constraint: "must not exceed 100",
            });
            return default;
        }
        value
    }

    /// Read an integer key that must be at least `minimum`.
    fn integer(&mut self, key: &str, default: u64, minimum: u64) -> u64 {
        let (table, name) = key.split_once('.').expect("dotted key");
        let Some(value) = self
            .table
            .get(table)
            .and_then(toml::Value::as_table)
            .and_then(|inner| inner.get(name))
        else {
            return default;
        };
        match value.as_integer() {
            Some(number) if number >= 0 && number as u64 >= minimum => number as u64,
            _ => {
                self.violations.push(Violation {
                    key: key.to_owned(),
                    constraint: constraint_for(minimum),
                });
                default
            }
        }
    }
}

fn constraint_for(minimum: u64) -> &'static str {
    if minimum == MIN_OUTBOUND_BUFFER_BYTES {
        "must be an integer of at least 1024"
    } else {
        "must be a positive integer"
    }
}

#[cfg(test)]
mod tests;
