use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

pub(super) fn executable(package: &Path) -> Option<PathBuf> {
    if package.is_file() {
        return Some(package.to_owned());
    }
    let mut entries = package.join("bin").read_dir().ok()?.filter(|entry| {
        !entry
            .as_ref()
            .is_ok_and(|file| file.file_name().as_encoded_bytes().starts_with(b"."))
    });
    let path = entries.next()?.ok()?.path();
    (entries.next().is_none() && path.is_file()).then_some(path)
}

pub fn run_package(
    package: &Path,
    timeout: u64,
    args: &[OsString],
    stderr: &mut impl Write,
) -> ExitCode {
    let Some(program) = executable(package) else {
        let _ = writeln!(
            stderr,
            "Expected a service executable or a package with one program in bin"
        );
        return ExitCode::from(2);
    };
    let Some((name, args)) = args.split_first() else {
        return ExitCode::from(2);
    };
    let mut command = Command::new(name);
    command.args(args);
    super::run(
        &[program],
        Duration::from_secs(timeout),
        &mut command,
        stderr,
    )
}
