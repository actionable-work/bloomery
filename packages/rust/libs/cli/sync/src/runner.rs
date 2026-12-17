use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub fn succeeded(&self) -> bool {
        self.code == Some(0)
    }

    pub fn status_description(&self) -> String {
        match self.code {
            Some(code) => format!("exit status {code}"),
            None => "termination without an exit status".to_owned(),
        }
    }
}

/// The sync pipeline uses this boundary to preflight tools and run structured
/// subprocess arguments without invoking a shell.
pub trait CommandRunner {
    fn is_available(&self, executable: &str) -> bool;

    fn run(
        &mut self,
        executable: &OsStr,
        arguments: &[OsString],
        working_directory: &Path,
    ) -> io::Result<CommandOutput>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn is_available(&self, executable: &str) -> bool {
        executable_candidates(executable).iter().any(|path| {
            if !path.is_file() {
                return false;
            }
            is_executable(path)
        })
    }

    fn run(
        &mut self,
        executable: &OsStr,
        arguments: &[OsString],
        working_directory: &Path,
    ) -> io::Result<CommandOutput> {
        let mut command = Command::new(executable);
        command.args(arguments).current_dir(working_directory);
        let output = if executable == "nix" && arguments == ["flake", "update"] {
            run_update(
                &mut command,
                std::env::var_os("NIX_CONFIG"),
                read_token("GITHUB_TOKEN"),
                read_token("GH_TOKEN"),
            )?
        } else {
            command.output()?
        };
        Ok(CommandOutput {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

fn read_token(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("warning: ignoring {name} because it is not valid UTF-8");
            None
        }
    }
}

fn run_update(
    command: &mut Command,
    config: Option<OsString>,
    github: Option<String>,
    gh: Option<String>,
) -> io::Result<std::process::Output> {
    let mut tokens: Vec<_> = [("GITHUB_TOKEN", github), ("GH_TOKEN", gh)]
        .into_iter()
        .filter_map(|(name, value)| value.map(|token| (name, token)))
        .filter(|(_, token)| !token.is_empty())
        .collect();
    if let Some((name, token)) = tokens.first() {
        if token.contains(char::is_whitespace) || token.contains('#') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid GitHub token in {name}"),
            ));
        }
        let mut config = config.unwrap_or_default();
        if !config.is_empty() {
            config.push("\n");
        }
        config.push("extra-access-tokens = github.com=");
        config.push(token);
        command.env("NIX_CONFIG", config);
    }
    let mut output = command.output()?;
    // Scrub both streams before diagnostics are forwarded or saved in reports.
    tokens.sort_by_key(|(_, token)| std::cmp::Reverse(token.len()));
    for (_, token) in tokens {
        redact(&mut output.stdout, &token);
        redact(&mut output.stderr, &token);
    }
    Ok(output)
}

fn redact(stream: &mut Vec<u8>, token: &str) {
    if stream
        .windows(token.len())
        .any(|bytes| bytes == token.as_bytes())
    {
        *stream = String::from_utf8_lossy(stream)
            .replace(token, "[REDACTED]")
            .into_bytes();
    }
}

fn executable_candidates(executable: &str) -> Vec<PathBuf> {
    let Some(search_path) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    let names = executable_names(executable);
    std::env::split_paths(&search_path)
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .collect()
}

#[cfg(windows)]
fn executable_names(executable: &str) -> Vec<OsString> {
    let has_extension = Path::new(executable).extension().is_some();
    if has_extension {
        return vec![OsString::from(executable)];
    }
    let extensions =
        std::env::var_os("PATHEXT").unwrap_or_else(|| OsString::from(".COM;.EXE;.BAT;.CMD"));
    let mut names = vec![OsString::from(executable)];
    for extension in extensions.to_string_lossy().split(';') {
        names.push(OsString::from(format!("{executable}{extension}")));
    }
    names
}

#[cfg(not(windows))]
fn executable_names(executable: &str) -> Vec<OsString> {
    vec![OsString::from(executable)]
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::{CommandOutput, CommandRunner, SystemCommandRunner};

    #[test]
    fn command_output_checks_exit_status_and_keeps_streams() {
        let output = CommandOutput {
            code: Some(0),
            stdout: b"ok".to_vec(),
            stderr: b"warning".to_vec(),
        };
        assert!(output.succeeded());
        assert_eq!(output.stdout, b"ok");
        assert_eq!(output.stderr, b"warning");
        assert!(
            !CommandOutput {
                code: Some(1),
                stdout: Vec::new(),
                stderr: Vec::new(),
            }
            .succeeded()
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-LOCKS-031"))]
    fn system_runner_checks_tool_availability_without_running_it() {
        let runner = SystemCommandRunner;
        assert!(runner.is_available("sh"));
        assert!(!runner.is_available("bloomery-tool-that-does-not-exist"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-LOCKS-061"))]
    fn update_appends_token_only_to_child_config() {
        let mut command = std::process::Command::new("true");
        super::run_update(
            &mut command,
            Some("cores = 2".into()),
            Some("fake_token".into()),
            Some("fallback".into()),
        )
        .unwrap();
        assert_eq!(
            command.get_envs().next(),
            Some((
                std::ffi::OsStr::new("NIX_CONFIG"),
                Some(std::ffi::OsStr::new(
                    "cores = 2\nextra-access-tokens = github.com=fake_token"
                ))
            ))
        );
        assert_eq!(command.get_args().count(), 0);
        let mut empty = std::process::Command::new("true");
        super::run_update(&mut empty, None, None, None).unwrap();
        assert_eq!(empty.get_envs().count(), 0);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-LOCKS-061"))]
    fn update_preserves_existing_access_tokens() {
        let mut command = std::process::Command::new("true");
        super::run_update(
            &mut command,
            Some("access-tokens = gitlab.com=x".into()),
            Some("fake_token".into()),
            None,
        )
        .unwrap();
        assert_eq!(
            command.get_envs().next().unwrap().1,
            Some(std::ffi::OsStr::new(
                "access-tokens = gitlab.com=x\nextra-access-tokens = github.com=fake_token"
            ))
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-LOCKS-063"))]
    fn invalid_token_error_names_only_the_variable() {
        let mut command = std::process::Command::new("true");
        for (name, github, gh) in [
            ("GITHUB_TOKEN", Some("fake\ncores = 4".into()), None),
            ("GH_TOKEN", None, Some("fake#token".into())),
        ] {
            let error = super::run_update(&mut command, None, github, gh).unwrap_err();
            assert_eq!(error.to_string(), format!("invalid GitHub token in {name}"));
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-LOCKS-062"))]
    fn update_redacts_both_streams_on_failure() {
        let mut command = std::process::Command::new("sh");
        command.args([
            "-c",
            r#"echo "$NIX_CONFIG"; echo "$NIX_CONFIG $NIX_CONFIG" >&2; exit 1"#,
        ]);
        let output = super::run_update(
            &mut command,
            None,
            Some(String::new()),
            Some("fake_token".into()),
        )
        .unwrap();
        assert!(!output.status.success());
        assert_eq!(
            output.stdout,
            b"extra-access-tokens = github.com=[REDACTED]\n"
        );
        assert_eq!(
            output.stderr,
            b"extra-access-tokens = github.com=[REDACTED] extra-access-tokens = github.com=[REDACTED]\n"
        );
    }
}
