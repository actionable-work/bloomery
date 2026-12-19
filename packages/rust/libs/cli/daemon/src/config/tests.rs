use super::{ConfigError, DaemonConfig, ParseFailure, Violation, load, parse};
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
         [admission]\nmaxBuildJobs = 12\nmaxEvalUnits = 6\nmaxTotal = 3\n\
         plannerEvalWeight = 5\nmaxQueued = 9\nmaxConnections = 7\n",
    )
    .expect("valid configuration");
    assert_eq!(
        config,
        DaemonConfig {
            heartbeat_interval: Duration::from_millis(250),
            hello_timeout: Duration::from_millis(750),
            outbound_buffer_bytes: 4096,
            max_build_jobs: 12,
            max_eval_units: 6,
            max_total: 3,
            planner_eval_weight: 5,
            max_queued: 9,
            max_connections: 7,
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
