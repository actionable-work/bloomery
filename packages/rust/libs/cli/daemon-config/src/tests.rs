use super::{ConfigError, DaemonConfig, ParseFailure, PressureThresholds, Violation, load, parse};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

fn violation(key: &str, constraint: &'static str) -> Violation {
    Violation {
        key: key.to_owned(),
        constraint,
    }
}

#[test]
fn an_empty_file_selects_the_defaults() {
    assert_eq!(parse(""), Ok(DaemonConfig::default()));
}

#[test]
fn every_key_is_read() {
    let config = parse(
        "[daemon]\nheartbeatIntervalMs = 250\nhelloTimeoutMs = 750\noutboundBufferBytes = 4096\n\
         [admission]\nmaxSlotsPerLease = 3\nmaxBuildJobs = 12\nmaxEvalUnits = 6\nmaxTotal = 3\n\
         plannerEvalWeight = 5\nmaxQueued = 9\nmaxConnections = 7\n\
         [pressure]\nsampleIntervalMs = 200\nholdDownMs = 9000\n\
         memorySomeHighPercent = 30\nmemorySomeLowPercent = 5\n\
         ioFullHighPercent = 40\nioFullLowPercent = 15\n\
         availableLowPercent = 8\navailableHighPercent = 12\n",
    )
    .expect("valid configuration");
    assert_eq!(
        config,
        DaemonConfig {
            heartbeat_interval: Duration::from_millis(250),
            hello_timeout: Duration::from_millis(750),
            outbound_buffer_bytes: 4096,
            max_build_jobs: 12,
            max_slots_per_lease: 3,
            max_eval_units: 6,
            max_total: 3,
            planner_eval_weight: 5,
            max_queued: 9,
            max_connections: 7,
            sample_interval: Duration::from_millis(200),
            pressure: PressureThresholds {
                memory_high: 30,
                memory_low: 5,
                io_high: 40,
                io_low: 15,
                available_low: 8,
                available_high: 12,
                hold_down: Duration::from_secs(9),
            },
        }
    );
}

#[test]
fn unknown_keys_and_tables_are_reported_together() {
    let failure = parse("[daemon]\nheartbeat = 1\n[fairness]\nweight = 2\n").unwrap_err();
    assert_eq!(
        failure,
        ParseFailure::Invalid(vec![
            violation("daemon.heartbeat", "is not a known key"),
            violation("fairness", "is not a known key"),
        ])
    );
}

#[test]
fn out_of_range_values_name_their_constraint() {
    let failure = parse(
        "[daemon]\nheartbeatIntervalMs = 0\noutboundBufferBytes = 512\n\
         [admission]\nmaxTotal = -1\nmaxQueued = \"many\"\n",
    )
    .unwrap_err();
    assert_eq!(
        failure,
        ParseFailure::Invalid(vec![
            violation("daemon.heartbeatIntervalMs", "must be a positive integer"),
            violation(
                "daemon.outboundBufferBytes",
                "must be an integer of at least 1024"
            ),
            violation("admission.maxTotal", "must be a positive integer"),
            violation("admission.maxQueued", "must be a positive integer"),
        ])
    );
}

#[test]
fn a_section_that_is_not_a_table_is_invalid() {
    assert_eq!(
        parse("daemon = 1\n"),
        Err(ParseFailure::Invalid(vec![violation(
            "daemon",
            "must be a table"
        )]))
    );
}

#[test]
fn syntax_errors_and_missing_files_are_distinct() {
    assert!(matches!(parse("[daemon"), Err(ParseFailure::Syntax(_))));
    let missing = PathBuf::from("/nonexistent/bloomery-daemon.toml");
    assert!(matches!(
        load(&missing),
        Err(ConfigError::Read { path, .. }) if path == missing
    ));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-012"))]
fn a_planner_heavier_than_the_eval_cap_is_refused() {
    assert_eq!(
        parse("[admission]\nmaxEvalUnits = 3\nplannerEvalWeight = 4\n"),
        Err(ParseFailure::Invalid(vec![violation(
            "admission.plannerEvalWeight",
            "must not exceed admission.maxEvalUnits"
        )]))
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-003"))]
fn pressure_thresholds_must_leave_room_for_hysteresis() {
    let failure = parse(
        "[pressure]\nmemorySomeHighPercent = 10\nmemorySomeLowPercent = 10\n\
         ioFullHighPercent = 101\navailableLowPercent = 20\navailableHighPercent = 15\n\
         holdDownMs = 0\n",
    )
    .unwrap_err();
    assert_eq!(
        failure,
        ParseFailure::Invalid(vec![
            violation("pressure.holdDownMs", "must be a positive integer"),
            violation(
                "pressure.memorySomeLowPercent",
                "must be below its high threshold"
            ),
            violation("pressure.ioFullHighPercent", "must not exceed 100"),
            violation(
                "pressure.availableLowPercent",
                "must be below its high threshold"
            ),
        ])
    );
}

/// The daemon's reach extends into this crate: configuration parsing must
/// not build, evaluate or run anything either. Every crate builds from
/// isolated sources that cannot see their siblings, so instead of joining
/// the daemon's scan this crate scans its own sources and manifest for the
/// same forbidden tokens.
#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-001"))]
fn the_configuration_crate_never_builds_evaluates_or_runs() {
    const MANIFEST: &str = include_str!("../Cargo.toml");
    const SOURCE: &str = include_str!("lib.rs");
    let manifest: toml::Table = toml::from_str(MANIFEST).expect("manifest");
    let dependencies = |section: &str| -> BTreeSet<String> {
        manifest
            .get(section)
            .and_then(toml::Value::as_table)
            .map(|table| table.keys().cloned().collect())
            .unwrap_or_default()
    };
    // The configuration crate parses TOML and builds nothing else.
    let allowed: BTreeSet<String> = ["toml"].map(String::from).into();
    assert_eq!(dependencies("dependencies"), allowed);
    assert_eq!(dependencies("build-dependencies"), BTreeSet::new());

    // Assembled at run time so this test's own text never matches.
    let forbidden = [
        ["/nix", "/store"].concat(),
        ["nix", "-store"].concat(),
        ["nix", "-instantiate"].concat(),
        ["std::", "process"].concat(),
        ["Command", "::new"].concat(),
        ["bloomery", "_nix"].concat(),
        ["fs::", "write"].concat(),
        ["File", "::create"].concat(),
        ["Open", "Options"].concat(),
    ];
    for (name, source) in [("lib.rs", SOURCE), ("Cargo.toml", MANIFEST)] {
        for token in &forbidden {
            assert!(!source.contains(token.as_str()), "{name} mentions {token}");
        }
    }
}
