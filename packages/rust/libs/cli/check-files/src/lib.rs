//! Owner-only files for retained run data and logs.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Open options that create new files readable and writable only by the owner.
pub fn private_open_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Restrict an existing file to owner read and write.
pub fn restrict_to_owner(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    set_private_directory_permissions(path)
}

pub fn set_private_directory_permissions(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = private_open_options()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)?;
    restrict_to_owner(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// Keep the file open for a later recency update. A replacement published
/// while reading must keep its own timestamp.
pub fn sample_age(path: &Path) -> Option<(fs::File, Duration)> {
    let file = fs::File::open(path).ok()?;
    let age = file.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    Some((file, age))
}

/// Expire private cache records and abandoned writes. A clean pass returns
/// the earliest expiration among retained files. Retry on the next access
/// after any removal or incomplete inspection, including a locked writer.
pub fn prune_sample_files(
    directory: &Path,
    now: SystemTime,
    retention: Duration,
) -> io::Result<Option<SystemTime>> {
    let mut next = None;
    let mut complete = true;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let temporary = match path.extension().and_then(|ext| ext.to_str()) {
            Some("tmp") => true,
            Some("json" | "toml") => false,
            _ => continue,
        };
        // Another workspace may already have removed this entry.
        let Ok(metadata) = entry.metadata() else {
            complete = false;
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Some(deadline) = metadata.modified()?.checked_add(retention) else {
            complete = false;
            continue;
        };
        if deadline < now {
            complete = false;
            if temporary {
                remove_abandoned_write(&path, now, retention)?;
            } else {
                let _ = fs::remove_file(&path);
            }
        } else {
            next = Some(deadline.min(next.unwrap_or(deadline)));
        }
    }
    Ok(if complete { next } else { None })
}

fn remove_abandoned_write(path: &Path, now: SystemTime, retention: Duration) -> io::Result<()> {
    // Writers own an exclusive lock until they publish by atomic rename.
    if let Ok(file) = fs::File::open(path)
        && file.try_lock().is_ok()
        && now
            .duration_since(file.metadata()?.modified()?)
            .is_ok_and(|age| age > retention)
    {
        let _ = fs::remove_file(path);
    }
    Ok(())
}
