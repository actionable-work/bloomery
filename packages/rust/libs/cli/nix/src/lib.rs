//! Nix CLI conventions shared by the commands that drive Nix.

pub mod cutoff;
mod path_info;
mod store;
mod system;

pub use path_info::{PathEntry, PathInfo, parse_path_info};
pub use store::{
    batch_build_args, eval_base_args, evaluated_derivation, full_store_path, is_store_path,
    parse_cannot_build, valid_derivation_path,
};
pub use system::{deduplicate_systems, host_nix_system, valid_system_name};

use std::{fs, path::Path};

pub fn visit_evaluation_inputs(
    dir: &Path,
    visit: &mut impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if !matches!(
                entry.file_name().to_str(),
                Some(".git" | ".jj" | ".direnv" | "node_modules" | "target")
            ) {
                visit_evaluation_inputs(&path, visit)?;
            }
        } else if (kind.is_file() || kind.is_symlink())
            && (path.extension().is_some_and(|ext| ext == "nix")
                || matches!(
                    entry.file_name().to_str(),
                    Some("flake.lock" | "Cargo.toml" | "Cargo.lock" | "bloomery.lock")
                )
                || path.ends_with(".bloomery/config.toml"))
        {
            visit(&path)?;
        }
    }
    Ok(())
}

/// Drain both pipes while monitoring an owned Nix process for cancellation.
pub fn cancellable_output(
    command: &mut std::process::Command,
    canceled: impl Fn() -> bool,
) -> std::io::Result<std::process::Output> {
    cancellable_input_output(command, None, canceled)
}

pub fn cancellable_input_output(
    command: &mut std::process::Command,
    input: Option<String>,
    canceled: impl Fn() -> bool,
) -> std::io::Result<std::process::Output> {
    use std::{
        io::{self, Read, Write},
        process::{Output, Stdio},
        thread,
        time::Duration,
    };
    fn drain(mut pipe: impl Read) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
    if canceled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Descendants may keep descriptors open even after the child exits.
    // Owned threads detach on cancellation, including a blocked stdin writer.
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdin = child.stdin.take();
    let out = thread::spawn(move || drain(stdout));
    let err = thread::spawn(move || drain(stderr));
    let writer = input.map(|data| thread::spawn(move || stdin.unwrap().write_all(data.as_bytes())));
    loop {
        match child.try_wait() {
            Ok(Some(status))
                if out.is_finished()
                    && err.is_finished()
                    && writer.as_ref().is_none_or(|w| w.is_finished()) =>
            {
                if let Some(writer) = writer {
                    writer.join().unwrap()?;
                }
                return Ok(Output {
                    status,
                    stdout: out.join().unwrap()?,
                    stderr: err.join().unwrap()?,
                });
            }
            Ok(_) if !canceled() => thread::sleep(Duration::from_millis(10)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                result?;
                return Err(io::ErrorKind::Interrupted.into());
            }
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct EvalCost {
    pub thunks: u64,
    pub bytes: u64,
    pub cpu_ms: u64,
}

impl EvalCost {
    pub fn read(stats: &Path) -> Result<Self, String> {
        let bytes = fs::read(stats).map_err(|e| format!("cannot read NIX_SHOW_STATS_PATH: {e}"))?;
        let data: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        Ok(EvalCost {
            thunks: data["nrThunks"].as_u64().ok_or("missing Nix nrThunks")?,
            bytes: data["gc"]["totalBytes"]
                .as_u64()
                .ok_or("missing Nix gc.totalBytes")?,
            cpu_ms: (data["cpuTime"]
                .as_f64()
                .or_else(|| data["time"]["cpu"].as_f64())
                .ok_or("missing Nix CPU time")?
                * 1000.0)
                .round() as u64,
        })
    }

    pub fn marginal(self, common: Self) -> Self {
        Self {
            thunks: self.thunks.saturating_sub(common.thunks),
            bytes: self.bytes.saturating_sub(common.bytes),
            cpu_ms: self.cpu_ms.saturating_sub(common.cpu_ms),
        }
    }
}

impl EvalCost {
    pub fn metrics(self) -> serde_json::Value {
        serde_json::json!({"thunks":self.thunks,"allocated_bytes":self.bytes,"cpu_ms":self.cpu_ms})
    }

    pub fn cached(row: &serde_json::Value, inputs: &str) -> Option<Self> {
        if row.as_object()?.len() != 4 || row["inputs"] != inputs {
            return None;
        }
        Some(Self {
            thunks: row["thunks"].as_u64()?,
            bytes: row["allocated_bytes"].as_u64()?,
            cpu_ms: row["cpu_ms"].as_u64()?,
        })
    }
}

/// Shared work forced by an evaluation projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EvalBaseline {
    #[default]
    Discovery,
    Workspace,
}

pub enum Projection {
    Plan,
    Anchor,
    Check,
}

/// Marginals depend on the shared anchor, which can finish after a check.
#[derive(Default)]
pub struct EvalSamples {
    pub anchor: Option<EvalCost>,
    pending: Vec<(String, EvalCost)>,
    pub rows: std::collections::BTreeMap<String, EvalCost>,
}

impl EvalSamples {
    pub fn record(
        &mut self,
        key: &str,
        kind: &Projection,
        cost: EvalCost,
        mut publish: impl FnMut(&str, EvalCost) -> Result<(), String>,
    ) -> Result<(), String> {
        match kind {
            Projection::Plan => {
                publish(key, cost)?;
                self.rows.insert(key.into(), cost);
                return Ok(());
            }
            Projection::Anchor => {
                publish(key, cost)?;
                self.anchor = Some(cost);
            }
            Projection::Check => self.pending.push((key.into(), cost)),
        }
        if let Some(anchor) = self.anchor {
            for (key, raw) in self.pending.drain(..) {
                let marginal = raw.marginal(anchor);
                publish(&key, marginal)?;
                self.rows.insert(key, marginal);
            }
        }
        Ok(())
    }
}

/// Quote a value as a Nix string literal that never interpolates.
pub fn nix_string_literal(value: &str) -> String {
    let mut literal = String::with_capacity(value.len() + 2);
    literal.push('"');
    for character in value.chars() {
        match character {
            '"' => literal.push_str("\\\""),
            '\\' => literal.push_str("\\\\"),
            '$' => literal.push_str("\\$"),
            '\n' => literal.push_str("\\n"),
            '\r' => literal.push_str("\\r"),
            '\t' => literal.push_str("\\t"),
            other => literal.push(other),
        }
    }
    literal.push('"');
    literal
}

pub mod reads {
    //! Private read manifests for pure, local evaluations. A failed probe is a miss.
    type Digest = fn(&[u8]) -> String;

    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    mod linux {
        //! File watches avoid guessing which builtins appear in a Nix debug log.
        use std::collections::{BTreeMap, BTreeSet};
        use std::ffi::{CString, c_char, c_int};
        use std::fs::File;
        use std::io::{ErrorKind, Read};
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::path::Path;

        unsafe extern "C" {
            fn inotify_init1(flags: c_int) -> c_int;
            fn inotify_add_watch(fd: c_int, path: *const c_char, mask: u32) -> c_int;
        }

        const OPEN: u32 = 0x20;
        const ONESHOT: u32 = 0x80000000;
        const IGNORED: u32 = 0x8000;
        // Reject writes, attribute changes, moves, entry creation and removal.
        const MUTATION: u32 = 0x0fce;

        pub struct Watch {
            queue: File,
            files: BTreeMap<i32, String>,
        }

        impl Watch {
            pub fn start(root: &Path, entries: &BTreeMap<String, u32>) -> Option<Self> {
                // Linux O_NONBLOCK | O_CLOEXEC on x86_64.
                let fd = unsafe { inotify_init1(0x800 | 0x80000) };
                if fd < 0 {
                    return None;
                }
                // SAFETY: the successful syscall returned a new, owned descriptor.
                let queue = unsafe { File::from_raw_fd(fd) };
                let mut files = BTreeMap::new();
                for (name, mode) in entries {
                    let mask = match mode & 0o170000 {
                        // Watch each content at most once. Parent watches continue
                        // to reject mutations after the first open.
                        0o100000 => OPEN | MUTATION | ONESHOT,
                        0o040000 => MUTATION,
                        _ => continue,
                    };
                    let path = CString::new(root.join(name).as_os_str().as_encoded_bytes()).ok()?;
                    // SAFETY: path is NUL terminated and alive throughout the syscall.
                    let wd = unsafe { inotify_add_watch(queue.as_raw_fd(), path.as_ptr(), mask) };
                    if wd < 0 || files.insert(wd, name.clone()).is_some() {
                        return None;
                    }
                }
                Some(Self { queue, files })
            }

            pub fn finish(mut self) -> Option<BTreeSet<String>> {
                let mut opened = BTreeSet::new();
                let mut buf = [0; 8192];
                loop {
                    match self.queue.read(&mut buf) {
                        Err(e) if e.kind() == ErrorKind::WouldBlock => return Some(opened),
                        Err(_) | Ok(0) => return None,
                        Ok(count) => {
                            // A direct file open has a 16-byte header and no name.
                            // Overflow, ignored watches and directory events fail closed.
                            if count % 16 != 0 {
                                return None;
                            }
                            for event in buf[..count].as_chunks::<16>().0 {
                                let wd = i32::from_ne_bytes(event[..4].try_into().ok()?);
                                let mask = u32::from_ne_bytes(event[4..8].try_into().ok()?);
                                let name = self.files.get(&wd)?;
                                if mask == IGNORED && opened.contains(name) {
                                    continue;
                                }
                                if mask != OPEN || event[12..] != [0; 4] {
                                    return None;
                                }
                                opened.insert(name.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    pub struct Trace<'a> {
        reads: &'a Reads,
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        watch: linux::Watch,
    }

    impl Trace<'_> {
        pub fn finish(self) -> Option<BTreeSet<String>> {
            let reads = self.reads;
            let files = self.verified();
            if files.is_none() {
                reads.warn("incomplete or unstable evaluation trace");
            }
            files
        }

        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        fn verified(self) -> Option<BTreeSet<String>> {
            let files = self.watch.finish()?;
            if self.reads.warning.get().is_some()
                || !files.contains("flake.nix")
                || !files.contains("flake.lock")
            {
                return None;
            }
            for name in &files {
                let bytes = fs::read(self.reads.root.join(name)).ok()?;
                if (self.reads.digest)(&bytes) != *self.reads.tree.contents.get(name)? {
                    return None;
                }
            }
            Some(files)
        }

        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        fn verified(self) -> Option<BTreeSet<String>> {
            None
        }
    }

    #[derive(Default, Debug)]
    struct Tree {
        modes: BTreeMap<String, u32>,
        links: BTreeMap<String, String>,
        contents: BTreeMap<String, String>,
        bytes: u64,
    }

    #[cfg(unix)]
    impl Tree {
        fn scan(&mut self, root: &Path, git: bool, digest: Digest) -> Option<()> {
            self.modes.insert(String::new(), 0o040000);
            if git {
                let index = output(root, "git", &["ls-files", "--cached", "-z"])?;
                self.tracked(root, &index, digest)
            } else {
                self.walk(root, root, digest)
            }
        }

        fn tracked(&mut self, root: &Path, index: &[u8], digest: Digest) -> Option<()> {
            for entry in index.split(|b| *b == 0).filter(|e| !e.is_empty()) {
                let name = Path::new(std::str::from_utf8(entry).ok()?);
                let mut path = root.to_owned();
                for part in name {
                    path.push(part);
                    let relative = path.strip_prefix(root).ok()?.to_str()?;
                    if !self.modes.contains_key(relative) {
                        self.add(root, &path, digest, false)?;
                    }
                    if relative != name.to_str()? && self.modes[relative] & 0o170000 != 0o040000 {
                        return None;
                    }
                }
            }
            Some(())
        }

        fn walk(&mut self, root: &Path, dir: &Path, digest: Digest) -> Option<()> {
            for entry in fs::read_dir(dir).ok()? {
                self.add(root, &entry.ok()?.path(), digest, true)?;
            }
            Some(())
        }

        fn add(&mut self, root: &Path, path: &Path, digest: Digest, recurse: bool) -> Option<()> {
            use std::os::unix::fs::MetadataExt;
            let name = path.strip_prefix(root).ok()?.to_str()?.to_owned();
            let meta = path.symlink_metadata().ok()?;
            self.bytes = self.bytes.checked_add(meta.len())?;
            if self.modes.len() >= 50000 || self.bytes > 256 * 1024 * 1024 {
                return None;
            }
            self.modes.insert(name.clone(), meta.mode());
            if meta.is_dir() {
                if recurse {
                    self.walk(root, path, digest)?;
                }
            } else if meta.is_symlink() {
                self.links
                    .insert(name, fs::read_link(path).ok()?.to_str()?.to_owned());
            } else if meta.is_file() && meta.nlink() == 1 {
                self.contents.insert(name, digest(&fs::read(path).ok()?));
            } else {
                return None;
            }
            Some(())
        }
    }

    // Exercise both plain and filtered copies after the store has been populated.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn warm_copies(directory: &Path) -> Option<()> {
        struct Probe(PathBuf);
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = directory.join(format!("probe-{}", std::process::id()));
        fs::create_dir(&root).ok()?;
        let _cleanup = Probe(root.clone());
        fs::create_dir(root.join("filtered")).ok()?;
        fs::write(root.join("plain"), "plain").ok()?;
        fs::write(root.join("import.nix"), "42").ok()?;
        fs::write(root.join("filtered/input"), "filtered").ok()?;
        fs::write(
            root.join("flake.nix"),
            r#"{
          outputs = {self}: {
            probe = [ "${./plain}" (import (builtins.path { path = ./import.nix; })) (builtins.path {
              path = ./filtered;
              filter = path: type: true;
            }) ];
          };
        }"#,
        )
        .ok()?;
        let eval = || {
            output(
                &root,
                "nix",
                &["eval", "--no-eval-cache", "--json", "path:.#probe"],
            )
        };
        eval()?;
        let mut tree = Tree::default();
        tree.scan(&root, false, |_| String::new())?;
        let watch = linux::Watch::start(&root, &tree.modes)?;
        eval()?;
        let opened = watch.finish()?;
        ["plain", "filtered/input", "import.nix"]
            .iter()
            .all(|name| opened.contains(*name))
            .then_some(())
    }

    fn output(root: &Path, program: &str, args: &[&str]) -> Option<Vec<u8>> {
        let result = Command::new(program)
            .current_dir(root)
            .args(args)
            .output()
            .ok()?;
        result.status.success().then_some(result.stdout)
    }

    fn git_identity(root: &Path, digest: Digest) -> Option<String> {
        if !root.join(".git").exists() {
            if root.ancestors().any(|p| p.join(".git").exists()) {
                return None;
            }
            return Some("path".into());
        }
        let git = |args: &[&str]| output(root, "git", args);
        let mut bytes = git(&["rev-parse", "HEAD"])?;
        let index = git(&["ls-files", "--stage", "-z"])?;
        if index
            .split(|b| *b == 0)
            .any(|line| line.starts_with(b"160000 "))
        {
            return None;
        }
        bytes.extend(index);
        let changed = git(&["diff", "--no-ext-diff", "--name-only", "-z", "HEAD"])?;
        // Clean Git sources can be served directly from the object database.
        if changed.is_empty() {
            return None;
        }
        bytes.extend(changed);
        Some(digest(&bytes))
    }

    fn supported(config: &Value) -> bool {
        let setting = |key: &str| &config[key]["value"];
        setting("pure-eval") == true
            && setting("lazy-trees") == true
            && setting("accept-flake-config") == false
            && setting("allow-unsafe-native-code-during-evaluation") == false
            && setting("plugin-files") == &json!([])
    }

    fn locked(root: &Path, digest: Digest) -> Option<String> {
        let bytes = match fs::read(root.join("flake.lock")) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(String::new()),
            _ => return None,
        };
        let lock: Value = serde_json::from_slice(&bytes).ok()?;
        for (name, node) in lock["nodes"].as_object()? {
            if name == &lock["root"] {
                continue;
            }
            let input = &node["locked"];
            if !matches!(
                input["type"].as_str()?,
                "github" | "gitlab" | "tarball" | "git"
            ) || !input["narHash"].as_str()?.starts_with("sha256-")
            {
                return None;
            }
        }
        Some(digest(&bytes))
    }

    pub fn broad_inputs(
        root: &Path,
        version: &[u8],
        canceled: impl Fn() -> bool,
        digest: fn(&[u8]) -> [u8; 32],
    ) -> Result<Vec<u8>, String> {
        let mut inputs = root.as_os_str().as_encoded_bytes().to_vec();
        inputs.push(0);
        inputs.extend(version);
        inputs.extend(b"\0fixed-evaluation-baseline-v1\0");
        super::visit_evaluation_inputs(root, &mut |path| {
            if canceled() {
                return Err(std::io::Error::other("evaluation profiling canceled"));
            }
            inputs.extend(
                path.strip_prefix(root)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes(),
            );
            inputs.push(0);
            inputs.extend(digest(&fs::read(path)?));
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        Ok(inputs)
    }

    pub struct Sample<'a> {
        pub id: &'a str,
        pub names: &'a [String],
        pub anchor: &'a str,
        pub marginal: &'a str,
        pub kind: &'a super::Projection,
        pub plan_entry: Option<&'a str>,
    }

    #[derive(Debug, Clone)]
    pub struct Reads {
        digest: Digest,
        root: PathBuf,
        directory: PathBuf,
        identity: String,
        tree: Arc<Tree>,
        warning: Arc<OnceLock<String>>,
        validated: Arc<std::sync::Mutex<BTreeMap<String, bool>>>,
    }

    fn hash(digest: Digest, value: &Value) -> String {
        digest(&serde_json::to_vec(value).unwrap())
    }

    #[derive(Default, Debug, Clone)]
    pub struct RunReads {
        snapshot: Arc<OnceLock<Option<Reads>>>,
        warning: Arc<OnceLock<String>>,
    }

    impl RunReads {
        pub fn debug_flag(&self) -> Option<&'static str> {
            self.snapshot.get()?.as_ref().map(|_| "--debug")
        }

        // A warm probe cannot rule out a hit for an individual source.
        // Debug messages only veto publication, never establish a read set.
        pub fn observe(&self, output: &std::process::Output) {
            if let Some(Some(reads)) = self.snapshot.get() {
                let prefix = format!("source path '{}", reads.root.display());
                if String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .any(|line| line.contains(&prefix) && line.contains("cache hit"))
                {
                    reads.warn("Nix served a workspace source from cache");
                }
            }
        }

        pub fn warning(&self) -> Option<&str> {
            self.warning.get().map(String::as_str)
        }

        pub fn open(
            &self,
            root: &Path,
            system: &str,
            expression: &str,
            digest: Digest,
        ) -> Option<Reads> {
            if std::env::var_os("BLOOMERY_TRACE_READS").as_deref()
                != Some(std::ffi::OsStr::new("1"))
            {
                return None;
            }
            self.snapshot
                .get_or_init(|| {
                    let reads = Reads::open(root, self.warning.clone(), expression, digest);
                    if reads.is_none() {
                        let _ = self
                            .warning
                            .set("unsupported evaluator, workspace or trace configuration".into());
                    }
                    reads
                })
                .as_ref()?
                .for_system(root, system)
        }
    }

    /// Preserve the entire plan entry, including optional cutoff inputs.
    pub fn plan(
        cache: Option<&Reads>,
        names: &[String],
        record: bool,
        legacy: bool,
        evaluate: impl FnOnce(&[String], bool) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let projection = |name: &str| json!(["plan", record, name]);
        let mut hits = serde_json::Map::new();
        let mut missing = Vec::new();
        for name in names {
            if let Some(entry) = cache.and_then(|c| c.lookup(&projection(name)))
                && let Ok(value) = serde_json::from_str::<Value>(&entry)
                && let (true, Some(path)) = super::evaluated_derivation(&value)
                && Path::new(&path).is_file()
            {
                hits.insert(name.clone(), value);
            } else {
                missing.push(name.clone());
            }
        }
        if missing.is_empty() {
            return Ok(json!({"legacy":legacy, "plan":hits}));
        }
        let trace = cache.and_then(Reads::start);
        let mut value = evaluate(&missing, trace.is_some())?;
        let Some(entries) = value.get_mut("plan").and_then(Value::as_object_mut) else {
            return Err("Nix check catalog has no plan map".into());
        };
        if let Some(cache) = cache
            && let Some(key) = trace
                .and_then(Trace::finish)
                .and_then(|files| cache.manifest(&files))
        {
            for name in missing {
                if let Some(entry) = entries.get(&name)
                    && matches!(super::evaluated_derivation(entry), (true, Some(_)))
                {
                    cache.publish(&projection(&name), &key, &entry.to_string());
                }
            }
        }
        entries.extend(hits);
        Ok(value)
    }

    impl Reads {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        pub fn open(
            root: &Path,
            warning: Arc<OnceLock<String>>,
            expression: &str,
            digest: Digest,
        ) -> Option<Self> {
            let version = output(root, "nix", &["--version"])?;
            if !std::str::from_utf8(&version)
                .ok()?
                .split_whitespace()
                .last()?
                .starts_with("2.35.")
            {
                return None;
            }
            let config = output(root, "nix", &["config", "show", "--json"])?;
            if !supported(&serde_json::from_slice(&config).ok()?) {
                return None;
            }
            let git = git_identity(root, digest)?;
            let mut tree = Tree::default();
            tree.scan(root, git != "path", digest)?;
            if !tree.contents.contains_key("flake.lock") {
                return None;
            }
            let base = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
            let directory = base.join("bloomery/check/reads-v2");
            if directory.starts_with(root) {
                return None;
            }
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&directory)
                .ok()?;
            if warm_copies(&directory).is_none() {
                let _ = warning.set("warm Nix source copies could not be traced".into());
                return None;
            }
            let identity = hash(
                digest,
                &json!([
                    root.to_str()?,
                    version,
                    digest(&config),
                    git,
                    locked(root, digest)?,
                    tree.modes,
                    tree.links,
                    expression
                ]),
            );
            Some(Self {
                digest,
                root: root.into(),
                directory,
                identity,
                tree: Arc::new(tree),
                warning,
                validated: Default::default(),
            })
        }

        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        pub fn open(_: &Path, _: Arc<OnceLock<String>>, _: &str, _: Digest) -> Option<Self> {
            None
        }

        pub fn for_system(&self, root: &Path, system: &str) -> Option<Self> {
            if root != self.root {
                return None;
            }
            let mut scoped = self.clone();
            scoped.identity = hash(self.digest, &json!([self.identity, system]));
            Some(scoped)
        }

        fn warn(&self, reason: &str) {
            let _ = self.warning.set(reason.into());
        }

        pub fn start(&self) -> Option<Trace<'_>> {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                let watch = linux::Watch::start(&self.root, &self.tree.modes).or_else(|| {
                    self.warn("inotify watches exhausted or unavailable");
                    None
                })?;
                Some(Trace { reads: self, watch })
            }
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            None
        }

        pub fn record_sample(&self, trace: Option<Trace<'_>>, sample: Sample<'_>) {
            let Some(key) = trace
                .and_then(Trace::finish)
                .and_then(|files| self.manifest(&files))
            else {
                return;
            };
            let label = match sample.kind {
                super::Projection::Plan => "plan",
                super::Projection::Check => sample.marginal,
                super::Projection::Anchor => sample.anchor,
            };
            self.publish(&json!(["cost", label, sample.names]), &key, sample.id);
            if let ([name], Some(drv)) = (sample.names, sample.plan_entry) {
                self.publish(&json!(["plan", false, name]), &key, drv);
                self.publish(&json!(["plan", true, name]), &key, drv);
            }
        }

        pub fn sample(
            &self,
            kind: &str,
            attrs: &[String],
            run: &Path,
            force: bool,
        ) -> (String, bool) {
            let projection = json!(["cost", kind, attrs]);
            if !force
                && let Some(stored) = self.lookup(&projection)
                && stored.len() == 64
                && stored.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return (stored, true);
            }
            // Only a finished trace can make a new sample reachable.
            (
                hash(self.digest, &json!([run, self.identity, projection])),
                false,
            )
        }

        fn path(&self, projection: &Value) -> PathBuf {
            self.directory.join(hash(
                self.digest,
                &json!([self.root, self.identity, projection]),
            ))
        }

        fn key(&self, files: &BTreeSet<String>) -> Option<String> {
            let inputs = files
                .iter()
                .map(|name| Some((name, self.tree.contents.get(name)?)))
                .collect::<Option<Vec<_>>>()?;
            Some(hash(self.digest, &json!([self.identity, inputs])))
        }

        pub fn lookup(&self, projection: &Value) -> Option<String> {
            let bytes = fs::read(self.path(projection)).ok()?;
            let (key, value, checksum): (String, String, String) =
                serde_json::from_slice(&bytes).ok()?;
            if hash(self.digest, &json!([projection, key, value])) != checksum
                || !key.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return None;
            }
            let mut validated = self.validated.lock().ok()?;
            if !*validated
                .entry(key.clone())
                .or_insert_with(|| self.validate(&key))
            {
                return None;
            }
            Some(value)
        }

        fn validate(&self, key: &str) -> bool {
            let path = self.directory.join(format!("{key}.inputs"));
            fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .and_then(|files| self.key(&files))
                .as_deref()
                == Some(key)
        }

        pub fn manifest(&self, files: &BTreeSet<String>) -> Option<String> {
            let key = self.key(files)?;
            let path = self.directory.join(format!("{key}.inputs"));
            self.write(path, serde_json::to_vec(files).ok()?)?;
            Some(key)
        }

        pub fn publish(&self, projection: &Value, key: &str, value: &str) -> Option<()> {
            let checksum = hash(self.digest, &json!([projection, key, value]));
            self.write(
                self.path(projection),
                serde_json::to_vec(&(key, value, checksum)).ok()?,
            )
        }

        fn write(&self, path: PathBuf, body: Vec<u8>) -> Option<()> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let temp = path.with_extension(format!(
                "{}-{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut options = fs::OpenOptions::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.create_new(true).write(true).open(&temp).ok()?;
            let result = file.write_all(&body).and_then(|_| fs::rename(&temp, path));
            if result.is_err() {
                let _ = fs::remove_file(temp);
            }
            result.ok()
        }
    }

    #[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
    mod tests {
        use super::*;
        use std::os::unix::fs::symlink;

        fn digest(bytes: &[u8]) -> String {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            bytes.hash(&mut h);
            h.finish().to_string()
        }
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        impl Fixture {
            fn new(case: &str) -> Self {
                let root = std::env::temp_dir()
                    .join(format!("bloomery-reads-{}-{case}", std::process::id()));
                fs::create_dir(&root).unwrap();
                fs::create_dir(root.join("src")).unwrap();
                for name in ["flake.nix", "flake.lock", "other.nix", "src/input"] {
                    fs::write(root.join(name), "a").unwrap();
                }
                Self(root)
            }
            fn snapshot(&self) -> Reads {
                let mut tree = Tree::default();
                tree.scan(&self.0, false, digest).unwrap();
                let identity = hash(digest, &json!([tree.modes, tree.links]));
                Reads {
                    digest,
                    root: self.0.clone(),
                    directory: self.0.clone(),
                    identity,
                    tree: Arc::new(tree),
                    warning: Default::default(),
                    validated: Default::default(),
                }
            }
            fn trace(&self) -> BTreeSet<String> {
                let reads = self.snapshot();
                let trace = reads.start().unwrap();
                fs::read(self.0.join("flake.lock")).unwrap();
                fs::read(self.0.join("flake.nix")).unwrap();
                fs::read_dir(self.0.join("src")).unwrap().count();
                assert!(!self.0.join("src/missing").exists());
                fs::read(self.0.join("src/input")).unwrap();
                trace.finish().unwrap()
            }
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-040"))]
        fn git_membership_excludes_untracked_files_and_keeps_parents() {
            let fixture = Fixture::new("index");
            let mut tree = Tree::default();
            tree.tracked(&fixture.0, b"flake.nix\0src/input\0", digest)
                .unwrap();
            assert!(tree.modes.contains_key("src"));
            assert!(tree.contents.contains_key("src/input"));
            assert!(!tree.contents.contains_key("other.nix"));
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-042"))]
        fn flake_alone_cannot_validate_a_trace() {
            let fixture = Fixture::new("lock");
            let reads = fixture.snapshot();
            let trace = reads.start().unwrap();
            fs::read(fixture.0.join("flake.nix")).unwrap();
            assert!(trace.finish().is_none());
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-044"))]
        fn edit_before_watch_rejects_manifest() {
            let fixture = Fixture::new("before");
            let reads = fixture.snapshot();
            fs::write(fixture.0.join("src/input"), "changed").unwrap();
            let trace = reads.start().unwrap();
            for name in ["flake.nix", "flake.lock", "src/input"] {
                fs::read(fixture.0.join(name)).unwrap();
            }
            assert!(trace.finish().is_none());
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-043"))]
        fn warm_nix_copies_are_observable() {
            // Pure Rust test builders have no Nix executable or store daemon.
            if output(Path::new("."), "nix", &["--version"]).is_some() {
                let fixture = Fixture::new("warm");
                warm_copies(&fixture.0).expect("missing warm source reads");
            }
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-040"))]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-041"))]
        fn opened_files_invalidate_but_unrelated_edits_do_not() {
            let fixture = Fixture::new("edit");
            let files = fixture.trace();
            let key = || fixture.snapshot().key(&files).unwrap();
            let before = key();
            fs::write(fixture.0.join("other.nix"), "b").unwrap();
            assert_eq!(before, key());
            fs::write(fixture.0.join("src/input"), "b").unwrap();
            assert_ne!(before, key());
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-040"))]
        fn additions_and_removals_invalidate_negative_lookups() {
            let fixture = Fixture::new("directory");
            let files = fixture.trace();
            let key = || fixture.snapshot().key(&files).unwrap();
            let before = key();
            let path = fixture.0.join("src/missing");
            fs::write(&path, "new").unwrap();
            let added = key();
            assert_ne!(before, added);
            fs::remove_file(path).unwrap();
            assert_ne!(added, key());
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-043"))]
        fn shared_reads_and_symlink_targets_invalidate_the_projection() {
            let fixture = Fixture::new("source");
            let link = fixture.0.join("link");
            symlink("src/input", &link).unwrap();
            let files = fixture.trace();
            let key = || fixture.snapshot().key(&files).unwrap();
            let before = key();
            fs::remove_file(&link).unwrap();
            symlink("other.nix", link).unwrap();
            assert_ne!(before, key());
            let linked = key();
            fs::write(fixture.0.join("flake.nix"), "changed").unwrap();
            assert_ne!(linked, key());
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-041"))]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-043"))]
        fn isolated_sample_and_plan_share_the_copy_manifest() {
            let fixture = Fixture::new("copy");
            let storage = Fixture::new("cache");
            let snapshot = || {
                let mut reads = fixture.snapshot();
                reads.directory = storage.0.clone();
                reads
            };
            let reads = snapshot();
            let trace = reads.start();
            fs::read(fixture.0.join("flake.nix")).unwrap();
            fs::read(fixture.0.join("flake.lock")).unwrap();
            fs::copy(fixture.0.join("src/input"), storage.0.join("copied")).unwrap();
            let names = ["example".to_owned()];
            let id = "a".repeat(64);
            let drv = r#"{"success":true,"drvPath":"/nix/store/example.drv","cutoff":[]}"#;
            reads.record_sample(
                trace,
                Sample {
                    id: &id,
                    names: &names,
                    anchor: "discovery",
                    marginal: "discovery:base",
                    kind: &crate::Projection::Check,
                    plan_entry: Some(drv),
                },
            );
            let plan = json!(["plan", false, "example"]);
            fs::write(fixture.0.join("other.nix"), "excluded").unwrap();
            let after = snapshot();
            assert_eq!(after.lookup(&plan).as_deref(), Some(drv));
            assert_eq!(
                after.lookup(&json!(["plan", true, "example"])).as_deref(),
                Some(drv)
            );
            assert_eq!(
                after.sample("discovery:base", &names, &storage.0, false),
                (id, true)
            );
            assert!(!after.sample("discovery:base", &names, &storage.0, true).1);
            fs::write(fixture.0.join("src/input"), "changed").unwrap();
            let changed = snapshot();
            assert_eq!(changed.lookup(&plan), None);
            assert!(
                !changed
                    .sample("discovery:base", &names, &storage.0, false)
                    .1
            );
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-042"))]
        fn impure_or_incomplete_evaluation_cannot_publish() {
            let mut config = json!({"pure-eval":{"value":true},"lazy-trees":{"value":true},"accept-flake-config":{"value":false},"allow-unsafe-native-code-during-evaluation":{"value":false},"plugin-files":{"value":[]}});
            assert!(supported(&config));
            config["pure-eval"]["value"] = json!(false);
            assert!(!supported(&config));
            let fixture = Fixture::new("mutation");
            let reads = fixture.snapshot();
            let trace = reads.start().unwrap();
            fs::read(fixture.0.join("flake.nix")).unwrap();
            fs::read(fixture.0.join("flake.lock")).unwrap();
            fs::write(fixture.0.join("src/input"), "race").unwrap();
            assert!(trace.finish().is_none());
        }
    }
}

type Request<'a> = (String, Projection, &'a [String], EvalBaseline);

/// Pending projections and already validated samples for one system.
pub struct SampleRequests<'a> {
    pub requests: Vec<Request<'a>>,
    pub samples: EvalSamples,
    pub checks: Vec<(String, String)>,
    pub plan_key: String,
    pub anchor: &'static str,
    pub marginal: String,
}

impl<'a> SampleRequests<'a> {
    pub fn prepare(
        names: &'a [String],
        project: Vec<&'a String>,
        baseline: EvalBaseline,
        traced: bool,
        key: impl Fn(&str, &[String]) -> (String, bool),
        read: impl Fn(&str) -> Result<Option<EvalCost>, String>,
    ) -> Result<Self, String> {
        let load = |key: &str, valid: bool| if valid { read(key) } else { Ok(None) };
        let mut requests = Vec::new();
        let mut samples = EvalSamples::default();
        let (plan_key, valid) = key("plan", names);
        if let Some(row) = load(&plan_key, valid)? {
            samples.rows.insert(plan_key.clone(), row);
        } else {
            requests.push((
                plan_key.clone(),
                Projection::Plan,
                names,
                EvalBaseline::Discovery,
            ));
        }
        let anchor = match baseline {
            EvalBaseline::Workspace => "workspace",
            EvalBaseline::Discovery => "discovery",
        };
        let (anchor_key, anchor_valid) = key(anchor, &[]);
        let marginal = format!("{anchor}:{anchor_key}");
        let mut checks = Vec::new();
        let mut misses = Vec::new();
        for name in project {
            let attrs = std::slice::from_ref(name);
            let (key, valid) = key(if traced { &marginal } else { anchor }, attrs);
            if let Some(row) = load(&key, valid && anchor_valid)? {
                samples.rows.insert(key.clone(), row);
            } else {
                misses.push((key.clone(), Projection::Check, attrs, baseline));
            }
            checks.push((name.clone(), key));
        }
        samples.anchor = load(&anchor_key, anchor_valid)?;
        if samples.anchor.is_none() && !misses.is_empty() {
            requests.push((anchor_key, Projection::Anchor, &[], baseline));
        }
        requests.extend(misses);

        Ok(Self {
            requests,
            samples,
            checks,
            plan_key,
            anchor,
            marginal,
        })
    }
}
