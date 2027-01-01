//! Validate and atomically replace repository baseline files.
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

pub fn atomic_replace(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = destination
        .parent()
        .ok_or_else(|| "baseline destination has no parent".to_owned())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("unable to create baseline directory: {error}"))?;
    let file_name = destination
        .file_name()
        .ok_or_else(|| "baseline destination has no file name".to_owned())?
        .to_string_lossy();
    let temporary = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let mut created = false;
    let result = (|| {
        let mut file = options
            .open(&temporary)
            .map_err(|error| format!("unable to create temporary baseline: {error}"))?;
        created = true;
        file.lock().map_err(|error| error.to_string())?;
        file.write_all(bytes)
            .map_err(|error| format!("unable to write temporary baseline: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("unable to sync temporary baseline: {error}"))?;
        fs::rename(&temporary, destination)
            .map_err(|error| format!("unable to atomically replace baseline: {error}"))?;
        // The rename is the commit point. Directory fsync is best-effort so a
        // durability warning cannot turn a successful replacement into a
        // reported failure after the previous baseline has already moved.
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn validate_destination(
    root: &Path,
    baseline: &str,
    report: &Value,
    policy: &Value,
) -> Result<PathBuf, String> {
    let root = fs::canonicalize(root)
        .map_err(|error| format!("unable to resolve repository root: {error}"))?;
    let relative = Path::new(baseline);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("baseline destination must stay inside the repository".to_owned());
    }
    let destination = root.join(relative);
    let parent = destination
        .parent()
        .ok_or_else(|| "baseline destination has no parent".to_owned())?;
    let mut current = root.clone();
    for component in parent
        .strip_prefix(&root)
        .map_err(|_| "baseline destination escapes the repository".to_owned())?
        .components()
    {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let resolved = fs::canonicalize(&current).map_err(|error| {
                    format!("unable to resolve baseline parent symlink: {error}")
                })?;
                if !resolved.starts_with(&root) {
                    return Err("baseline parent symlink escapes the repository".to_owned());
                }
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err("baseline parent component is not a directory".to_owned());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(format!("unable to inspect baseline parent: {error}")),
        }
    }
    if let Ok(metadata) = fs::symlink_metadata(&destination)
        && (metadata.file_type().is_symlink() || !metadata.is_file())
    {
        return Err("baseline destination must be a regular repository file".to_owned());
    }
    let mut protected = BTreeSet::from([
        root.join(".bloomery/config.toml"),
        root.join("Cargo.lock"),
        root.join("flake.lock"),
        root.join(".bloomery/specs"),
    ]);
    if let Some(manifest) = policy
        .pointer("/selection/manifest")
        .and_then(Value::as_str)
    {
        protected.insert(root.join(manifest));
    }
    if let Some(crate_records) = report.get("crates").and_then(Value::as_array) {
        for crate_record in crate_records {
            if let Some(manifest) = crate_record.get("manifest_path").and_then(Value::as_str) {
                protected.insert(root.join(manifest));
            }
            if let Some(sources) = crate_record.get("sources").and_then(Value::as_array) {
                for source in sources.iter().filter_map(Value::as_str) {
                    protected.insert(root.join(source));
                }
            }
        }
    }
    if protected
        .iter()
        .any(|path| destination.starts_with(path) || path.starts_with(&destination))
    {
        return Err("baseline destination overlaps a manifest, source, configuration, lockfile, or specification".to_owned());
    }
    Ok(destination)
}
