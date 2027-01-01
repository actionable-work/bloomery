use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Runtime(PathBuf, u32);

impl Runtime {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "analysis-runtime-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let uid = path.metadata().unwrap().uid();
        Self(path, uid)
    }

    fn cache(&self, workspace: &str) -> Cache {
        Cache::open(&self.0, self.1, Path::new(workspace)).unwrap()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
#[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-018"))]
fn scope_binds_the_source_path_workspace_executable_and_bytes() {
    let runtime = Runtime::new();
    let cache = runtime.cache("/one");
    let column = Column::new::<usize>(()).unwrap();
    let source = "fn alpha() {}";
    let path = Path::new("/one/lib.rs");
    let mut entry = cache.entry(path, source).unwrap();
    let stored = entry.path.clone();
    entry.insert(&column, &27);
    entry.publish();
    let bytes = fs::read(&stored).unwrap();
    assert!(!bytes.windows(source.len()).any(|w| w == source.as_bytes()));
    let read = |cache: &Cache, path: &Path, source: &str| {
        cache.entry(path, source).unwrap().get::<usize>(&column)
    };
    assert_eq!(read(&cache, path, source), Some(27));
    assert_eq!(read(&cache, path, "fn bravo() {}"), None);
    assert_eq!(read(&cache, Path::new("/one/main.rs"), source), None);
    assert_eq!(read(&runtime.cache("/"), path, source), None);
    assert!(runtime.cache("/two").entry(path, source).is_none());
    let mut updated = runtime.cache("/one");
    updated.namespace.update(b"different CLI");
    assert_eq!(read(&updated, path, source), None);
}

#[test]
#[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-021"))]
fn damaged_relocated_or_oversized_records_are_misses() {
    let runtime = Runtime::new();
    let cache = runtime.cache("/one");
    let column = Column::new::<usize>(()).unwrap();
    let path = Path::new("/one/lib.rs");
    let entry = || cache.entry(path, "a").unwrap();
    let mut first = entry();
    let stored = first.path.clone();
    first.insert(&column, &42);
    first.publish();
    let mut bytes = fs::read(&stored).unwrap();
    let other = cache.entry(path, "b").unwrap().path.clone();
    fs::copy(&stored, other).unwrap();
    assert!(
        cache
            .entry(path, "b")
            .unwrap()
            .get::<usize>(&column)
            .is_none()
    );
    bytes[0] ^= 1;
    fs::write(&stored, bytes).unwrap();
    assert!(entry().get::<usize>(&column).is_none());
    fs::write(&stored, "short").unwrap();
    assert!(entry().get::<usize>(&column).is_none());
    fs::write(&stored, vec![0; MAX_ENTRY + 1]).unwrap();
    assert!(entry().get::<usize>(&column).is_none());
    assert!(cache.entry(path, &"x".repeat(MAX_SOURCE + 1)).is_none());
    let mut repaired = entry();
    repaired.insert(&column, &7);
    repaired.publish();
    assert_eq!(entry().get::<usize>(&column), Some(7));
}

#[test]
#[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-022"))]
fn shard_reserves_space_under_both_the_byte_and_entry_limits() {
    let runtime = Runtime::new();
    let dir = &runtime.0;
    let usage = || {
        let sizes = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len().next_multiple_of(4096))
            .collect::<Vec<_>>();
        (sizes.len(), sizes.iter().sum::<u64>())
    };
    for index in 0..SHARD_FILES {
        fs::write(dir.join(format!("{index:064x}")), [1]).unwrap();
    }
    make_room(dir, 1).unwrap();
    assert_eq!(usage().0, SHARD_FILES - 1);
    fs::write(
        dir.join(format!("{:064x}", SHARD_FILES)),
        vec![0; MAX_ENTRY],
    )
    .unwrap();
    make_room(dir, MAX_ENTRY as u64).unwrap();
    assert!(usage().1 + MAX_ENTRY as u64 <= SHARD_BYTES);
}

#[test]
#[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-023"))]
fn cache_requires_a_private_owned_runtime_and_rejects_symlinks() {
    let Runtime(ref dir, uid) = Runtime::new();
    let open = |uid| Cache::open(dir, uid, Path::new("/one"));
    assert!(open(uid.wrapping_add(1)).is_none());
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(open(uid).is_none());
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let target = Runtime::new();
    symlink(&target.0, dir.join("bloomery-rust-v1")).unwrap();
    assert!(open(uid).is_none());
    assert_eq!(fs::read_dir(&target.0).unwrap().count(), 0);
}

#[test]
#[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-020"))]
fn a_stalled_writer_cannot_force_an_unbounded_wait() {
    let runtime = Runtime::new();
    let first = File::open(&runtime.0).unwrap();
    let second = File::open(&runtime.0).unwrap();
    lock_shard(&first, Duration::ZERO).unwrap();
    assert!(lock_shard(&second, Duration::ZERO).is_none());
    drop(first);
    lock_shard(&second, Duration::ZERO).unwrap();
}
