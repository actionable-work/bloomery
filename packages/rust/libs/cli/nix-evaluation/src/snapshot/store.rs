//! Bounded storage: weekly repository generations and aged record caches.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

const WEEK: u64 = 7 * 24 * 60 * 60;
/// Longer than a generation, so a record is evaluated again at worst.
const RECORD_AGE: Duration = Duration::from_secs(2 * WEEK);
const SETTINGS_AGE: Duration = Duration::from_secs(5 * WEEK);

/// This week's directory. Older generations than the previous one are removed,
/// so a run keeps its repository for at least a week.
pub(crate) fn generation(cache: &Path) -> Result<PathBuf, String> {
    let seconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let week = seconds / WEEK;
    let snapshots = cache.join("snapshot");
    let directory = snapshots.join(week.to_string());
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let directory = directory.canonicalize().map_err(|e| e.to_string())?;
    remove_generations(&snapshots, week);
    repository(&directory)?;
    Ok(directory)
}

/// Whether an object of this week's repository cannot be read back.
pub(crate) fn damaged(cache: &Path) -> Result<bool, String> {
    let repo = generation(cache)?.join("repo");
    let mut fsck = crate::snapshot::git::private(&repo);
    fsck.args(["fsck", "--no-dangling", "--no-progress"]);
    Ok(crate::snapshot::git::run(&mut fsck, b"").is_err())
}

/// Drop this week's repository and indexes, moving the repository aside first
/// so that no run finds half of it.
pub(crate) fn discard(cache: &Path) -> Result<(), String> {
    let generation = generation(cache)?;
    let damaged = generation.join(format!("repo.damaged.{}", std::process::id()));
    std::fs::rename(generation.join("repo"), &damaged).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(damaged);
    let _ = std::fs::remove_dir_all(generation.join("indexes"));
    Ok(())
}

fn remove_generations(snapshots: &Path, week: u64) {
    for entry in entries(snapshots) {
        let age = entry.file_name();
        let old = age.to_str().and_then(|name| name.parse::<u64>().ok());
        if old.is_some_and(|old| old + 1 < week) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Initialize aside and rename, so concurrent runs see a whole repository.
fn repository(generation: &Path) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let repo = generation.join("repo");
    if repo.join(".git").is_dir() {
        return Ok(());
    }
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let fresh = generation.join(format!("repo.{}-{serial}", std::process::id()));
    super::git::init(&fresh)?;
    if std::fs::rename(&fresh, &repo).is_err() {
        let _ = std::fs::remove_dir_all(&fresh);
        if !repo.join(".git").is_dir() {
            return Err("cannot create the snapshot repository".into());
        }
    }
    Ok(())
}

fn entries(directory: &Path) -> impl Iterator<Item = std::fs::DirEntry> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
}

fn older(path: &Path, age: Duration) -> bool {
    path.metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|elapsed| elapsed > age)
}

/// Mark `<records>/<key>` used, drop its aged evaluation cache files and remove
/// directories of settings no run has used for weeks. Nix never does either.
pub fn prune_records(records: &Path, key: &str) {
    let current = records.join(key);
    let _ =
        std::fs::create_dir_all(&current).and_then(|()| std::fs::write(current.join("used"), b""));
    for entry in entries(records) {
        let used = entry.path().join("used");
        if used.is_file() && older(&used, SETTINGS_AGE) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    for version in entries(&current.join("nix")) {
        if !version
            .file_name()
            .to_string_lossy()
            .starts_with("eval-cache")
        {
            continue;
        }
        for file in entries(&version.path()) {
            if older(&file.path(), RECORD_AGE) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aged(path: &Path, weeks: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
        let time = SystemTime::now() - Duration::from_secs(weeks * WEEK);
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bloomery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SNAPSHOT-010"))]
    fn only_the_current_and_previous_generations_remain() {
        let root = scratch("generations");
        for week in ["7", "8", "9", "10", "other"] {
            std::fs::create_dir_all(root.join(week).join("repo")).unwrap();
        }
        remove_generations(&root, 10);
        let mut left: Vec<_> = entries(&root)
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["10", "9", "other"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SNAPSHOT-011"))]
    fn aged_records_and_unused_settings_are_removed() {
        let root = scratch("records");
        let cache = root.join("new/nix/eval-cache-v6");
        aged(&cache.join("old.sqlite"), 3);
        aged(&cache.join("recent.sqlite"), 1);
        aged(&root.join("new/nix/fetcher-cache.sqlite"), 9);
        aged(&root.join("stale/used"), 6);
        aged(&root.join("other/used"), 1);
        prune_records(&root, "new");
        assert!(!cache.join("old.sqlite").exists());
        assert!(cache.join("recent.sqlite").exists());
        assert!(root.join("new/nix/fetcher-cache.sqlite").exists());
        assert!(!root.join("stale").exists());
        assert!(root.join("other/used").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
