use bloomery_cli_types::{
    BuildArgs, CheckArgs, CheckOperation, CliCommand, CliInvocation, ColorChoice, ConfigArgs,
    ConfigOperation, DEFAULT_PAGE_LIMIT, DETAIL_PAGE_LIMIT, DaemonArgs, DaemonOperation,
    DetailsArgs, DiskArgs, DiskScope, FailureArgs, InitArgs, ListArgs, SpecArgs, SpecOperation,
};
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum, error::ErrorKind};
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseErrorKind {
    DisplayHelp,
    DisplayVersion,
    Usage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    kind: ParseErrorKind,
    exit_code: u8,
    json_mode: bool,
    command: Option<&'static str>,
    message: String,
}

impl ParseError {
    pub fn kind(&self) -> ParseErrorKind {
        self.kind
    }

    pub fn exit_code(&self) -> u8 {
        self.exit_code
    }

    pub fn json_mode(&self) -> bool {
        self.json_mode
    }

    pub fn command(&self) -> Option<&'static str> {
        self.command
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

/// Parse process-style arguments into a command request without executing it.
pub fn parse_from<I, T>(arguments: I) -> Result<CliInvocation, ParseError>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let arguments = arguments
        .into_iter()
        .map(Into::into)
        .collect::<Vec<OsString>>();
    let json_mode = requests_json_output(&arguments);
    let command = command_from_arguments(&arguments);

    let parsed = RawCli::try_parse_from(arguments).map_err(|error| ParseError {
        kind: match error.kind() {
            ErrorKind::DisplayHelp => ParseErrorKind::DisplayHelp,
            ErrorKind::DisplayVersion => ParseErrorKind::DisplayVersion,
            _ => ParseErrorKind::Usage,
        },
        exit_code: error.exit_code() as u8,
        json_mode,
        command,
        message: error.to_string(),
    })?;

    Ok(CliInvocation {
        json_mode: parsed.json,
        color: parsed.color,
        no_write: parsed.no_write,
        command: parsed.command.into(),
    })
}

fn requests_json_output(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .any(|argument| argument == "--json" || argument.to_string_lossy().starts_with("--json="))
}

fn command_from_arguments(arguments: &[OsString]) -> Option<&'static str> {
    arguments
        .iter()
        .find_map(|argument| match argument.to_str()? {
            "skill" => Some("skill"),
            "test-service" => Some("test-service"),
            "check" => Some("check"),
            "build" => Some("build"),
            "disk" => Some("disk"),
            "review" => Some("review"),
            "sync" => Some("sync"),
            "init" => Some("init"),
            "config" => Some("config"),
            "spec" => Some("spec"),
            "bench" => Some("bench"),
            "daemon" => Some("daemon"),
            _ => None,
        })
}

#[derive(Debug, Parser)]
#[command(
    name = "bloomery",
    version = "0.1.0",
    about = "Workspace checks, requirements review, and lockfile synchronization"
)]
struct RawCli {
    /// Emit machine-readable JSON instead of human-readable output.
    #[arg(long, global = true)]
    json: bool,
    /// Select human-readable color: auto, always, or never.
    #[arg(
        long,
        global = true,
        value_name = "WHEN",
        default_value = "auto",
        value_parser = parse_color_choice
    )]
    color: ColorChoice,
    /// Prevent commands from mutating workspace project files.
    #[arg(long, global = true)]
    no_write: bool,
    #[command(subcommand)]
    command: RawCommand,
}

fn parse_color_choice(value: &str) -> Result<ColorChoice, String> {
    match value {
        "auto" => Ok(ColorChoice::Auto),
        "always" => Ok(ColorChoice::Always),
        "never" => Ok(ColorChoice::Never),
        other => Err(format!(
            "invalid color '{other}': expected auto, always, or never"
        )),
    }
}

#[derive(Debug, Subcommand)]
enum RawCommand {
    /// Run a command with a service executable or a single-program package directory.
    TestService {
        package: PathBuf,
        /// Maximum seconds to wait for readiness.
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        #[arg(last = true, required = true, num_args = 1..)]
        command: Vec<OsString>,
    },
    /// Share Bloomery workflows with coding agents.
    #[command(subcommand)]
    Skill(RawSkillOperation),
    /// Scaffold a new Bloomery flake from a template.
    Init(RawInitArgs),
    /// Run static validation and selected Nix checks, or retrieve retained results.
    ///
    /// CI, redirected stderr and TERM=dumb get plain stage updates and heartbeats.
    /// Set BLOOMERY_PROGRESS_INTERVAL in seconds (default 30, 0 disables plain progress).
    /// JSON suppresses all progress.
    Check(RawCheckArgs),
    /// Materialize the workspace production package derivations.
    Build(RawBuildArgs),
    /// Report the Nix store size of the Bloomery tree or one derivation.
    Disk(RawDiskArgs),
    /// Print requirements that require human review.
    Review,
    /// Synchronize locks recursively across configured sub-flakes.
    Sync {
        /// Upgrade Nix and Rust dependencies recursively, or select a comma-separated list of nix and rust.
        #[arg(
            long,
            value_name = "LIST",
            num_args = 0..=1,
            default_missing_value = "__bloomery_bare_update__",
            action = ArgAction::Set
        )]
        update: Option<String>,
        /// Minimum Rust release age (7d, 48h or 0 to disable).
        #[arg(long, requires = "update", conflicts_with = "cutoff")]
        cooldown: Option<String>,
        /// Absolute RFC3339 publication deadline for Rust updates.
        #[arg(long, requires = "update")]
        cutoff: Option<String>,
    },
    /// Read, edit, document, or upgrade .bloomery/config.toml.
    Config(RawConfigArgs),
    /// List, edit, and trace repository specification records.
    Spec(RawSpecArgs),
    /// Measure Bloomery on an idle machine.
    #[command(subcommand)]
    Bench(RawBenchOperation),
    /// Serve the opt-in machine admission daemon; needs no workspace.
    #[command(subcommand)]
    Daemon(RawDaemonOperation),
}

#[derive(Debug, Subcommand)]
enum RawSkillOperation {
    /// Print embedded skills or write each to DIR/<skill-name>/SKILL.md.
    Export {
        /// Write skill directories under DIR instead of printing Markdown.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Replace existing skill documents.
        #[arg(long)]
        force: bool,
    },
}

impl From<RawCommand> for CliCommand {
    fn from(command: RawCommand) -> Self {
        match command {
            RawCommand::TestService {
                package,
                timeout,
                command,
            } => Self::TestService {
                package,
                timeout,
                command,
            },
            RawCommand::Skill(RawSkillOperation::Export { out, force }) => {
                Self::SkillExport { out, force }
            }
            RawCommand::Init(args) => Self::Init(args.into()),
            RawCommand::Check(args) => Self::Check(args.into()),
            RawCommand::Build(args) => Self::Build(args.into()),
            RawCommand::Disk(args) => Self::Disk(args.into()),
            RawCommand::Review => Self::Review,
            RawCommand::Sync {
                update,
                cooldown,
                cutoff,
            } => Self::Sync {
                update,
                cooldown,
                cutoff,
            },
            RawCommand::Config(args) => Self::Config(args.into()),
            RawCommand::Spec(args) => Self::Spec(args.into()),
            RawCommand::Bench(RawBenchOperation::Daemon {
                checks,
                mode,
                output,
                force,
            }) => Self::BenchDaemon {
                checks,
                mode,
                output,
                force,
            },
            RawCommand::Daemon(operation) => Self::Daemon(operation.into()),
        }
    }
}

#[derive(Debug, Args)]
struct RawConfigArgs {
    #[command(subcommand)]
    operation: RawConfigOperation,
}
#[derive(Debug, Subcommand)]
enum RawConfigOperation {
    /// Read one configuration key.
    Get {
        /// Dotted key path such as checks.enable.
        key: String,
    },
    /// Set a configuration key value.
    Set {
        /// Dotted key path such as checks.enable.
        key: String,
        /// Value parsed according to the key's schema type.
        value: String,
    },
    /// Remove a configuration key.
    Unset {
        /// Dotted key path such as checks.enable.
        key: String,
    },
    /// List configuration keys.
    List {
        /// Restrict to keys whose dotted path starts with this prefix.
        #[arg(long, value_name = "KEY")]
        prefix: Option<String>,
    },
    /// Add absent recommended keys or compare recommendations.
    Upgrade {
        /// Report additions without writing.
        #[arg(long, conflicts_with = "diff")]
        dry_run: bool,
        /// Compare recommendations with the current configuration without writing.
        #[arg(long)]
        diff: bool,
    },
    /// Annotate configured keys with schema documentation.
    Document,
}

impl From<RawConfigArgs> for ConfigArgs {
    fn from(args: RawConfigArgs) -> Self {
        Self {
            operation: args.operation.into(),
        }
    }
}

impl From<RawConfigOperation> for ConfigOperation {
    fn from(operation: RawConfigOperation) -> Self {
        match operation {
            RawConfigOperation::Get { key } => Self::Get { key },
            RawConfigOperation::Set { key, value } => Self::Set { key, value },
            RawConfigOperation::Unset { key } => Self::Unset { key },
            RawConfigOperation::List { prefix } => Self::List { prefix },
            RawConfigOperation::Upgrade { dry_run, diff } => Self::Upgrade { dry_run, diff },
            RawConfigOperation::Document => Self::Document,
        }
    }
}

#[derive(Debug, Subcommand)]
enum RawBenchOperation {
    /// Compare concurrent checks from the Bloomery repository on Linux.
    Daemon {
        /// Number of concurrent checks.
        #[arg(long)]
        checks: std::num::NonZeroUsize,
        #[arg(long, value_parser = ["native", "daemon", "both"])]
        mode: String,
        /// Allow other checks or high load.
        #[arg(long)]
        force: bool,
        /// New directory for report.toml and logs.
        output: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum RawDaemonOperation {
    /// Serve machine-wide admission on a Unix socket until SIGTERM or SIGINT.
    Serve {
        /// Socket path; defaults to BLOOMERY_DAEMON_SOCKET.
        #[arg(long, value_name = "PATH")]
        socket: Option<PathBuf>,
        /// Daemon configuration file; defaults apply without one.
        #[arg(long, value_name = "PATH")]
        config: Option<PathBuf>,
    },
    /// Print the daemon's live state as a read-only snapshot.
    Status {
        /// Socket path; defaults to BLOOMERY_DAEMON_SOCKET.
        #[arg(long, value_name = "PATH")]
        socket: Option<PathBuf>,
    },
}

impl From<RawDaemonOperation> for DaemonArgs {
    fn from(operation: RawDaemonOperation) -> Self {
        let operation = match operation {
            RawDaemonOperation::Serve { socket, config } => {
                DaemonOperation::Serve { socket, config }
            }
            RawDaemonOperation::Status { socket } => DaemonOperation::Status { socket },
        };
        Self { operation }
    }
}

#[derive(Debug, Args)]
struct RawSpecArgs {
    #[command(subcommand)]
    operation: RawSpecOperation,
}

#[derive(Debug, Subcommand)]
enum RawSpecOperation {
    /// List requirement records.
    List {
        /// Only requirements awaiting implementation.
        #[arg(long)]
        planned: bool,
        /// Restrict to one area identifier.
        #[arg(long, value_name = "AREA")]
        area: Option<String>,
        /// Restrict to one feature identifier.
        #[arg(long, value_name = "FEATURE")]
        feature: Option<String>,
        /// Restrict to one requirement group.
        #[arg(long, value_name = "GROUP")]
        group: Option<String>,
    },
    /// Show one requirement record.
    Show {
        /// Full requirement ID.
        id: String,
    },
    /// Create a requirement record.
    Add {
        /// Full requirement ID; its segments derive the target file.
        id: String,
        /// Human-readable record title.
        #[arg(long, value_name = "TITLE")]
        title: String,
        /// EARS clause as a TOML inline table.
        #[arg(long, value_name = "TOML")]
        ears: String,
        /// Feature-relative design path with an optional anchor.
        #[arg(long, value_name = "PATH")]
        design: Option<String>,
        /// Mark the record as human-reviewed instead of automated.
        #[arg(long)]
        manual: bool,
    },
    /// Replace one field of a requirement record.
    Set {
        /// Full requirement ID.
        id: String,
        /// Field to replace: title, manual, design, or ears.
        field: String,
        /// New field value.
        value: String,
    },
    /// Delete a requirement record.
    Remove {
        /// Full requirement ID.
        id: String,
    },
    /// Report the tests statically tied to one or more requirements.
    Trace {
        /// Full requirement IDs.
        #[arg(required_unless_present = "report", conflicts_with = "report", num_args = 1.., value_name = "ID")]
        ids: Vec<String>,
        /// Return the complete versioned static report without executing checks.
        #[arg(long)]
        report: bool,
        /// Explicit Rust analysis context as JSON; requires --report.
        #[arg(long, requires = "report", conflicts_with = "ids", value_name = "JSON")]
        rust_cfg: Option<String>,
    },
    /// Report discovered tests that are not tied to any requirement.
    Candidates,
}

impl From<RawSpecArgs> for SpecArgs {
    fn from(args: RawSpecArgs) -> Self {
        Self {
            operation: args.operation.into(),
        }
    }
}

impl From<RawSpecOperation> for SpecOperation {
    fn from(operation: RawSpecOperation) -> Self {
        match operation {
            RawSpecOperation::List {
                planned,
                area,
                feature,
                group,
            } => Self::List {
                planned,
                area,
                feature,
                group,
            },
            RawSpecOperation::Show { id } => Self::Show { id },
            RawSpecOperation::Add {
                id,
                title,
                ears,
                design,
                manual,
            } => Self::Add {
                id,
                title,
                ears,
                design,
                manual,
            },
            RawSpecOperation::Set { id, field, value } => Self::Set { id, field, value },
            RawSpecOperation::Remove { id } => Self::Remove { id },
            RawSpecOperation::Trace {
                report: true,
                rust_cfg,
                ..
            } => Self::TraceReport { rust_cfg },
            RawSpecOperation::Trace { ids, .. } => Self::Trace { ids },
            RawSpecOperation::Candidates => Self::Candidates,
        }
    }
}

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
struct RawDiskArgs {
    /// Derivation to measure: a flake output attribute path or a Nix store path.
    derivation: Option<String>,
    /// Select the runtime packages, the build checks, or both.
    #[arg(
        long = "scope",
        value_name = "SCOPE",
        value_enum,
        default_value = "all",
        conflicts_with = "derivation"
    )]
    scope: RawDiskScope,
    /// Select a Nix system for a full-tree measurement; may be repeated.
    #[arg(
        long = "system",
        value_name = "SYSTEM",
        action = ArgAction::Append,
        conflicts_with = "derivation"
    )]
    systems: Vec<String>,
    #[command(subcommand)]
    operation: Option<RawDiskOperation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum RawDiskScope {
    All,
    Runtime,
    Build,
}

impl From<RawDiskScope> for DiskScope {
    fn from(scope: RawDiskScope) -> Self {
        match scope {
            RawDiskScope::All => Self::All,
            RawDiskScope::Runtime => Self::Runtime,
            RawDiskScope::Build => Self::Build,
        }
    }
}

#[derive(Debug, Subcommand)]
enum RawDiskOperation {
    /// Render the category tree instead of the size summary.
    Tree(RawDiskTreeArgs),
}

#[derive(Debug, Args)]
struct RawDiskTreeArgs {
    /// Derivation to measure: a flake output attribute path or a Nix store path.
    derivation: Option<String>,
    /// Select the runtime packages, the build checks, or both.
    #[arg(
        long = "scope",
        value_name = "SCOPE",
        value_enum,
        default_value = "all",
        conflicts_with = "derivation"
    )]
    scope: RawDiskScope,
    /// Select a Nix system for a full-tree measurement; may be repeated.
    #[arg(
        long = "system",
        value_name = "SYSTEM",
        action = ArgAction::Append,
        conflicts_with = "derivation"
    )]
    systems: Vec<String>,
}

impl From<RawDiskArgs> for DiskArgs {
    fn from(args: RawDiskArgs) -> Self {
        match args.operation {
            Some(RawDiskOperation::Tree(tree)) => Self {
                tree: true,
                scope: tree.scope.into(),
                derivation: tree.derivation,
                systems: bloomery_system_name::deduplicate_systems(&tree.systems),
            },
            None => Self {
                tree: false,
                scope: args.scope.into(),
                derivation: args.derivation,
                systems: bloomery_system_name::deduplicate_systems(&args.systems),
            },
        }
    }
}

#[derive(Debug, Args)]
struct RawInitArgs {
    /// Target directory; defaults to the current working directory.
    directory: Option<PathBuf>,
    /// Template to scaffold (basic, axum, topcoat or nix). Defaults to basic.
    #[arg(long, value_name = "NAME")]
    template: Option<String>,
    /// Overwrite files in a non-empty target directory.
    #[arg(long)]
    force: bool,
}

impl From<RawInitArgs> for InitArgs {
    fn from(args: RawInitArgs) -> Self {
        Self {
            directory: args.directory,
            template: args.template,
            force: args.force,
        }
    }
}

#[derive(Debug, Args)]
struct RawBuildArgs {
    /// Select packages by exact name or case-sensitive * and ? glob.
    #[arg(long = "package", value_name = "ID_OR_GLOB", action = ArgAction::Append)]
    packages: Vec<String>,

    /// Select a Nix system; may be repeated.
    #[arg(long = "system", value_name = "SYSTEM", action = ArgAction::Append)]
    systems: Vec<String>,

    /// Run the default check suite before realizing packages.
    #[arg(long)]
    check: bool,
}

impl From<RawBuildArgs> for BuildArgs {
    fn from(args: RawBuildArgs) -> Self {
        Self {
            packages: args.packages,
            systems: args.systems,
            check: args.check,
        }
    }
}

#[derive(Debug, Args)]
struct RawCheckArgs {
    #[command(subcommand)]
    operation: Option<RawCheckOperation>,

    /// Select checks by exact ID or case-sensitive * and ? glob.
    #[arg(long = "check", value_name = "ID_OR_GLOB", action = ArgAction::Append)]
    selectors: Vec<String>,

    /// Select a Nix system; may be repeated.
    #[arg(long = "system", value_name = "SYSTEM", action = ArgAction::Append)]
    systems: Vec<String>,

    /// Maximum concurrent jobs shared by static tasks, planning and the batch (one job),
    /// and profiling (one job per process). Nix controls builder concurrency.
    #[arg(long, value_name = "N")]
    jobs: Option<usize>,

    /// Stop admitting checks after the first observed check failure.
    #[arg(long)]
    fail_fast: bool,

    /// Print retained failure details after the text summary (default in CI).
    #[arg(long, conflicts_with = "no_failure_details")]
    failure_details: bool,
    /// Suppress retained failure details even in CI.
    #[arg(long)]
    no_failure_details: bool,
    /// Maximum failures to expand (default 20).
    #[arg(long, value_name = "N")]
    failure_details_limit: Option<std::num::NonZeroUsize>,
    /// Maximum log lines per failure (default 400).
    #[arg(long, value_name = "N")]
    failure_details_lines: Option<std::num::NonZeroUsize>,
    /// Maximum bytes per expanded failure (default 65536).
    #[arg(long, value_name = "N")]
    failure_details_bytes: Option<std::num::NonZeroUsize>,

    /// Run without reading or recording output cutoff results.
    #[arg(long)]
    no_cutoff: bool,

    /// Initialize enabled duration budgets by rebuilding cached selected checks.
    #[arg(long)]
    init_durations: bool,
    /// Refresh enabled evaluation budgets for selected project checks.
    #[arg(long)]
    init_eval_costs: bool,

    /// Override evaluation budgets. Local runs enforce measured checks. Nonempty CI except 0 or false and initialization require full enforcement.
    #[arg(long, value_name = "enforce|report|off")]
    eval_costs: Option<bloomery_cli_types::EvalCosts>,
}

impl From<RawCheckArgs> for CheckArgs {
    fn from(args: RawCheckArgs) -> Self {
        Self {
            operation: args.operation.map(Into::into),
            selectors: args.selectors,
            systems: args.systems,
            jobs: args.jobs,
            fail_fast: args.fail_fast,
            failure_details: (args.failure_details || args.no_failure_details)
                .then_some(args.failure_details),
            failure_details_limit: args.failure_details_limit,
            failure_details_lines: args.failure_details_lines,
            failure_details_bytes: args.failure_details_bytes,
            no_cutoff: args.no_cutoff,
            init_durations: args.init_durations,
            init_eval_costs: args.init_eval_costs,
            eval_costs: args.eval_costs,
        }
    }
}

#[derive(Debug, Subcommand)]
enum RawCheckOperation {
    /// List selectable check IDs without running them.
    List(RawListArgs),
    /// Page through failures from a retained run.
    Failures(RawFailureArgs),
    /// List inactive requirements and uncertain ignores from a retained run.
    Evidence(RawFailureArgs),
    /// Retrieve the retained details for one failure ID.
    Details(RawDetailsArgs),
    /// List local flake evidence or hunt Rust tests with --repeat N --check GLOB.
    Flakes {
        /// Build N shuffled variants per selected test check.
        #[arg(long, requires = "check", conflicts_with_all = ["limit", "offset"])]
        repeat: Option<u32>,
        /// Select Rust test checks by ID or glob.
        #[arg(long, requires = "repeat")]
        check: Option<String>,
        /// Start with this seed (use --repeat 1 to replay).
        #[arg(long, requires = "repeat")]
        seed: Option<u64>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = DEFAULT_PAGE_LIMIT)]
        limit: usize,
    },
    /// Show the slowest builds in a retained check run.
    Timings {
        /// Retained run ID (defaults to the latest completed run).
        #[arg(long)]
        run: Option<String>,
        /// Rank individual Rust and Playwright tests.
        #[arg(long, conflicts_with = "binaries")]
        tests: bool,
        /// Rank Rust test binaries and Playwright suites.
        #[arg(long)]
        binaries: bool,
        /// Maximum number of measurements to show.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Retrieve retained per-crate code-health scores.
    Health(RawHealthArgs),
}

impl From<RawCheckOperation> for CheckOperation {
    fn from(operation: RawCheckOperation) -> Self {
        match operation {
            RawCheckOperation::List(args) => Self::List(args.into()),
            RawCheckOperation::Failures(args) => Self::Failures(args.into()),
            RawCheckOperation::Evidence(args) => Self::Evidence(args.into()),
            RawCheckOperation::Details(args) => Self::Details(args.into()),
            RawCheckOperation::Flakes {
                repeat: Some(repeat),
                check: Some(check),
                seed,
                ..
            } => Self::Hunt {
                check,
                repeat,
                seed,
            },
            RawCheckOperation::Flakes { offset, limit, .. } => Self::Flakes { offset, limit },
            RawCheckOperation::Timings {
                run,
                limit,
                tests,
                binaries,
            } => {
                use bloomery_cli_types::TimingView;
                let view = if tests {
                    TimingView::Tests
                } else if binaries {
                    TimingView::Binaries
                } else {
                    TimingView::Checks
                };
                Self::Timings(bloomery_cli_types::TimingsArgs { run, limit, view })
            }
            RawCheckOperation::Health(args) => match args.operation {
                Some(RawHealthSubcommand::Update(update)) => Self::HealthUpdate(update.into()),
                None => Self::Health(args.into()),
            },
        }
    }
}

#[derive(Debug, Args)]
struct RawHealthArgs {
    #[command(subcommand)]
    operation: Option<RawHealthSubcommand>,
    /// Select a completed run; defaults to the latest completed run.
    #[arg(long)]
    run: Option<String>,
    /// Zero-based crate offset.
    #[arg(long, default_value_t = 0)]
    offset: usize,
    /// Maximum number of crate summaries to return.
    #[arg(long, default_value_t = DEFAULT_PAGE_LIMIT)]
    limit: usize,
}

impl From<RawHealthArgs> for bloomery_cli_types::HealthArgs {
    fn from(args: RawHealthArgs) -> Self {
        Self {
            run: args.run,
            offset: args.offset,
            limit: args.limit,
        }
    }
}

#[derive(Debug, Subcommand)]
enum RawHealthSubcommand {
    /// Replace the configured baseline with a reviewed current measurement.
    Update(RawHealthUpdateArgs),
}

#[derive(Debug, Args)]
struct RawHealthUpdateArgs {
    /// Select a completed run; defaults to the latest completed run.
    #[arg(long)]
    run: Option<String>,
}

impl From<RawHealthUpdateArgs> for bloomery_cli_types::HealthUpdateArgs {
    fn from(args: RawHealthUpdateArgs) -> Self {
        Self { run: args.run }
    }
}

#[derive(Debug, Args)]
struct RawListArgs {
    /// Filter IDs by exact selector or case-sensitive * and ? glob.
    #[arg(long = "check", value_name = "ID_OR_GLOB", action = ArgAction::Append)]
    selectors: Vec<String>,
    /// Select a Nix system; may be repeated.
    #[arg(long = "system", value_name = "SYSTEM", action = ArgAction::Append)]
    systems: Vec<String>,
    /// Zero-based ID offset.
    #[arg(long, default_value_t = 0)]
    offset: usize,
    /// Maximum number of IDs to return.
    #[arg(long, default_value_t = DEFAULT_PAGE_LIMIT)]
    limit: usize,
}

impl From<RawListArgs> for ListArgs {
    fn from(args: RawListArgs) -> Self {
        Self {
            selectors: args.selectors,
            systems: args.systems,
            offset: args.offset,
            limit: args.limit,
        }
    }
}

#[derive(Debug, Args)]
struct RawFailureArgs {
    /// Retained run ID; omitted selects the latest completed run.
    #[arg(long, value_name = "RUN")]
    run: Option<String>,
    /// Zero-based record offset.
    #[arg(long, default_value_t = 0)]
    offset: usize,
    /// Maximum number of records to return.
    #[arg(long, default_value_t = DEFAULT_PAGE_LIMIT)]
    limit: usize,
}

impl From<RawFailureArgs> for FailureArgs {
    fn from(args: RawFailureArgs) -> Self {
        Self {
            run: args.run,
            offset: args.offset,
            limit: args.limit,
        }
    }
}

#[derive(Debug, Args)]
struct RawDetailsArgs {
    /// Failure ID such as f1.
    failure: String,
    /// Retained run ID; omitted selects the latest completed run.
    #[arg(long, value_name = "RUN")]
    run: Option<String>,
    /// Zero-based detail-record offset; omitted selects a failure-focused excerpt.
    #[arg(long)]
    offset: Option<usize>,
    /// Maximum number of display records to return.
    #[arg(long, default_value_t = DETAIL_PAGE_LIMIT)]
    limit: usize,
}

impl From<RawDetailsArgs> for DetailsArgs {
    fn from(args: RawDetailsArgs) -> Self {
        Self {
            failure: args.failure,
            run: args.run,
            offset: args.offset,
            limit: args.limit,
        }
    }
}

/// Command paths declared by the parser, for checking documentation coverage.
pub fn command_paths() -> Vec<String> {
    use clap::CommandFactory;

    fn visit(parent: &clap::Command, prefix: &str, paths: &mut Vec<String>) {
        for command in parent.get_subcommands() {
            let path = format!("{prefix}{}", command.get_name());
            visit(command, &format!("{path} "), paths);
            paths.push(path);
        }
    }

    // Clap adds the help command when building the parser.
    let mut paths = vec!["help".to_owned()];
    visit(&RawCli::command(), "", &mut paths);
    paths
}

#[cfg(test)]
mod tests {
    use super::{CheckOperation, CliCommand, parse_from};

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-037"))]
    fn documentation_catalog_matches_parser_paths() {
        let mut parsed = super::command_paths();
        let mut catalog = bloomery_command_paths::COMMAND_PATHS.to_vec();
        parsed.sort();
        catalog.sort();
        assert_eq!(parsed, catalog);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-035"))]
    fn daemon_benchmark_requires_positive_count_and_known_policy() {
        let parse = |count, mode| {
            parse_from([
                "bloomery", "bench", "daemon", "--checks", count, "--mode", mode, "--force",
                "results",
            ])
        };
        for policy in ["native", "daemon", "both"] {
            assert!(matches!(parse("6",policy).unwrap().command,
                CliCommand::BenchDaemon { checks, mode, output, force:true }
                if checks.get()==6 && mode==policy && output==std::path::Path::new("results")));
        }
        assert!(parse("0", "both").is_err());
        assert!(parse("1", "unknown").is_err());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-033"))]
    fn failure_detail_options() {
        for (flag, enabled) in [("--failure-details", true), ("--no-failure-details", false)] {
            let invocation = parse_from([
                "bloomery",
                "check",
                flag,
                "--failure-details-limit",
                "2",
                "--failure-details-lines",
                "3",
                "--failure-details-bytes",
                "4",
            ])
            .unwrap();
            let CliCommand::Check(args) = invocation.command else {
                panic!("expected check")
            };
            assert_eq!(args.failure_details, Some(enabled));
            assert_eq!(args.failure_details_limit.unwrap().get(), 2);
            assert_eq!(args.failure_details_lines.unwrap().get(), 3);
            assert_eq!(args.failure_details_bytes.unwrap().get(), 4);
        }
        assert!(
            parse_from([
                "bloomery",
                "check",
                "--failure-details",
                "--no-failure-details"
            ])
            .is_err()
        );
        assert!(parse_from(["bloomery", "check", "--failure-details-lines", "0"]).is_err());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-009"))]
    fn cutoff_flag_preserves_selection() {
        let invocation =
            parse_from(["bloomery", "check", "--no-cutoff", "--check", "*:runtime"]).unwrap();
        let CliCommand::Check(args) = invocation.command else {
            panic!("expected check")
        };
        assert!(args.no_cutoff);
        assert_eq!(args.selectors, ["*:runtime"]);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-027"))]
    fn evidence_accepts_retained_run_and_offset() {
        let invocation = parse_from([
            "bloomery", "check", "evidence", "--run", "r123", "--offset", "400",
        ])
        .unwrap();
        let CliCommand::Check(check) = invocation.command else {
            panic!("expected check")
        };
        let Some(CheckOperation::Evidence(args)) = check.operation else {
            panic!("expected evidence")
        };
        assert_eq!(args.run.as_deref(), Some("r123"));
        assert_eq!(args.offset, 400);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-003"))]
    fn timings_defaults_and_overrides() {
        assert!(parse_from(["bloomery", "check", "timings", "--tests", "--binaries"]).is_err());
        for (flags, run, limit) in [
            (vec![], None, 20),
            (vec!["--run", "r1", "--limit", "3", "--json"], Some("r1"), 3),
        ] {
            let args = ["bloomery", "check", "timings"].into_iter().chain(flags);
            let invocation = parse_from(args).unwrap();
            assert_eq!(invocation.json_mode, run.is_some());
            let CliCommand::Check(check) = invocation.command else {
                panic!("expected check")
            };
            let Some(CheckOperation::Timings(args)) = check.operation else {
                panic!("expected timings")
            };
            assert_eq!(args.run.as_deref(), run);
            assert_eq!(args.limit, limit);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-032"))]
    fn daemon_serve_parses_socket_and_config() {
        use bloomery_cli_types::{DaemonArgs, DaemonOperation};
        use std::path::PathBuf;
        let parsed = |args: &[&str]| match parse_from(args.iter().copied()).unwrap().command {
            CliCommand::Daemon(DaemonArgs { operation }) => operation,
            other => panic!("expected daemon, got {other:?}"),
        };
        assert_eq!(
            parsed(&["bloomery", "daemon", "serve"]),
            DaemonOperation::Serve {
                socket: None,
                config: None,
            }
        );
        assert_eq!(
            parsed(&[
                "bloomery",
                "daemon",
                "serve",
                "--socket",
                "/run/s",
                "--config",
                "/etc/d.toml"
            ]),
            DaemonOperation::Serve {
                socket: Some(PathBuf::from("/run/s")),
                config: Some(PathBuf::from("/etc/d.toml")),
            }
        );
        assert!(super::command_paths().contains(&"daemon serve".to_owned()));
        assert!(parse_from(["bloomery", "daemon"]).is_err());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-034"))]
    fn daemon_status_parses_its_socket() {
        use bloomery_cli_types::{DaemonArgs, DaemonOperation};
        use std::path::PathBuf;
        let parsed = |args: &[&str]| match parse_from(args.iter().copied()).unwrap().command {
            CliCommand::Daemon(DaemonArgs { operation }) => operation,
            other => panic!("expected daemon, got {other:?}"),
        };
        assert_eq!(
            parsed(&["bloomery", "daemon", "status"]),
            DaemonOperation::Status { socket: None }
        );
        assert_eq!(
            parsed(&["bloomery", "daemon", "status", "--socket", "/run/s"]),
            DaemonOperation::Status {
                socket: Some(PathBuf::from("/run/s"))
            }
        );
        assert!(super::command_paths().contains(&"daemon status".to_owned()));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-038"))]
    fn test_service_preserves_command_flags() {
        let parsed =
            parse_from(["bloomery", "test-service", "pkg", "--", "program", "--json"]).unwrap();
        assert!(!parsed.json_mode);
        assert_eq!(
            parsed.command,
            CliCommand::TestService {
                package: "pkg".into(),
                timeout: 60,
                command: vec!["program".into(), "--json".into()]
            }
        );
        assert!(parse_from(["bloomery", "test-service", "pkg"]).is_err());
    }
}
