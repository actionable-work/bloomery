//! Which files Nix reads from a workspace, and their Git tree.
use super::git::{self, records};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

#[cfg(test)]
mod tests;

/// The directory Nix copies for `.#`.
pub(crate) enum Source {
    /// A Git checkout: Nix reads the tracked files of the whole repository.
    Checkout { top: PathBuf, sub: PathBuf },
    /// A plain directory: Nix reads everything in it.
    Directory(PathBuf),
}

/// Files and empty directories have relative names for the Git index.
#[derive(Default)]
struct Listing {
    files: BTreeSet<Vec<u8>>,
    empty: Vec<Vec<u8>>,
    /// Keep the directories we already opened in case Nix needs their dates.
    directories: Vec<PathBuf>,
    /// Whether some Nix file names `lastModified`.
    dated: bool,
    /// Whether some tracked Nix file names a dirty revision.
    reads_dirty_revision: bool,
}

impl Source {
    /// Nix takes the nearest ancestor on the same device holding `.git`.
    pub(crate) fn find(root: &Path) -> Result<Self, String> {
        let device = root.metadata().map_err(|e| e.to_string())?.dev();
        let top = root
            .ancestors()
            .take_while(|dir| dir.metadata().is_ok_and(|m| m.dev() == device))
            .find(|dir| dir.join(".git").exists());
        Ok(match top {
            Some(top) => Self::Checkout {
                top: top.to_owned(),
                sub: root
                    .strip_prefix(top)
                    .map_err(|e| e.to_string())?
                    .to_owned(),
            },
            None => Self::Directory(root.to_owned()),
        })
    }

    fn top(&self) -> &Path {
        match self {
            Self::Checkout { top, .. } | Self::Directory(top) => top,
        }
    }

    pub(crate) fn holds(&self, path: &Path) -> bool {
        matches!(self, Self::Directory(top) if path.starts_with(top))
    }

    pub(crate) fn subdirectory(&self) -> Option<&Path> {
        match self {
            Self::Checkout { sub, .. } if !sub.as_os_str().is_empty() => Some(sub),
            _ => None,
        }
    }

    fn list(&self) -> Result<Listing, String> {
        let mut listing = Listing::default();
        match self {
            Self::Checkout { top, sub } => {
                tracked(top, &mut listing)?;
                let flake = sub.join("flake.nix");
                if !listing.files.contains(flake.as_os_str().as_bytes()) {
                    return Err("flake.nix is not tracked by Git".into());
                }
            }
            Self::Directory(top) => {
                walk(top, Path::new(""), &mut listing)?;
            }
        }
        Ok(listing)
    }
}

impl Listing {
    fn last_modified(&self, top: &Path) -> Option<u64> {
        if !self.dated {
            return None;
        }
        let files = self
            .files
            .iter()
            .map(|name| modified(&top.join(OsStr::from_bytes(name))));
        self.directories
            .iter()
            .map(|dir| modified(dir))
            .chain(files)
            .max()
    }
}

/// Tracked files still present, which is what Nix reads from a dirty checkout.
fn tracked(top: &Path, listing: &mut Listing) -> Result<(), String> {
    let output = git::run(git::user(top).args(["ls-files", "-z", "--stage"]), b"")?;
    for record in records(&output) {
        let tab = record
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or("unreadable Git index entry")?;
        let (facts, path) = (&record[..tab], &record[tab + 1..]);
        if facts.starts_with(b"160000 ") {
            return Err("the repository has submodules".into());
        }
        if !facts.ends_with(b" 0") {
            return Err("the Git index has unmerged files".into());
        }
        let file = top.join(OsStr::from_bytes(path));
        if file.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            listing.reads_dirty_revision |= nix_file_names(&file, &["dirtyRev", "dirtyShortRev"]);
            listing.files.insert(path.to_vec());
        }
    }
    Ok(())
}

/// Everything but `.git` and `.jj`. Returns whether the directory has entries.
fn walk(top: &Path, relative: &Path, listing: &mut Listing) -> Result<bool, String> {
    let directory = top.join(relative);
    let failed = |e: std::io::Error| format!("cannot read {}: {e}", directory.display());
    let mut entries = false;
    for entry in std::fs::read_dir(&directory).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        if name == ".git" || name == ".jj" {
            continue;
        }
        let path = relative.join(&name);
        let kind = entry.file_type().map_err(failed)?;
        if kind.is_dir() {
            if !walk(top, &path, listing)? {
                listing.empty.push(path.as_os_str().as_bytes().to_vec());
            }
        } else if kind.is_file() || kind.is_symlink() {
            listing.dated |= kind.is_file() && nix_file_names(&top.join(&path), &["lastModified"]);
            listing
                .files
                .insert(path.into_os_string().into_encoded_bytes());
        } else {
            return Err(format!("{} is not a file", path.display()));
        }
        entries = true;
    }
    listing.directories.push(directory);
    Ok(entries)
}

fn timestamp_metadata(path: &Path) -> std::io::Result<std::fs::Metadata> {
    #[cfg(test)]
    tests::TIME_READS.set(tests::TIME_READS.get() + 1);
    path.symlink_metadata()
}

fn modified(path: &Path) -> u64 {
    timestamp_metadata(path).map_or(0, |m| u64::try_from(m.mtime()).unwrap_or(0))
}

/// Whether `path` is a Nix file containing one of `names`.
fn nix_file_names(path: &Path, names: &[&str]) -> bool {
    path.extension().is_some_and(|extension| extension == "nix")
        && std::fs::read(path).is_ok_and(|text| {
            let found = |name: &&str| text.windows(name.len()).any(|w| w == name.as_bytes());
            names.iter().any(found)
        })
}

/// The second the snapshot began, less the lag of the kernel's file clock.
fn start_second() -> u64 {
    SystemTime::now()
        .checked_sub(Duration::from_millis(20))
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs())
}

/// Whether every file was last changed before `start`. Git would not notice a
/// later rewrite of the same size within the second it recorded.
fn settled(top: &Path, files: &BTreeSet<Vec<u8>>, start: u64) -> bool {
    files.iter().all(|file| {
        timestamp_metadata(&top.join(OsStr::from_bytes(file)))
            .is_ok_and(|m| u64::try_from(m.ctime()).is_ok_and(|changed| changed < start))
    })
}

/// A private copy of the workspace index, so that concurrent runs never share
/// one. Keeping the modification time keeps Git's racy-entry detection.
struct Index {
    shared: PathBuf,
    private: PathBuf,
    original_time: Option<SystemTime>,
}

impl Index {
    fn open(generation: &Path, top: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = generation.join("indexes");
        std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
        let shared = directory.join(super::fingerprint(top.as_os_str().as_bytes()));
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let private = shared.with_extension(format!("{}-{serial}", std::process::id()));
        // A missing or unreadable copy only means hashing every file again.
        let copied = shared
            .metadata()
            .and_then(|m| m.modified())
            .and_then(|time| {
                std::fs::copy(&shared, &private)?;
                std::fs::File::options()
                    .write(true)
                    .open(&private)?
                    .set_modified(time)?;
                Ok(time)
            });
        if copied.is_err() {
            let _ = std::fs::remove_file(&private);
        }
        Ok(Self {
            shared,
            private,
            original_time: copied.ok(),
        })
    }

    /// Publish the index as written at `start`, so that Git compares the
    /// contents of anything modified since.
    fn keep(&self, top: &Path, files: &BTreeSet<Vec<u8>>, start: u64) {
        // A matching timestamp can only suppress publication. Git has
        // already staged every file and written the tree for this run.
        if let Some(original) = self.original_time
            && self
                .private
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|time| time == original)
        {
            return;
        }
        if !settled(top, files, start) {
            return;
        }
        let dated = std::fs::File::options()
            .write(true)
            .open(&self.private)
            .and_then(|file| {
                file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(start))
            });
        if dated.is_ok() {
            let _ = std::fs::rename(&self.private, &self.shared);
        }
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.private);
    }
}

/// A tree of the source and the newest time Nix would read from it.
pub(crate) struct Written {
    pub tree: String,
    pub last_modified: Option<u64>,
    pub reads_dirty_revision: bool,
}

/// Write the tree of the source into the generation's repository.
pub(crate) fn write(generation: &Path, source: &Source) -> Result<Written, String> {
    let repo = generation.join("repo");
    let top = source.top();
    let start = start_second();
    let listing = source.list()?;
    let last_modified = listing.last_modified(top);
    let index = Index::open(generation, top)?;
    let store = || {
        let mut command = git::private(&repo);
        command
            .arg("--work-tree")
            .arg(top)
            .current_dir(top)
            .env("GIT_INDEX_FILE", &index.private);
        command
    };
    stage(&store, &listing.files)?;
    let mut tree = git::line(store().arg("write-tree"), b"")?;
    for directory in &listing.empty {
        let parts: Vec<_> = directory.split(|byte| *byte == b'/').collect();
        tree = graft(&repo, Some(&tree), &parts)?;
    }
    index.keep(top, &listing.files, start);
    Ok(Written {
        tree,
        last_modified,
        reads_dirty_revision: listing.reads_dirty_revision,
    })
}

fn stage(
    store: &dyn Fn() -> std::process::Command,
    files: &BTreeSet<Vec<u8>>,
) -> Result<(), String> {
    let indexed = || git::run(store().args(["ls-files", "-z"]), b"");
    let update = |flags: &[&str], paths: Vec<&[u8]>| {
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path);
            input.push(0);
        }
        git::run(
            store()
                .arg("update-index")
                .args(flags)
                .args(["-z", "--stdin"]),
            &input,
        )
    };
    let before = indexed()?;
    let gone = records(&before).filter(|path| !files.contains(*path));
    update(&["--force-remove"], gone.collect())?;
    let all = files.iter().map(Vec::as_slice).collect();
    update(&["--add", "--replace"], all)?;
    // Git skips some names with only a warning.
    let after = indexed()?;
    if !records(&after).eq(files.iter().map(Vec::as_slice)) {
        return Err("Git cannot record every file name".into());
    }
    Ok(())
}

/// Git trees hold empty directories, though the index does not.
fn graft(repo: &Path, tree: Option<&str>, parts: &[&[u8]]) -> Result<String, String> {
    let listed = match tree {
        Some(tree) => git::run(git::private(repo).args(["ls-tree", "-z", tree]), b"")?,
        None => Vec::new(),
    };
    let mut input = Vec::new();
    let Some((first, rest)) = parts.split_first() else {
        return git::line(git::private(repo).args(["mktree", "-z"]), &input);
    };
    let mut child = None;
    for record in records(&listed) {
        let mut halves = record.splitn(2, |byte| *byte == b'\t');
        let (facts, name) = (halves.next().unwrap_or_default(), halves.next());
        if name == Some(*first) {
            let oid = facts
                .rsplit(|byte| *byte == b' ')
                .next()
                .unwrap_or_default();
            child = Some(String::from_utf8_lossy(oid).into_owned());
        } else {
            input.extend_from_slice(record);
            input.push(0);
        }
    }
    let child = graft(repo, child.as_deref(), rest)?;
    input.extend_from_slice(format!("040000 tree {child}\t").as_bytes());
    input.extend_from_slice(first);
    input.push(0);
    git::line(git::private(repo).args(["mktree", "-z"]), &input)
}

/// What Nix reads of a checkout besides its files.
pub(crate) enum Checkout {
    /// Nothing differs from `HEAD`, so Nix reads that commit.
    Clean { head: String, shallow: bool },
    /// Nix reads the files and reports `HEAD`'s time.
    Dirty { committed: Option<u64> },
}

/// Nix reads a clean checkout from Git's objects and a dirty one from disk.
/// The two differ when attributes or settings convert contents on checkout.
pub(crate) fn checkout(top: &Path, tree: &str) -> Result<Checkout, String> {
    let ask = |args: &[&str]| git::line(git::user(top).args(args), b"").ok();
    let status = git::run(
        git::user(top).args(["status", "--porcelain", "--untracked-files=no"]),
        b"",
    )?;
    // `HEAD`'s commit, tree and time, or nothing before the first commit.
    let head = ask(&[
        "log",
        "-1",
        "--no-show-signature",
        "--format=%H %T %ct",
        "HEAD",
    ]);
    let mut head = head.as_deref().unwrap_or_default().split(' ');
    let (commit, recorded, time) = (head.next(), head.next(), head.next());
    let Some(commit) = commit.filter(|c| !c.is_empty() && status.is_empty()) else {
        return Ok(Checkout::Dirty {
            committed: time.and_then(|time| time.parse().ok()),
        });
    };
    if recorded != Some(tree) {
        return Err("Git checks out other bytes or modes than it stores".into());
    }
    let shallow = ask(&["rev-parse", "--is-shallow-repository"]).as_deref() == Some("true");
    Ok(Checkout::Clean {
        head: commit.to_owned(),
        shallow,
    })
}
