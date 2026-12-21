use super::{fs, private_open_options};
use std::ffi::OsString;
use std::io::{Seek, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Input(PathBuf);

impl Drop for Input {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn create(bytes: &[u8]) -> std::io::Result<(Input, fs::File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().canonicalize()?;
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = dir.join(format!(
        "bloomery-{}-{epoch}-{serial}.nix",
        std::process::id()
    ));
    let mut file = private_open_options()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&path)?;
    let guard = Input(path);
    file.write_all(bytes)?;
    file.rewind()?;
    Ok((guard, file))
}

pub(super) fn command(
    program: &std::ffi::OsStr,
    args: &[OsString],
) -> Result<std::process::Command, String> {
    let mut command = std::process::Command::new(program);
    let mut args = args.to_vec();
    if let Some(data) = bloomery_nix::installable_input(&mut args)? {
        let (_guard, file) =
            create(data.as_bytes()).map_err(|e| format!("writing Nix installables: {e}"))?;
        command.stdin(file);
    }
    command.args(args);
    Ok(command)
}

/// Keep one evaluation for the entire projection. Pure flake evaluation may
/// import a hash-pinned local file, but cannot read an arbitrary temp path.
pub(super) fn projection(args: &mut [OsString]) -> Result<Option<Input>, String> {
    if args.iter().map(|a| a.len() + 1).sum::<usize>() <= bloomery_nix::INLINE_BYTES {
        return Ok(None);
    }
    let expr = args.last_mut().expect("final --apply expression");
    let bytes = expr.as_encoded_bytes();
    let hash = bloomery_check::report::digest(bytes);
    let (guard, _) = create(bytes).map_err(|e| format!("writing Nix projection: {e}"))?;
    let mut url = String::from("file://");
    for &byte in guard.0.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/._-".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    *expr = format!(r#"import (builtins.fetchurl {{ url = "{url}"; name = "projection.nix"; sha256 = "{hash}"; }})"#).into();
    Ok(Some(guard))
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-051"))]
fn large_profile_keeps_the_whole_projection_off_argv() {
    let names: Vec<_> = (0..3200)
        .map(|i| format!("{i}-{}", "x".repeat(700)))
        .collect();
    let mut args = super::plan_args("x86_64-linux", &names);
    let expected = args.last().unwrap().clone();
    assert!(expected.len() > 2 * 1024 * 1024);
    let guard = projection(&mut args).unwrap().unwrap();
    assert_eq!(fs::read(&guard.0).unwrap(), expected.as_encoded_bytes());
    assert!(args.iter().map(|a| a.len() + 1).sum::<usize>() < bloomery_nix::INLINE_BYTES);
    let path = guard.0.clone();
    drop(guard);
    assert!(!path.exists());
}
