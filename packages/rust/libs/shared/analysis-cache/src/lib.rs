//! Per-file Rust facts shared by checks in one user's private runtime.
//!
//! A shard lock covers lookup through publication. A second check can reuse
//! the first check's parse without sending source or results to the daemon.
//! Contention and I/O failures always fall back to command-local analysis.

use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 256 shards, each bounded independently. A very large file should never
/// displace a whole shard or add unbounded serialization work to a parse.
const SHARD_BYTES: u64 = 512 * 1024;
const SHARD_FILES: usize = 64;
const MAX_ENTRY: usize = SHARD_BYTES as usize / 2;
const MAX_SOURCE: usize = 128 * 1024;
const LOCK_WAIT: Duration = Duration::from_millis(100);

type DigestBytes = [u8; 32];

/// Only decode the columns the current check needs. A policy change can
/// replace its own column while keeping the other analyses warm.
type Columns = BTreeMap<String, (DigestBytes, Box<RawValue>)>;

pub struct Cache {
    root: PathBuf,
    directory: PathBuf,
    namespace: Sha256,
    uid: u32,
}

pub struct Entry {
    _lock: File,
    path: PathBuf,
    key: DigestBytes,
    columns: Columns,
    dirty: bool,
}

pub struct Column {
    name: &'static str,
    policy: DigestBytes,
}

impl Column {
    pub fn new<T>(policy: impl Serialize) -> Option<Self> {
        let mut digest = Sha256::new();
        serde_json::to_writer(&mut digest, &policy).ok()?;
        Some(Self {
            name: std::any::type_name::<T>(),
            policy: digest.finalize().into(),
        })
    }
}

impl Cache {
    /// Include the executable identity because different builds of the CLI
    /// can have the same package version and implement different projections.
    pub fn open(runtime: &Path, uid: u32, root: &Path) -> Option<Self> {
        if !runtime.is_absolute() || !private_directory(runtime, uid) {
            return None;
        }
        let executable = std::env::current_exe().ok()?;
        let meta = executable.metadata().ok()?;
        let mut namespace = Sha256::new();
        for path in [executable.as_path(), root] {
            namespace.update(path.as_os_str().as_encoded_bytes());
            namespace.update([0]);
        }
        namespace.update(meta.dev().to_le_bytes());
        namespace.update(meta.ino().to_le_bytes());
        namespace.update(meta.ctime().to_le_bytes());
        namespace.update(meta.ctime_nsec().to_le_bytes());
        let directory = runtime.join("bloomery-rust-v1");
        ensure_private(&directory, uid)?;
        Some(Self {
            root: root.to_owned(),
            directory,
            namespace,
            uid,
        })
    }

    /// Each caller holds at most one entry. The caller keeps the exact
    /// string it hashed for parsing and report digests.
    pub fn entry(&self, path: &Path, source: &str) -> Option<Entry> {
        if source.len() > MAX_SOURCE || !path.starts_with(&self.root) {
            return None;
        }
        let key: DigestBytes = self
            .namespace
            .clone()
            .chain_update(path.as_os_str().as_encoded_bytes())
            .chain_update([0])
            .chain_update(source)
            .finalize()
            .into();
        let directory = self.directory.join(format!("{:02x}", key[0]));
        ensure_private(&directory, self.uid)?;
        let lock = File::open(&directory).ok()?;
        lock_shard(&lock, LOCK_WAIT)?;
        let name = format!("{:x}", sha2::digest::Output::<Sha256>::from(key));
        let path = directory.join(name);
        let columns = load(&path, &key, self.uid).unwrap_or_default();
        Some(Entry {
            _lock: lock,
            path,
            key,
            columns,
            dirty: false,
        })
    }
}

fn private_directory(path: &Path, uid: u32) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0)
}

fn ensure_private(path: &Path, uid: u32) -> Option<()> {
    if let Err(error) = fs::DirBuilder::new().mode(0o700).create(path)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return None;
    }
    private_directory(path, uid).then_some(())
}

fn lock_shard(file: &File, budget: Duration) -> Option<()> {
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Some(()),
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < budget => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => return None,
        }
    }
}

fn checksum(key: &DigestBytes, bytes: &[u8]) -> DigestBytes {
    Sha256::new()
        .chain_update(key)
        .chain_update(bytes)
        .finalize()
        .into()
}

fn load(path: &Path, key: &DigestBytes, uid: u32) -> Option<Columns> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file()
        || meta.uid() != uid
        || meta.mode() & 0o077 != 0
        || meta.len() > MAX_ENTRY as u64
    {
        return None;
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .ok()?
        .take(MAX_ENTRY as u64 + 1)
        .read_to_end(&mut data)
        .ok()?;
    let (expected, body) = data.split_at_checked(32)?;
    if data.len() > MAX_ENTRY || checksum(key, body) != expected {
        return None;
    }
    serde_json::from_slice(body).ok()
}

impl Entry {
    pub fn get<T: DeserializeOwned>(&self, column: &Column) -> Option<T> {
        let (policy, value) = self.columns.get(column.name)?;
        if *policy != column.policy {
            return None;
        }
        serde_json::from_str(value.get()).ok()
    }

    pub fn insert<T: Serialize>(&mut self, column: &Column, value: &T) {
        if let Ok(raw) = to_raw_value(value)
            && raw.get().len() <= MAX_ENTRY
        {
            self.columns
                .insert(column.name.to_owned(), (column.policy, raw));
            self.dirty = true;
        }
    }

    pub fn publish(self) {
        if self.dirty {
            let _ = self.save();
        }
    }

    fn save(&self) -> io::Result<()> {
        let body = serde_json::to_vec(&self.columns)?;
        let hash = checksum(&self.key, &body);
        let size = body.len() + hash.len();
        if size > MAX_ENTRY {
            return Ok(());
        }
        // No readers can observe the replacement under the shard lock.
        // A crash leaves a miss, never an unchecked partial value.
        match fs::remove_file(&self.path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        make_room(self.path.parent().unwrap(), size as u64)?;
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.path)?;
        file.write_all(&hash)?;
        file.write_all(&body)
    }
}

/// Evict oldest publications first. Reading a warm entry performs no writes.
fn make_room(dir: &Path, incoming: u64) -> io::Result<()> {
    let mut bytes = incoming.next_multiple_of(4096);
    let mut files = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name();
        if name.len() != 64 || !name.as_encoded_bytes().iter().all(u8::is_ascii_hexdigit) {
            continue;
        }
        let meta = item.metadata()?;
        if meta.is_file() {
            let size = meta.len().next_multiple_of(4096);
            files.push((meta.modified()?, item.path(), size));
            bytes += size;
        }
    }
    if bytes > SHARD_BYTES || files.len() >= SHARD_FILES {
        files.sort_unstable();
        let mut count = files.len();
        for (_, path, size) in files {
            if bytes <= SHARD_BYTES && count < SHARD_FILES {
                break;
            }
            fs::remove_file(path)?;
            count -= 1;
            bytes -= size;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
