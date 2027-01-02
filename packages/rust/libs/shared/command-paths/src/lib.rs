//! Command names shared by the CLI and documentation checker.
macro_rules! command_paths {
    ($($name:ident = $path:literal),+ $(,)?) => {
        $(pub const $name: &str = $path;)+
        pub const COMMAND_PATHS: &[&str] = &[$($name),+];
    };
}

command_paths! {
    BENCH = "bench",
    BENCH_DAEMON = "bench daemon",
    BUILD = "build",
    CHECK = "check",
    CHECK_DETAILS = "check details",
    CHECK_EVIDENCE = "check evidence",
    CHECK_FAILURES = "check failures",
    CHECK_FLAKES = "check flakes",
    CHECK_HEALTH = "check health",
    CHECK_HEALTH_UPDATE = "check health update",
    CHECK_LIST = "check list",
    CHECK_TIMINGS = "check timings",
    CONFIG = "config",
    CONFIG_DOCUMENT = "config document",
    CONFIG_GET = "config get",
    CONFIG_LIST = "config list",
    CONFIG_SET = "config set",
    CONFIG_UNSET = "config unset",
    CONFIG_UPGRADE = "config upgrade",
    DAEMON = "daemon",
    DAEMON_SERVE = "daemon serve",
    DAEMON_STATUS = "daemon status",
    DISK = "disk",
    DISK_TREE = "disk tree",
    HELP = "help",
    INIT = "init",
    REVIEW = "review",
    SKILL = "skill",
    SKILL_EXPORT = "skill export",
    SPEC = "spec",
    SPEC_ADD = "spec add",
    SPEC_CANDIDATES = "spec candidates",
    SPEC_LIST = "spec list",
    SPEC_REMOVE = "spec remove",
    SPEC_SET = "spec set",
    SPEC_SHOW = "spec show",
    SPEC_TRACE = "spec trace",
    SYNC = "sync",
    TEST_SERVICE = "test-service",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-HEALTH-001"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-HEALTH-002"))]
    fn catalog_contains_representative_paths() {
        let paths = COMMAND_PATHS;
        assert!(paths.contains(&"check"));
        assert!(paths.contains(&"check list"));
        assert!(paths.contains(&"check health"));
        assert!(paths.contains(&"check health update"));
        assert!(paths.contains(&"config document"));
        assert!(paths.contains(&"spec candidates"));
        assert!(paths.contains(&"disk tree"));
        assert!(!paths.contains(&"bogus"));
    }
}
