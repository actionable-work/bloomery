use bloomery_command_paths as paths;
use std::path::{Path, PathBuf};

/// Message for the root `flake.nix` preflight required by every command.
pub const MISSING_FLAKE_MESSAGE: &str = "A Bloomery flake.nix is required; set up a Bloomery flake.nix in the current directory before running this command.";

/// Stable error code shared by the CLI preflight and each command's own
/// missing-flake boundary check.
pub const MISSING_FLAKE_CODE: &str = "MissingFlake";

/// Whether `root` contains the Bloomery `flake.nix` every command requires.
pub fn flake_present(root: &Path) -> bool {
    root.join("flake.nix").is_file()
}

pub const DEFAULT_PAGE_LIMIT: usize = 20;
pub const DETAIL_PAGE_LIMIT: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliInvocation {
    pub json_mode: bool,
    pub color: ColorChoice,
    pub no_write: bool,
    pub command: CliCommand,
}

/// Explicit color selection for human-readable output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorChoice {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    TestService {
        package: PathBuf,
        timeout: u64,
        command: Vec<std::ffi::OsString>,
    },
    SkillExport {
        out: Option<PathBuf>,
        force: bool,
    },
    Init(InitArgs),
    Check(CheckArgs),
    Build(BuildArgs),
    Disk(DiskArgs),
    Review,
    Sync {
        update: Option<String>,
        cooldown: Option<String>,
        cutoff: Option<String>,
    },
    Config(ConfigArgs),
    Spec(SpecArgs),
    BenchDaemon {
        checks: std::num::NonZeroUsize,
        mode: String,
        output: PathBuf,
        force: bool,
    },
    Daemon(DaemonArgs),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecArgs {
    pub operation: SpecOperation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecOperation {
    List {
        planned: bool,
        area: Option<String>,
        feature: Option<String>,
        group: Option<String>,
    },
    Show {
        id: String,
    },
    Add {
        id: String,
        title: String,
        ears: String,
        design: Option<String>,
        manual: bool,
    },
    Set {
        id: String,
        field: String,
        value: String,
    },
    Remove {
        id: String,
    },
    Trace {
        ids: Vec<String>,
    },
    TraceReport {
        rust_cfg: Option<String>,
    },
    Candidates,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigArgs {
    pub operation: ConfigOperation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigOperation {
    Get { key: String },
    Set { key: String, value: String },
    Unset { key: String },
    List { prefix: Option<String> },
    Upgrade { dry_run: bool, diff: bool },
    Document,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonArgs {
    pub operation: DaemonOperation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonOperation {
    /// Serve admission on a socket; without `--socket` the path comes from
    /// `BLOOMERY_DAEMON_SOCKET`.
    Serve {
        socket: Option<PathBuf>,
        config: Option<PathBuf>,
    },
    /// Print one read-only snapshot of the daemon; without `--socket` the
    /// path comes from `BLOOMERY_DAEMON_SOCKET`.
    Status { socket: Option<PathBuf> },
}

impl DaemonOperation {
    /// Command path of this operation, such as `daemon serve`.
    pub fn path(&self) -> &'static str {
        match self {
            Self::Serve { .. } => paths::DAEMON_SERVE,
            Self::Status { .. } => paths::DAEMON_STATUS,
        }
    }

    /// The socket argument of this operation, if the command line gave one.
    pub fn socket(&self) -> Option<PathBuf> {
        match self {
            Self::Serve { socket, .. } | Self::Status { socket } => socket.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiskArgs {
    pub tree: bool,
    pub scope: DiskScope,
    pub derivation: Option<String>,
    pub systems: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InitArgs {
    pub directory: Option<PathBuf>,
    pub template: Option<String>,
    pub force: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildArgs {
    pub packages: Vec<String>,
    pub systems: Vec<String>,
    pub check: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DiskScope {
    #[default]
    All,
    Runtime,
    Build,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckArgs {
    pub operation: Option<CheckOperation>,
    pub selectors: Vec<String>,
    pub systems: Vec<String>,
    pub jobs: Option<usize>,
    pub fail_fast: bool,
    pub failure_details: Option<bool>,
    pub failure_details_limit: Option<std::num::NonZeroUsize>,
    pub failure_details_lines: Option<std::num::NonZeroUsize>,
    pub failure_details_bytes: Option<std::num::NonZeroUsize>,
    pub no_cutoff: bool,
    pub init_durations: bool,
    pub init_eval_costs: bool,
    pub eval_costs: Option<EvalCosts>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum EvalCosts {
    /// Enforce completed background measurements on default local runs.
    Measured,
    Enforce,
    Report,
    Off,
}

impl EvalCosts {
    pub fn background(self) -> bool {
        matches!(self, Self::Measured | Self::Report)
    }
}

impl std::str::FromStr for EvalCosts {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "enforce" => Ok(Self::Enforce),
            "report" => Ok(Self::Report),
            "off" => Ok(Self::Off),
            _ => Err("expected enforce, report or off".into()),
        }
    }
}

impl CheckArgs {
    pub fn eval_mode(&self, ci: Option<&str>) -> EvalCosts {
        if self.init_eval_costs {
            EvalCosts::Enforce
        } else {
            self.eval_costs.unwrap_or(
                if ci.is_some_and(|value| {
                    !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
                }) {
                    EvalCosts::Enforce
                } else {
                    EvalCosts::Measured
                },
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOperation {
    List(ListArgs),
    Failures(FailureArgs),
    Evidence(FailureArgs),
    Details(DetailsArgs),
    Hunt {
        check: String,
        repeat: u32,
        seed: Option<u64>,
    },
    Flakes {
        offset: usize,
        limit: usize,
    },
    Timings(TimingsArgs),
    Health(HealthArgs),
    HealthUpdate(HealthUpdateArgs),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimingView {
    Checks,
    Tests,
    Binaries,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimingsArgs {
    pub view: TimingView,
    pub run: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthArgs {
    pub run: Option<String>,
    pub offset: usize,
    pub limit: usize,
}

impl Default for HealthArgs {
    fn default() -> Self {
        Self {
            run: None,
            offset: 0,
            limit: DEFAULT_PAGE_LIMIT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HealthUpdateArgs {
    pub run: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListArgs {
    pub selectors: Vec<String>,
    pub systems: Vec<String>,
    pub offset: usize,
    pub limit: usize,
}

impl Default for ListArgs {
    fn default() -> Self {
        Self {
            selectors: Vec::new(),
            systems: Vec::new(),
            offset: 0,
            limit: DEFAULT_PAGE_LIMIT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureArgs {
    pub run: Option<String>,
    pub offset: usize,
    pub limit: usize,
}

impl Default for FailureArgs {
    fn default() -> Self {
        Self {
            run: None,
            offset: 0,
            limit: DEFAULT_PAGE_LIMIT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailsArgs {
    pub failure: String,
    pub run: Option<String>,
    pub offset: Option<usize>,
    pub limit: usize,
}

pub fn write_required_operation(command: &CliCommand) -> Option<String> {
    let writes = match command {
        CliCommand::SkillExport { out, .. } => out.as_ref().map(|_| "skill export --out"),
        CliCommand::BenchDaemon { .. } => Some("bench daemon"),
        CliCommand::Init(_) | CliCommand::Sync { .. } => Some(command.name()),
        CliCommand::Config(args) => match &args.operation {
            ConfigOperation::Set { .. }
            | ConfigOperation::Unset { .. }
            | ConfigOperation::Document
            | ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            } => Some(args.operation.path()),
            ConfigOperation::Get { .. }
            | ConfigOperation::List { .. }
            | ConfigOperation::Upgrade { .. } => None,
        },
        CliCommand::Spec(args) => match &args.operation {
            SpecOperation::Add { .. }
            | SpecOperation::Set { .. }
            | SpecOperation::Remove { .. } => Some(args.operation.path()),
            SpecOperation::List { .. }
            | SpecOperation::Show { .. }
            | SpecOperation::Trace { .. }
            | SpecOperation::TraceReport { .. }
            | SpecOperation::Candidates => None,
        },
        CliCommand::Check(args) => match &args.operation {
            Some(operation @ CheckOperation::HealthUpdate(_)) => Some(operation.path()),
            _ => None,
        },
        CliCommand::TestService { .. }
        | CliCommand::Build(_)
        | CliCommand::Disk(_)
        | CliCommand::Review
        | CliCommand::Daemon(_) => None,
    };
    writes.map(|path| format!("bloomery {path}"))
}

impl CliCommand {
    /// Top-level command name as typed after `bloomery`.
    pub fn name(&self) -> &'static str {
        match self {
            Self::TestService { .. } => paths::TEST_SERVICE,
            Self::SkillExport { .. } => paths::SKILL,
            Self::Init(_) => paths::INIT,
            Self::Check(_) => paths::CHECK,
            Self::Build(_) => paths::BUILD,
            Self::Disk(_) => paths::DISK,
            Self::Review => paths::REVIEW,
            Self::Sync { .. } => paths::SYNC,
            Self::Config(_) => paths::CONFIG,
            Self::Spec(_) => paths::SPEC,
            Self::BenchDaemon { .. } => paths::BENCH,
            Self::Daemon(_) => paths::DAEMON,
        }
    }
}

impl CheckOperation {
    /// Command path of this operation, such as `check health update`.
    pub fn path(&self) -> &'static str {
        match self {
            Self::List(_) => paths::CHECK_LIST,
            Self::Failures(_) => paths::CHECK_FAILURES,
            Self::Evidence(_) => paths::CHECK_EVIDENCE,
            Self::Details(_) => paths::CHECK_DETAILS,
            Self::Hunt { .. } | Self::Flakes { .. } => paths::CHECK_FLAKES,
            Self::Timings(_) => paths::CHECK_TIMINGS,
            Self::Health(_) => paths::CHECK_HEALTH,
            Self::HealthUpdate(_) => paths::CHECK_HEALTH_UPDATE,
        }
    }
}

impl ConfigOperation {
    /// Command path of this operation, such as `config set`.
    pub fn path(&self) -> &'static str {
        match self {
            Self::Get { .. } => paths::CONFIG_GET,
            Self::Set { .. } => paths::CONFIG_SET,
            Self::Unset { .. } => paths::CONFIG_UNSET,
            Self::List { .. } => paths::CONFIG_LIST,
            Self::Upgrade { .. } => paths::CONFIG_UPGRADE,
            Self::Document => paths::CONFIG_DOCUMENT,
        }
    }
}

impl SpecOperation {
    /// Command path of this operation; trace reports share `spec trace`.
    pub fn path(&self) -> &'static str {
        match self {
            Self::List { .. } => paths::SPEC_LIST,
            Self::Show { .. } => paths::SPEC_SHOW,
            Self::Add { .. } => paths::SPEC_ADD,
            Self::Set { .. } => paths::SPEC_SET,
            Self::Remove { .. } => paths::SPEC_REMOVE,
            Self::Trace { .. } | Self::TraceReport { .. } => paths::SPEC_TRACE,
            Self::Candidates => paths::SPEC_CANDIDATES,
        }
    }
}
