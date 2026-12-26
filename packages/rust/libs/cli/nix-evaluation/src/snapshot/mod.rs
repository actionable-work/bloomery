//! A locked copy of what Nix reads from a workspace.
//!
//! Nix keeps flake records per locked source. A directory without Git, or a
//! dirty checkout, has no such lock, so its content is recorded in a private
//! repository, copied to the store from there and locked by its hash.
mod git;
mod metadata;
mod records;
mod source;
mod store;
mod tree;

pub use metadata::PlanCache;
pub use records::Records;
pub use source::Source;
use store::prune_records;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The content Nix would read from a workspace, and how to lock it.
#[derive(Debug, Clone)]
pub struct Snapshot {
    generation: PathBuf,
    root: PathBuf,
    tree: String,
    dir: Option<PathBuf>,
    origin: Origin,
}

#[derive(Debug, Clone)]
enum Origin {
    /// A clean checkout, locked to its own commit.
    Revision { query: String },
    /// Anything else, locked by content so that no revision is invented.
    Content { last_modified: Option<u64> },
}

/// A locked flake reference, and the store path it names if Bloomery made it.
#[derive(Debug, Clone)]
pub struct Locked {
    pub reference: String,
    pub store_path: Option<String>,
}

impl Snapshot {
    /// Record the workspace in the store under `cache`. The error names why the
    /// snapshot could not hold exactly what Nix reads.
    pub fn take(cache: &Path, root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let generation = store::generation(cache)?;
        Self::capture(generation, root)
    }

    fn capture(generation: PathBuf, root: PathBuf) -> Result<Self, String> {
        let source = tree::Source::find(&root)?;
        if source.holds(&generation.join("repo")) {
            return Err("the Bloomery cache is inside the workspace".into());
        }
        let written = tree::write(&generation, &source)?;
        let origin = match &source {
            tree::Source::Directory(_) => Origin::Content {
                last_modified: written.last_modified,
            },
            tree::Source::Checkout { top, .. } => match tree::checkout(top, &written.tree)? {
                tree::Checkout::Clean { head, shallow } => {
                    let shallow = if shallow { "&shallow=1" } else { "" };
                    Origin::Revision {
                        query: format!("git+file://{}?rev={head}{shallow}", url_path(top)),
                    }
                }
                // A locked reference cannot carry them.
                tree::Checkout::Dirty { .. } if written.reads_dirty_revision => {
                    return Err("a Nix file reads the dirty revision".into());
                }
                tree::Checkout::Dirty { committed } => Origin::Content {
                    last_modified: committed,
                },
            },
        };
        Ok(Self {
            dir: source.subdirectory().map(Path::to_owned),
            generation,
            root,
            tree: written.tree,
            origin,
        })
    }

    /// Lock the snapshot. Content is first copied to the Nix store, which Nix
    /// remembers for the same commit.
    pub fn lock(&self, nix: &OsStr) -> Result<Locked, String> {
        let (mut reference, store_path) = match &self.origin {
            Origin::Revision { query } => (query.clone(), None),
            Origin::Content { last_modified } => {
                let (store_path, hash) = self.fetch(nix)?;
                let mut reference = format!(
                    "path:{}?narHash={}",
                    url_path(Path::new(&store_path)),
                    url_path(Path::new(&hash))
                );
                if let Some(time) = last_modified {
                    reference.push_str(&format!("&lastModified={time}"));
                }
                (reference, Some(store_path))
            }
        };
        if let Some(dir) = &self.dir {
            reference.push_str("&dir=");
            reference.push_str(&url_path(dir));
        }
        Ok(Locked {
            reference,
            store_path,
        })
    }

    fn fetch(&self, nix: &OsStr) -> Result<(String, String), String> {
        let repo = self.generation.join("repo");
        let commit = git::commit(&repo, &self.tree)?;
        let output = Command::new(nix)
            // A locked URL needs no flake registry, which may be unreachable.
            .args(["flake", "prefetch", "--json"])
            .args(["--option", "flake-registry", ""])
            .arg(format!("git+file://{}?rev={commit}", url_path(&repo)))
            .current_dir(&self.root)
            .output()
            .map_err(|error| format!("cannot run Nix: {error}"))?;
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        match (value["storePath"].as_str(), value["hash"].as_str()) {
            (Some(path), Some(hash)) if output.status.success() => {
                Ok((path.to_owned(), hash.to_owned()))
            }
            _ => {
                let error = String::from_utf8_lossy(&output.stderr);
                let reason = error.lines().find(|line| line.contains("error"));
                Err(format!(
                    "cannot fetch the snapshot: {}",
                    reason.unwrap_or("no message").trim()
                ))
            }
        }
    }

    /// Where to keep this workspace's garbage collection root named `label`.
    /// It goes away with the generation.
    pub fn root_link(&self, label: &str) -> Option<PathBuf> {
        let roots = self.generation.join("roots");
        std::fs::create_dir_all(&roots).ok()?;
        let workspace = fingerprint(self.root.as_os_str().as_encoded_bytes());
        Some(roots.join(format!("{workspace}-{label}")))
    }

    /// Paths that differ between this snapshot and the workspace now.
    pub fn changed(&self) -> Result<Vec<String>, String> {
        let now = Self::capture(self.generation.clone(), self.root.clone())?;
        if now.tree == self.tree {
            return Ok(Vec::new());
        }
        let paths = git::difference(&self.generation.join("repo"), &self.tree, &now.tree)?;
        Ok(if paths.is_empty() {
            vec!["(directories)".into()]
        } else {
            paths
        })
    }
}

/// Take and lock a snapshot, rebuilding the repository once if it may be
/// damaged: Git keeps an object it has, however broken.
fn locked(cache: &Path, nix: &OsStr, root: &Path) -> Result<(Snapshot, Locked), String> {
    let attempt = || {
        let snapshot = Snapshot::take(cache, root)?;
        let locked = snapshot.lock(nix)?;
        Ok((snapshot, locked))
    };
    attempt().or_else(|error: String| {
        if !store::damaged(cache)? {
            return Err(error);
        }
        store::discard(cache)?;
        attempt()
    })
}

fn url_path(path: &Path) -> String {
    let mut url = String::new();
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/._-".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

/// Stable short name for bytes, for file and directory names.
fn fingerprint(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}
