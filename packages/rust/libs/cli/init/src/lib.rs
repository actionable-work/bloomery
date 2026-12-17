//! `bloomery init`: scaffold a new Bloomery flake and Rust workspace.

mod template;

use bloomery_sync::{CommandRunner, SystemCommandRunner, UpdateSelection};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub use template::TEMPLATE_NAMES;

/// A resolved init request.
#[derive(Debug, Clone)]
pub struct InitRequest {
    pub directory: PathBuf,
    pub template: Option<String>,
    pub force: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitErrorKind {
    Usage,
    Operational,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitError {
    kind: InitErrorKind,
    message: String,
}

impl InitError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            kind: InitErrorKind::Usage,
            message: message.into(),
        }
    }

    pub fn operational(message: impl Into<String>) -> Self {
        Self {
            kind: InitErrorKind::Operational,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> InitErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn exit_code(&self) -> u8 {
        match self.kind {
            InitErrorKind::Usage => 2,
            InitErrorKind::Operational => 1,
        }
    }
}

impl fmt::Display for InitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for InitError {}

/// The outcome of a successful scaffold and lock pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitReport {
    pub directory: PathBuf,
    pub template: String,
    pub created: Vec<PathBuf>,
    pub lockfiles: Vec<String>,
}

/// The tool preflight and lock stage, injectable for tests.
pub trait LockStage {
    fn missing_tools(&self) -> Vec<&'static str>;

    fn lock<O: Write, E: Write>(
        &mut self,
        root: &Path,
        stdout: &mut O,
        stderr: &mut E,
    ) -> Result<Vec<String>, InitError>;
}

/// Production lock stage that reuses the `bloomery sync` reconciliation.
pub struct SyncLockStage<R> {
    pub runner: R,
}

impl SyncLockStage<SystemCommandRunner> {
    pub fn system() -> Self {
        Self {
            runner: SystemCommandRunner,
        }
    }
}

/// Adds an explicit path flake reference to init's Nix update command.
///
/// Nix otherwise treats a flake inside a Git worktree as a Git source and
/// excludes untracked scaffold files from its view.
struct InitCommandRunner<'runner, R> {
    runner: &'runner mut R,
}

impl<R: CommandRunner> CommandRunner for InitCommandRunner<'_, R> {
    fn is_available(&self, executable: &str) -> bool {
        self.runner.is_available(executable)
    }

    fn run(
        &mut self,
        executable: &std::ffi::OsStr,
        arguments: &[std::ffi::OsString],
        working_directory: &Path,
    ) -> io::Result<bloomery_sync::CommandOutput> {
        let is_flake_update = executable == std::ffi::OsStr::new("nix")
            && arguments.len() == 2
            && arguments[0] == "flake"
            && arguments[1] == "update";
        if !is_flake_update {
            return self.runner.run(executable, arguments, working_directory);
        }

        let mut path_arguments = arguments.to_vec();
        path_arguments.push(std::ffi::OsString::from("--flake"));
        path_arguments.push(path_flake_url(working_directory)?);
        self.runner
            .run(executable, &path_arguments, working_directory)
    }
}

fn path_flake_url(root: &Path) -> io::Result<std::ffi::OsString> {
    let absolute_root = root.canonicalize()?;
    let path = absolute_root.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Nix flake path is not valid UTF-8: {}",
                absolute_root.display()
            ),
        )
    })?;
    let mut encoded_path = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            encoded_path.push(char::from(byte));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            encoded_path.push('%');
            encoded_path.push(char::from(HEX[(byte >> 4) as usize]));
            encoded_path.push(char::from(HEX[(byte & 0x0f) as usize]));
        }
    }
    Ok(std::ffi::OsString::from(format!("path:{encoded_path}")))
}

impl<R: CommandRunner> LockStage for SyncLockStage<R> {
    fn missing_tools(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if !self.runner.is_available("cargo") {
            missing.push("cargo");
        }
        if !self.runner.is_available("nix") {
            missing.push("nix");
        }
        missing
    }

    fn lock<O: Write, E: Write>(
        &mut self,
        root: &Path,
        stdout: &mut O,
        stderr: &mut E,
    ) -> Result<Vec<String>, InitError> {
        let mut runner = InitCommandRunner {
            runner: &mut self.runner,
        };
        let report =
            bloomery_sync::run(root, &UpdateSelection::All, &mut runner, stdout, stderr)
                .map_err(|error| InitError::operational(format!("lock stage failed: {error}")))?;
        Ok(report.reconciled_locks)
    }
}

/// Scaffolds the selected template into the target and locks the workspace.
pub fn run<L: LockStage, O: Write, E: Write>(
    request: &InitRequest,
    lock: &mut L,
    stdout: &mut O,
    stderr: &mut E,
) -> Result<InitReport, InitError> {
    let template = template::resolve(request.template.as_deref())?;
    let project = project_name(&request.directory)?;
    guard_target(
        &request.directory,
        request.force,
        template,
        &project,
        stderr,
    )?;
    let mut missing = lock.missing_tools();
    if !template::files(template).any(|(path, _)| path == "Cargo.toml")
        && !request.directory.join("Cargo.toml").is_file()
    {
        missing.retain(|tool| *tool != "cargo");
    }
    if !missing.is_empty() {
        return Err(InitError::operational(format!(
            "required executable(s) not found on PATH: {}",
            missing.join(", ")
        )));
    }
    let created = scaffold(&request.directory, template, &project)?;
    let lockfiles = lock.lock(&request.directory, stdout, stderr)?;
    Ok(InitReport {
        directory: request.directory.clone(),
        template: template.to_owned(),
        created,
        lockfiles,
    })
}

fn project_name(target: &Path) -> Result<String, InitError> {
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            InitError::usage("target directory has no usable name to derive a project name")
        })?;
    let normalized: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let valid = normalized
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && normalized
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_');
    if !valid {
        return Err(InitError::usage(format!(
            "cannot derive a valid Cargo package name from '{name}'"
        )));
    }
    Ok(normalized)
}

fn guard_target<W: Write>(
    target: &Path,
    force: bool,
    template: &'static str,
    project: &str,
    stderr: &mut W,
) -> Result<(), InitError> {
    if force {
        return Ok(());
    }
    if path_exists(target) && !is_directory(target) {
        return refuse_template_collision(target, stderr);
    }
    for (relative, _) in template::files(template) {
        let relative = relative.replace("{{project}}", project);
        if template_path_collides(target, &relative) {
            return refuse_template_collision(target, stderr);
        }
    }
    Ok(())
}

/// A template path collides when the path itself already exists or when an
/// ancestor below the target exists as something other than a directory.
fn template_path_collides(target: &Path, relative: &str) -> bool {
    if path_exists(&target.join(relative)) {
        return true;
    }
    let relative = Path::new(relative);
    let mut ancestor = relative.parent();
    while let Some(component) = ancestor {
        if component.as_os_str().is_empty() {
            break;
        }
        let path = target.join(component);
        if path_exists(&path) && !is_directory(&path) {
            return true;
        }
        ancestor = component.parent();
    }
    false
}

/// `symlink_metadata` so a broken symlink still counts as an existing path.
fn path_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// `metadata` follows symlinks, so a symlink to a directory is a directory.
fn is_directory(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false)
}

fn refuse_template_collision<W: Write>(target: &Path, stderr: &mut W) -> Result<(), InitError> {
    writeln!(
        stderr,
        "warning: target '{}' already contains a path the template will write; use --force to overwrite",
        target.display()
    )
    .map_err(|error| InitError::operational(error.to_string()))?;
    Err(InitError::operational(format!(
        "refusing to scaffold over existing template paths in '{}'",
        target.display()
    )))
}

fn scaffold(root: &Path, template: &'static str, project: &str) -> Result<Vec<PathBuf>, InitError> {
    std::fs::create_dir_all(root).map_err(|error| {
        InitError::operational(format!("unable to create '{}': {error}", root.display()))
    })?;
    let mut created = Vec::new();
    for (relative, content) in template::files(template) {
        let relative = relative.replace("{{project}}", project);
        let rendered = content.replace("{{project}}", project);
        let path = root.join(&relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                InitError::operational(format!("unable to create '{}': {error}", parent.display()))
            })?;
        }
        std::fs::write(&path, rendered).map_err(|error| {
            InitError::operational(format!("unable to write '{}': {error}", path.display()))
        })?;
        created.push(PathBuf::from(relative));
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::{InitError, InitRequest, LockStage, SyncLockStage, TEMPLATE_NAMES, run};
    use bloomery_sync::{CommandOutput, CommandRunner};
    use std::collections::BTreeMap;
    use std::ffi::{OsStr, OsString};
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "bloomery-init-{tag}-{}-{suffix}",
            std::process::id()
        ))
    }

    fn request(root: &Path, template: Option<&str>, force: bool) -> InitRequest {
        InitRequest {
            directory: root.to_path_buf(),
            template: template.map(str::to_owned),
            force,
        }
    }

    #[derive(Default)]
    struct FakeLock {
        missing: Vec<&'static str>,
        fail: bool,
        locked: bool,
        files_present_at_lock: bool,
    }

    impl LockStage for FakeLock {
        fn missing_tools(&self) -> Vec<&'static str> {
            self.missing.clone()
        }

        fn lock<O: Write, E: Write>(
            &mut self,
            root: &Path,
            _stdout: &mut O,
            _stderr: &mut E,
        ) -> Result<Vec<String>, InitError> {
            self.locked = true;
            self.files_present_at_lock =
                root.join("Cargo.toml").is_file() && root.join("flake.nix").is_file();
            if self.fail {
                return Err(InitError::operational("lock stage failed: simulated"));
            }
            Ok(vec![
                "Cargo.lock".to_owned(),
                "bloomery.lock".to_owned(),
                "flake.lock".to_owned(),
            ])
        }
    }

    fn template_files(name: &'static str) -> BTreeMap<&'static str, &'static str> {
        super::template::files(name).collect()
    }

    fn workspace_dependencies_disable_defaults(manifest: &str) -> bool {
        let mut in_workspace_dependencies = false;
        let mut found_dependency = false;

        for line in manifest.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                if in_workspace_dependencies {
                    break;
                }
                in_workspace_dependencies = trimmed == "[workspace.dependencies]";
                continue;
            }
            if !in_workspace_dependencies {
                continue;
            }

            let starts_dependency = !line.starts_with(' ')
                && !line.starts_with('\t')
                && !trimmed.starts_with(']')
                && trimmed.contains(" = ");
            if starts_dependency {
                found_dependency = true;
                if !trimmed.contains("default-features = false") {
                    return false;
                }
            }
        }

        found_dependency
    }

    fn member_dependencies_inherit_workspace(manifest: &str) -> bool {
        let mut in_dependencies = false;
        for line in manifest.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_dependencies = trimmed == "[dependencies]";
                continue;
            }
            if in_dependencies
                && !line.starts_with(' ')
                && !line.starts_with('\t')
                && trimmed.contains(" = ")
                && !trimmed.contains("workspace = true")
            {
                return false;
            }
        }
        true
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-004"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-009"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-010"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-001"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-009"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-010"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-014"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-015"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-023"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-004"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-008"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-OUTPUT-003"))]
    fn scaffolds_the_basic_template_into_a_missing_target() {
        let root = temp_root("basic");
        let target = root.join("app");
        let mut lock = FakeLock::default();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let report = run(
            &request(&target, None, false),
            &mut lock,
            &mut stdout,
            &mut stderr,
        )
        .expect("init succeeds");
        assert_eq!(report.template, "basic");
        assert!(report.lockfiles.contains(&"Cargo.lock".to_owned()));
        assert!(!report.created.is_empty());
        assert!(lock.locked);
        assert!(lock.files_present_at_lock, "lock runs after scaffolding");
        let manifest = std::fs::read_to_string(target.join("Cargo.toml")).expect("manifest");
        assert!(!manifest.contains("{{project}}"));
        assert!(manifest.contains("packages/rust/app"));
        assert!(target.join("packages/rust/app_core/src/lib.rs").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-005"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-002"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-016"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-017"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-024"))]
    fn scaffolds_the_axum_template() {
        let root = temp_root("axum");
        let target = root.join("app");
        let mut lock = FakeLock::default();
        let report = run(
            &request(&target, Some("axum"), false),
            &mut lock,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("init succeeds");
        assert_eq!(report.template, "axum");
        assert!(target.join("packages/rust/app_server/src/lib.rs").is_file());
        assert!(target.join("packages/rust/app/src/main.rs").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-006"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-018"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-019"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-020"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-025"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-026"))]
    fn scaffolds_the_topcoat_template() {
        let root = temp_root("topcoat");
        let target = root.join("app");
        let mut lock = FakeLock::default();
        let report = run(
            &request(&target, Some("topcoat"), false),
            &mut lock,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("init succeeds");
        assert_eq!(report.template, "topcoat");
        assert!(target.join("packages/rust/app_ui/src/lib.rs").is_file());
        assert!(target.join("packages/rust/app_server/src/lib.rs").is_file());
        assert!(target.join("packages/rust/app/src/main.rs").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-003"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-007"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-007"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-OUTPUT-005"))]
    fn unknown_template_is_a_usage_error_without_writing() {
        let root = temp_root("unknown-template");
        let mut lock = FakeLock::default();
        let error = run(
            &request(&root, Some("nope"), false),
            &mut lock,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect_err("unknown template");
        assert_eq!(error.kind(), super::InitErrorKind::Usage);
        assert_eq!(error.exit_code(), 2);
        assert!(!lock.locked);
        assert!(!root.exists());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-011"))]
    fn invalid_project_name_fails_before_writing() {
        let root = temp_root("invalid-name");
        let target = root.join("!!!");
        let mut lock = FakeLock::default();
        let error = run(
            &request(&target, None, false),
            &mut lock,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect_err("invalid name");
        assert_eq!(error.exit_code(), 2);
        assert!(!root.exists());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-005"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-OUTPUT-006"))]
    fn existing_template_path_warns_and_refuses_without_force() {
        let root = temp_root("collision");
        std::fs::create_dir_all(&root).expect("target");
        std::fs::write(root.join("flake.nix"), "stale").expect("existing template path");
        let mut lock = FakeLock::default();
        let mut stderr = Vec::new();
        let error = run(
            &request(&root, None, false),
            &mut lock,
            &mut Vec::new(),
            &mut stderr,
        )
        .expect_err("refuses");
        assert_eq!(error.exit_code(), 1);
        assert!(!lock.locked);
        let warning = String::from_utf8(stderr).expect("stderr");
        assert!(warning.contains("warning"));
        assert!(warning.contains("--force"));
        // The guard stops before any other template path is written.
        assert!(!root.join("Cargo.toml").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("flake.nix")).expect("stale"),
            "stale"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-011"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-010"))]
    fn unrelated_entries_do_not_block_init() {
        let root = temp_root("unrelated");
        std::fs::create_dir_all(root.join(".git")).expect("git directory");
        std::fs::write(root.join("keep.txt"), "keep").expect("unrelated file");
        let mut lock = FakeLock::default();
        let report = run(
            &request(&root, None, false),
            &mut lock,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("unrelated entries scaffold");
        assert_eq!(report.template, "basic");
        assert!(root.join("flake.nix").is_file());
        assert!(root.join("Cargo.toml").is_file());
        assert!(root.join(".git").is_dir());
        assert!(root.join("keep.txt").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-012"))]
    fn ancestor_file_conflict_is_refused() {
        let root = temp_root("ancestor");
        std::fs::create_dir_all(&root).expect("target");
        std::fs::write(root.join(".bloomery"), "not a directory").expect("ancestor file");
        let mut lock = FakeLock::default();
        let mut stderr = Vec::new();
        let error = run(
            &request(&root, None, false),
            &mut lock,
            &mut Vec::new(),
            &mut stderr,
        )
        .expect_err("refuses ancestor conflict");
        assert_eq!(error.exit_code(), 1);
        assert!(!lock.locked);
        let warning = String::from_utf8(stderr).expect("stderr");
        assert!(warning.contains("warning"));
        assert!(warning.contains("--force"));
        assert!(!root.join("flake.nix").exists());
        assert!(!root.join(".bloomery/config.toml").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-008"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-COMMAND-010"))]
    fn force_overwrites_colliding_files_and_preserves_unrelated_entries() {
        let root = temp_root("force");
        std::fs::create_dir_all(&root).expect("target");
        std::fs::write(root.join("Cargo.toml"), "stale").expect("stale manifest");
        std::fs::write(root.join("keep.txt"), "keep").expect("unrelated file");
        let mut lock = FakeLock::default();
        let report = run(
            &request(&root, None, true),
            &mut lock,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("force init");
        assert_eq!(report.template, "basic");
        let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("manifest");
        assert!(manifest.contains("[workspace]"));
        assert!(root.join("keep.txt").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-005"))]
    fn missing_tools_fail_before_writing() {
        let root = temp_root("missing-tools");
        let mut lock = FakeLock {
            missing: vec!["cargo"],
            ..FakeLock::default()
        };
        let error = run(
            &request(&root, None, false),
            &mut lock,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect_err("missing tool");
        assert_eq!(error.exit_code(), 1);
        assert!(!lock.locked);
        assert!(!root.exists());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-006"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-007"))]
    fn lock_failure_preserves_scaffolded_files() {
        let root = temp_root("lock-failure");
        let mut lock = FakeLock {
            fail: true,
            ..FakeLock::default()
        };
        let error = run(
            &request(&root, None, false),
            &mut lock,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect_err("lock failure");
        assert_eq!(error.exit_code(), 1);
        assert!(root.join("Cargo.toml").is_file());
        assert!(root.join("flake.nix").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-001"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-002"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-003"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-004"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-005"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-006"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-008"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-009"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-010"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-011"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-012"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-013"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-028"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-029"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-030"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-031"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-004"))]
    fn every_template_carries_the_common_scaffolding() {
        assert_eq!(TEMPLATE_NAMES, &["basic", "axum", "topcoat", "nix"]);
        for name in TEMPLATE_NAMES {
            let files = template_files(name);
            let flake = files.get("flake.nix").expect("flake");
            assert!(flake.contains("bloomery.mkFlake"), "{name} flake");
            assert!(
                flake.contains("github:actionable-work/bloomery"),
                "{name} bloomery input"
            );
            assert!(
                flake.contains("nixpkgs.follows = \"bloomery/nixpkgs\""),
                "{name} nixpkgs follows Bloomery"
            );
            assert!(
                !flake.contains("nixpkgs.url"),
                "{name} does not pin a separate nixpkgs input"
            );
            assert!(
                !flake.contains("inputs.nixpkgs.follows = \"nixpkgs\""),
                "{name} does not create a reverse follows edge"
            );
            let config = files.get(".bloomery/config.toml").expect("config");
            assert!(config.contains("version = 4"), "{name} config version");
            assert!(files.contains_key(".gitignore"), "{name} gitignore");
            let gitignore = files.get(".gitignore").expect("gitignore");
            for entry in ["target/", "result", "result-*", ".direnv/"] {
                assert!(gitignore.contains(entry), "{name} gitignore {entry}");
            }
            assert!(
                files
                    .get(".envrc")
                    .is_some_and(|envrc| envrc.contains("use flake")),
                "{name} direnv"
            );
            if *name == "nix" {
                assert!(!files.contains_key("Cargo.toml"));
                continue;
            }
            let manifest = files.get("Cargo.toml").expect("manifest");
            assert!(manifest.contains("[workspace]"), "{name} workspace");
            assert!(manifest.contains("resolver = \"2\""), "{name} resolver");
            assert!(
                workspace_dependencies_disable_defaults(manifest),
                "{name} workspace dependencies disable default features:\n{manifest}"
            );
            for (path, content) in files
                .iter()
                .filter(|(path, _)| path.ends_with("Cargo.toml") && **path != "Cargo.toml")
            {
                assert!(
                    member_dependencies_inherit_workspace(content),
                    "{name} member manifest {path} inherits workspace dependencies"
                );
            }
            let library_packages: &[(&str, &str)] = match *name {
                "basic" => &[("packages/rust/{{project}}_core/Cargo.toml", "app_core")],
                "axum" => &[("packages/rust/{{project}}_server/Cargo.toml", "app_server")],
                "topcoat" => &[
                    ("packages/rust/{{project}}_server/Cargo.toml", "app_server"),
                    ("packages/rust/{{project}}_ui/Cargo.toml", "app_ui"),
                ],
                _ => unreachable!("template names were checked above"),
            };
            for (path, package_name) in library_packages {
                let manifest = files.get(*path).expect("library manifest");
                assert!(
                    manifest
                        .lines()
                        .any(|line| line.trim() == format!("name = \"{package_name}\"")),
                    "{name} library at {path} has stable package name {package_name}"
                );
            }
            assert!(manifest.contains("packages/rust/"), "{name} multi-crate");
            assert!(
                files.keys().any(|path| path.ends_with("src/lib.rs")),
                "{name} library crate"
            );
            assert!(
                files.keys().any(|path| path.ends_with("src/main.rs")),
                "{name} binary crate"
            );
            let main = files
                .iter()
                .find(|(path, _)| path.ends_with("src/main.rs"))
                .map(|(_, content)| *content)
                .expect("main");
            assert!(main.matches("fn ").count() <= 1, "{name} thin binary");
            assert!(
                files
                    .keys()
                    .any(|path| path.starts_with(".bloomery/specs/") && path.ends_with(".toml")),
                "{name} requirement file"
            );
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-021"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-022"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-FILES-027"))]
    fn every_template_seeds_automated_specs_with_tagged_tests() {
        for name in TEMPLATE_NAMES {
            let files = template_files(name);
            let requirements: Vec<_> = files
                .iter()
                .filter(|(path, _)| path.ends_with(".toml") && path.contains("/requirements/"))
                .collect();
            assert!(!requirements.is_empty(), "{name} requirements");
            for (path, content) in &requirements {
                assert!(content.contains("manual = false"), "{name} {path}");
            }
            if *name == "nix" {
                assert!(files["greeting.test.nix"].contains("passthru.bloomery"));
                continue;
            }
            let libraries: Vec<_> = files
                .iter()
                .filter(|(path, content)| {
                    path.ends_with("src/lib.rs") && content.contains("cfg_attr(any(), bloomery(")
                })
                .collect();
            assert!(!libraries.is_empty(), "{name} tagged library test");
        }
    }

    // --- SyncLockStage integration with a fake tool runner ---

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RunnerCall {
        executable: String,
        arguments: Vec<String>,
        working_directory: PathBuf,
    }

    #[derive(Default)]
    struct FakeRunner {
        calls: Vec<RunnerCall>,
        nix_only: bool,
    }

    impl CommandRunner for FakeRunner {
        fn is_available(&self, executable: &str) -> bool {
            !self.nix_only || executable == "nix"
        }

        fn run(
            &mut self,
            executable: &OsStr,
            arguments: &[OsString],
            working_directory: &Path,
        ) -> io::Result<CommandOutput> {
            let name = executable.to_string_lossy().into_owned();
            let args: Vec<String> = arguments
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect();
            self.calls.push(RunnerCall {
                executable: name.clone(),
                arguments: args.clone(),
                working_directory: working_directory.to_path_buf(),
            });
            if name == "nix" {
                std::fs::write(working_directory.join("flake.lock"), "{}\n")?;
            }
            if name == "cargo" {
                if args.first().map(String::as_str) == Some("update") {
                    std::fs::write(working_directory.join("Cargo.lock"), "version = 4\n")?;
                }
                if args.first().map(String::as_str) == Some("metadata") {
                    std::fs::write(working_directory.join("Cargo.lock"), "version = 4\n")?;
                    return Ok(CommandOutput {
                        code: Some(0),
                        stdout: metadata_json().into_bytes(),
                        stderr: Vec::new(),
                    });
                }
            }
            Ok(CommandOutput {
                code: Some(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        }
    }

    fn metadata_json() -> String {
        r#"{
  "packages": [
    {
      "id": "app 0.1.0 (path+file:///tmp/app)",
      "name": "app",
      "version": "0.1.0",
      "edition": "2024",
      "targets": [{ "kind": ["bin"], "name": "app" }]
    }
  ],
  "resolve": {
    "nodes": [
      {
        "id": "app 0.1.0 (path+file:///tmp/app)",
        "features": [],
        "deps": []
      }
    ]
  }
}"#
        .to_owned()
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-001"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-002"))]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-003"))]
    fn sync_lock_stage_creates_all_lockfiles() {
        let root = temp_root("sync-lock");
        let mut stage = SyncLockStage {
            runner: FakeRunner::default(),
        };
        let report = run(
            &request(&root, None, false),
            &mut stage,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("init with sync lock stage");
        assert!(root.join("Cargo.lock").is_file());
        assert!(root.join("bloomery.lock").is_file());
        assert!(root.join("flake.lock").is_file());
        assert_eq!(
            report.lockfiles,
            vec![
                "Cargo.lock".to_owned(),
                "bloomery.lock".to_owned(),
                "flake.lock".to_owned(),
            ]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-TEMPLATES-013"))]
    fn nix_template_locks_without_cargo() {
        let root = temp_root("nix-only");
        let mut stage = SyncLockStage {
            runner: FakeRunner {
                nix_only: true,
                ..FakeRunner::default()
            },
        };
        let report = run(
            &request(&root, Some("nix"), false),
            &mut stage,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(report.lockfiles, ["flake.lock"]);
        assert_eq!(stage.runner.calls.len(), 1);
        assert_eq!(stage.runner.calls[0].executable, "nix");
        for path in ["Cargo.toml", "Cargo.lock", "bloomery.lock"] {
            assert!(!root.join(path).exists());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    fn create_git_index_fixture(root: &Path) -> Vec<u8> {
        let git_directory = root.join(".git");
        std::fs::create_dir_all(&git_directory).expect("git directory");
        let index_path = git_directory.join("index");
        let index = b"existing index contents".to_vec();
        std::fs::write(index_path, &index).expect("git index fixture");
        index
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-009"))]
    fn untracked_scaffolding_is_locked_through_an_explicit_path_flake() {
        let root = temp_root("untracked").join("new repo");
        create_git_index_fixture(&root);
        let mut stage = SyncLockStage {
            runner: FakeRunner::default(),
        };

        let report = run(
            &request(&root, None, false),
            &mut stage,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("init in a Git worktree with untracked scaffold files");

        assert!(root.join("Cargo.lock").is_file());
        assert!(root.join("bloomery.lock").is_file());
        assert!(root.join("flake.lock").is_file());
        assert_eq!(report.lockfiles.len(), 3);
        let nix_update = stage
            .runner
            .calls
            .iter()
            .find(|call| call.executable == "nix")
            .expect("Nix input update");
        let flake_url = super::path_flake_url(&root)
            .expect("path flake URL")
            .to_string_lossy()
            .into_owned();
        assert!(flake_url.starts_with("path:/"));
        assert!(flake_url.ends_with("/new%20repo"));
        assert_eq!(
            nix_update.arguments,
            vec![
                "flake".to_owned(),
                "update".to_owned(),
                "--flake".to_owned(),
                flake_url,
            ]
        );
        assert_eq!(
            nix_update.working_directory,
            root.canonicalize().expect("workspace directory")
        );
        let _ = std::fs::remove_dir_all(root.parent().expect("temporary parent"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-010"))]
    fn init_leaves_the_git_index_unchanged() {
        let root = temp_root("index");
        let index_before = create_git_index_fixture(&root);
        let mut stage = SyncLockStage {
            runner: FakeRunner::default(),
        };

        run(
            &request(&root, None, false),
            &mut stage,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("init with a Git index present");

        assert_eq!(
            std::fs::read(root.join(".git/index")).expect("git index after init"),
            index_before
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INIT-LOCK-011"))]
    fn init_does_not_invoke_direnv_for_an_unapproved_envrc() {
        let root = temp_root("direnv");
        std::fs::create_dir_all(&root).expect("target directory");
        std::fs::write(root.join(".envrc"), "use flake\n").expect("unapproved envrc");
        let mut stage = SyncLockStage {
            runner: FakeRunner::default(),
        };

        run(
            &request(&root, None, true),
            &mut stage,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("init does not require direnv approval");

        assert!(
            stage
                .runner
                .calls
                .iter()
                .all(|call| call.executable != "direnv")
        );
        assert!(
            stage
                .runner
                .calls
                .iter()
                .any(|call| call.executable == "nix")
        );
        assert!(
            stage
                .runner
                .calls
                .iter()
                .any(|call| call.executable == "cargo")
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
