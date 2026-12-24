//! Git invocations. The private repository ignores all user configuration,
//! hooks and content filters.
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Settings under which Git stores file bytes, modes and names as they are.
const RAW: [&str; 14] = [
    "core.trustctime=true",
    "core.checkStat=default",
    "core.autocrlf=false",
    "core.safecrlf=false",
    "core.fileMode=true",
    "core.symlinks=true",
    "core.ignoreCase=false",
    "core.precomposeUnicode=false",
    "core.protectNTFS=false",
    "core.protectHFS=false",
    "core.hooksPath=/dev/null",
    "core.excludesFile=/dev/null",
    "core.attributesFile=/dev/null",
    "core.fsync=none",
];

/// Variables that would point Git somewhere else, as inside a Git hook.
const REDIRECTS: [&str; 7] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
];

fn command() -> Command {
    let mut command = Command::new("git");
    for name in REDIRECTS {
        command.env_remove(name);
    }
    command.env("GIT_OPTIONAL_LOCKS", "0");
    command
}

/// Read the user's own repository, with the user's configuration.
pub(crate) fn user(top: &Path) -> Command {
    let mut command = command();
    command.arg("-C").arg(top);
    command
}

/// No configuration from files or the environment.
fn isolated() -> Command {
    let mut command = command();
    command
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_DEFAULT_HASH")
        .env_remove("GIT_ATTR_SOURCE")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1");
    command
}

/// Address the private repository.
pub(crate) fn private(repo: &Path) -> Command {
    let mut command = isolated();
    for setting in RAW {
        command.args(["-c", setting]);
    }
    command.arg("--git-dir").arg(repo.join(".git"));
    command
}

/// Standard output of a successful invocation, fed `input`.
pub(crate) fn run(command: &mut Command, input: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("git is not available: {error}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    // Feed input beside the reader so that neither pipe can fill up.
    let output = std::thread::scope(|scope| {
        scope.spawn(move || stdin.write_all(input));
        child.wait_with_output()
    })
    .map_err(|error| error.to_string())?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        let line = text.lines().find(|line| !line.trim().is_empty());
        return Err(format!("git failed: {}", line.unwrap_or("no message")));
    }
    Ok(output.stdout)
}

pub(crate) fn line(command: &mut Command, input: &[u8]) -> Result<String, String> {
    let output = run(command, input)?;
    Ok(String::from_utf8_lossy(&output).trim().to_owned())
}

/// NUL-terminated records.
pub(crate) fn records(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output.split(|byte| *byte == 0).filter(|r| !r.is_empty())
}

pub(crate) fn init(directory: &Path) -> Result<(), String> {
    run(
        isolated()
            .args(["init", "--quiet", "--template="])
            .arg(directory),
        b"",
    )?;
    let info = directory.join(".git/info");
    std::fs::create_dir_all(&info).map_err(|e| e.to_string())?;
    // Overrides every `.gitattributes` file in the workspace.
    std::fs::write(
        info.join("attributes"),
        "* -text -eol -filter -ident -working-tree-encoding\n",
    )
    .map_err(|e| e.to_string())
}

/// A commit that is a function of its tree alone.
pub(crate) fn commit(repo: &Path, tree: &str) -> Result<String, String> {
    let mut command = private(repo);
    for role in ["AUTHOR", "COMMITTER"] {
        command
            .env(format!("GIT_{role}_NAME"), "bloomery")
            .env(format!("GIT_{role}_EMAIL"), "snapshot@bloomery.invalid")
            // 1980, the earliest date archive formats accept.
            .env(format!("GIT_{role}_DATE"), "@315532800 +0000");
    }
    let message = OsStr::new("bloomery source snapshot");
    command.args(["commit-tree", tree, "-m"]).arg(message);
    line(&mut command, b"")
}

pub(crate) fn difference(repo: &Path, old: &str, new: &str) -> Result<Vec<String>, String> {
    let output = run(
        private(repo).args([
            "diff-tree",
            "-r",
            "--no-renames",
            "--name-only",
            "-z",
            old,
            new,
        ]),
        b"",
    )?;
    Ok(records(&output)
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}
