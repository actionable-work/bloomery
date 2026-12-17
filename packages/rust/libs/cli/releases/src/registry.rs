//! Share version histories across flakes and invocations.
use bloomery_semver::Version;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, fs, path::PathBuf};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub published: String,
    pub yanked: bool,
}

impl Release {
    pub fn instant(&self) -> Result<OffsetDateTime, String> {
        OffsetDateTime::parse(&self.published, &Rfc3339)
            .map_err(|e| format!("invalid publication time for {}: {e}", self.version))
    }
}

static CLI_VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

pub fn set_cli_version(version: &'static str) {
    let _ = CLI_VERSION.set(version);
}

#[derive(Debug)]
pub struct History {
    releases: Vec<Release>,
    complete: bool,
}

impl History {
    fn full(releases: Vec<Release>) -> Self {
        Self {
            releases,
            complete: true,
        }
    }
}

pub trait Lookup {
    fn releases(&self, name: &str) -> Result<Vec<Release>, String>;

    fn required(&self, name: &str, _version: Option<&str>) -> Result<History, String> {
        self.releases(name).map(History::full)
    }

    fn local(&self, _name: &str, _version: &str, _published: &str) -> Option<Release> {
        None
    }
}

pub struct Registry<L> {
    lookup: L,
    cache: BTreeMap<String, History>,
}

impl<L: Lookup> Registry<L> {
    pub fn new(lookup: L) -> Self {
        Self {
            lookup,
            cache: BTreeMap::new(),
        }
    }

    pub fn get(&mut self, name: &str) -> Result<&[Release], String> {
        self.load(name, None)
    }

    pub(super) fn local(&self, name: &str, version: &str, published: &str) -> Option<Release> {
        self.lookup.local(name, version, published)
    }

    fn load(&mut self, name: &str, needed: Option<&str>) -> Result<&[Release], String> {
        if !self.cache.get(name).is_some_and(|all| {
            needed.map_or(all.complete, |v| {
                all.releases.iter().any(|r| r.version == v)
            })
        }) {
            let releases = self
                .lookup
                .required(name, needed)
                .map_err(|e| format!("crates.io lookup for {name} failed: {e}"))?;
            self.cache.insert(name.into(), releases);
        }
        Ok(&self.cache[name].releases)
    }

    pub fn find(&mut self, name: &str, version: &str) -> Result<&Release, String> {
        self.load(name, Some(version))?.iter().find(|v|v.version==version).ok_or_else(|| {
            format!("missing crates.io data for {name}@{version}. Refresh Cargo's sparse index and rerun bloomery sync")
        })
    }
}

#[derive(Deserialize)]
struct IndexRecord {
    vers: String,
    yanked: bool,
    pubtime: Option<String>,
}

pub struct CratesIo {
    directory: Option<PathBuf>,
    client: Option<http::Client>,
}

impl CratesIo {
    pub fn from_env() -> Self {
        let offline = env::var("CARGO_NET_OFFLINE").is_ok_and(|v| v == "true" || v == "1");
        Self {
            directory: cache::directory(),
            client: (!offline).then(http::Client::new),
        }
    }
}

fn validate(name: &str) -> Result<(), String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("invalid crate name".into());
    }
    Ok(())
}

// Sparse cache v3 contains NUL-separated version / JSON pairs after the header.
fn sparse(name: &str) -> Result<Vec<IndexRecord>, String> {
    validate(name)?;
    let name = name.to_ascii_lowercase();
    let prefix = match name.len() {
        1 | 2 => name.len().to_string(),
        3 => format!("3/{}", &name[..1]),
        _ => format!("{}/{}", &name[..2], &name[2..4]),
    };
    let home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|p| p.join(".cargo")))
        .ok_or("cannot locate Cargo home")?;
    let path = home
        .join("registry/index/index.crates.io-1949cf8c6b5b557f/.cache")
        .join(prefix)
        .join(name);
    let bytes = fs::read(&path).map_err(|e| {
        format!(
            "cannot read {}: {e}. Run Cargo with the crates.io sparse index",
            path.display()
        )
    })?;
    let rows = bytes
        .split(|b| *b == 0)
        .filter(|row| row.starts_with(b"{"))
        .map(serde_json::from_slice)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if rows.is_empty() {
        return Err("empty or unsupported Cargo sparse cache".into());
    }
    Ok(rows)
}

impl IndexRecord {
    fn locked(self, published: &str) -> Option<Release> {
        let record = Release {
            version: self.vers,
            published: published.into(),
            yanked: self.yanked,
        };
        record.instant().ok()?;
        Some(record)
    }
}

impl Lookup for CratesIo {
    fn local(&self, name: &str, version: &str, published: &str) -> Option<Release> {
        let row = sparse(name).ok()?.into_iter().find(|r| r.vers == version)?;
        row.locked(published)
    }
    fn releases(&self, name: &str) -> Result<Vec<Release>, String> {
        self.required(name, None).map(|history| history.releases)
    }

    fn required(&self, name: &str, needed: Option<&str>) -> Result<History, String> {
        validate(name)?;
        let rows = sparse(name);
        let Some(directory) = self.directory.as_deref() else {
            if self.client.is_none() {
                return join(rows?, vec![]).map(History::full);
            }
            return Err("cannot locate user cache".into());
        };
        let Some(client) = &self.client else {
            return cache::offline(directory, name, rows).map(History::full);
        };
        cache::online(directory, name, needed, rows?, || {
            client.fetch(directory, name)
        })
    }
}

fn join(rows: Vec<IndexRecord>, api: Vec<Release>) -> Result<Vec<Release>, String> {
    let mut releases = BTreeMap::new();
    for release in api {
        releases.insert(release.version.clone(), release);
    }
    let mut sorted = Vec::new();
    for row in rows {
        let api = releases.remove(&row.vers);
        let yanked = row.yanked;
        let published = api
            .map(|r| r.published)
            .or(row.pubtime)
            .ok_or_else(|| format!("missing pubtime for {}", row.vers))?;
        sorted.push((
            Version::locked(&row.vers)?,
            Release {
                version: row.vers,
                published,
                yanked,
            },
        ));
    }
    for release in releases.into_values() {
        sorted.push((Version::locked(&release.version)?, release));
    }
    sorted.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(sorted.into_iter().map(|(_, r)| r).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Overrides, Policy, Registry, enforce};

    pub(super) struct Scratch(pub PathBuf);
    impl Scratch {
        pub(super) fn new(label: &str) -> Self {
            let dir =
                env::temp_dir().join(format!("bloomery-registry-{label}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-040"))]
    fn locked_publication_survives_sparse_timestamp_changes() {
        let row = IndexRecord {
            vers: "1.0.0".into(),
            pubtime: Some("2026-01-02T00:00:00Z".into()),
            yanked: true,
        };
        let stored = "2026-01-01T00:00:00Z";
        let release = row.locked(stored).unwrap();
        assert_eq!(release.published, stored);
        assert!(release.yanked);
    }

    struct Offline(bool);
    impl Lookup for Offline {
        fn releases(&self, _name: &str) -> Result<Vec<Release>, String> {
            join(
                vec![IndexRecord {
                    vers: "1.0.0".into(),
                    yanked: false,
                    pubtime: self.0.then(|| "2026-01-01T00:00:00Z".into()),
                }],
                vec![],
            )
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-021"))]
    fn zero_cooldown_uses_offline_sparse_records() {
        let policy = Policy::from_config(
            None,
            &Overrides {
                cooldown: Some("0"),
                cutoff: None,
            },
        )
        .unwrap();
        let root = env::temp_dir().join(format!("bloomery-offline-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let lock=b"[[package]]\nname='demo'\nversion='1.0.0'\nsource='registry+https://index.crates.io'\n";
        fs::write(root.join("Cargo.lock"), lock).unwrap();
        let run = |present| {
            enforce(
                &root,
                Some(lock),
                &policy,
                &mut Registry::new(Offline(present)),
                |_, _| unreachable!(),
            )
        };
        assert!(run(true).unwrap().is_empty());
        assert_eq!(
            run(false).unwrap_err(),
            "crates.io lookup for demo failed: missing pubtime for 1.0.0"
        );
        fs::remove_dir_all(root).unwrap();
    }
}

mod cache {
    use super::{History, IndexRecord, Release, http::Failure, join};
    use std::{
        env, fs,
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

    const TTL: Duration = Duration::from_secs(3600);
    const CAPACITY: usize = 2048;

    pub(super) fn directory() -> Option<PathBuf> {
        let suffix = if cfg!(target_os = "macos") {
            "Library/Caches"
        } else {
            ".cache"
        };
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::home_dir().map(|p| p.join(suffix)))
            .filter(|p| p.is_absolute())
            .map(|p| p.join("bloomery/crates-io"))
    }

    fn read(path: &Path, now: Option<SystemTime>) -> Option<Vec<Release>> {
        if let Some(now) = now {
            let modified = path.metadata().ok()?.modified().ok()?;
            if now.duration_since(modified).ok()? >= TTL {
                return None;
            }
        }
        let data: Vec<Release> = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        (!data.is_empty()).then_some(data)
    }

    fn prune(dir: &Path, capacity: usize) -> std::io::Result<()> {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "tmp")
                && path
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age >= TTL)
            {
                let _ = fs::remove_file(path);
            } else if path.extension().is_some_and(|ext| ext == "json")
                && let Ok(modified) = path.metadata().and_then(|m| m.modified())
            {
                files.push((modified, path));
            }
        }
        if files.len() > capacity {
            files.sort_unstable();
            for (_, path) in files.iter().take(files.len() - capacity) {
                if let Err(e) = fs::remove_file(path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    fn publish(dir: &Path, path: &Path, data: &[Release]) -> std::io::Result<()> {
        let temp = dir.join(format!(
            "{}-{}.tmp",
            std::process::id(),
            path.file_stem().unwrap().to_string_lossy()
        ));
        fs::write(&temp, serde_json::to_vec(data)?)?;
        fs::rename(temp, path)?;
        prune(dir, CAPACITY)
    }

    pub(super) fn offline(
        dir: &Path,
        name: &str,
        rows: Result<Vec<IndexRecord>, String>,
    ) -> Result<Vec<Release>, String> {
        let data = read(&dir.join(format!("{name}.json")), None);
        match rows {
            Ok(rows) => join(rows, data.unwrap_or_default()),
            Err(error) => join(vec![], data.ok_or(error)?),
        }
    }

    pub(super) fn online(
        dir: &Path,
        name: &str,
        needed: Option<&str>,
        rows: Vec<IndexRecord>,
        fetch: impl FnOnce() -> Result<Vec<Release>, Failure>,
    ) -> Result<History, String> {
        let path = dir.join(format!("{name}.json"));
        let complete = |all: &[Release]| {
            let versions: std::collections::BTreeSet<_> =
                all.iter().map(|r| r.version.as_str()).collect();
            needed.is_none_or(|v| versions.contains(v))
                && rows.iter().all(|r| versions.contains(r.vers.as_str()))
        };
        let data = match read(&path, Some(SystemTime::now())).filter(|all| complete(all)) {
            Some(data) => data,
            None => {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let data = match fetch() {
                    Ok(data) => data,
                    Err(Failure::Other(message)) => return Err(message),
                    Err(Failure::Exhausted(message)) => {
                        let history =
                            fallback(rows, needed).map_err(|e| format!("{message}: {e}"))?;
                        eprintln!(
                            "warning: {message}, falling back to Cargo sparse index for {name}"
                        );
                        return Ok(history);
                    }
                };
                if !complete(&data) {
                    return Err(format!(
                        "incomplete versions API response for {name} (required {needed:?})"
                    ));
                }
                publish(dir, &path, &data).map_err(|e| e.to_string())?;
                data
            }
        };
        join(rows, data).map(History::full)
    }

    fn fallback(mut rows: Vec<IndexRecord>, needed: Option<&str>) -> Result<History, String> {
        if let Some(version) = needed
            && !rows.iter().any(|r| r.vers == version)
        {
            return Err(format!("missing sparse record for {version}"));
        }
        let complete = rows.iter().all(|r| r.pubtime.is_some());
        if !complete && let Some(version) = needed {
            rows.retain(|r| r.vers == version);
        }
        let releases = join(rows, vec![])?;
        for release in &releases {
            release.instant()?;
        }
        Ok(History { releases, complete })
    }

    #[cfg(test)]
    mod tests {
        use super::super::tests::Scratch;
        use super::*;
        use std::cell::Cell;

        #[derive(Default)]
        struct Api(Cell<usize>);
        impl Api {
            fn releases(&self) -> Result<Vec<Release>, Failure> {
                self.0.set(self.0.get() + 1);
                Ok(["1.0.0", "1.1.0"]
                    .map(|version| Release {
                        version: version.into(),
                        yanked: false,
                        published: "2026-01-01T00:00:00Z".into(),
                    })
                    .into())
            }
        }
        fn row(version: &str) -> IndexRecord {
            IndexRecord {
                vers: version.into(),
                pubtime: None,
                yanked: false,
            }
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-023"))]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-029"))]
        fn sparse_flags_win_on_miss_and_hit() {
            let dir = Scratch::new("hit");
            let api = Api::default();
            for indexed in [false, true] {
                let name = if indexed { "yank" } else { "unyank" };
                for _ in 0..2 {
                    let rows = vec![IndexRecord {
                        yanked: indexed,
                        ..row("1.0.0")
                    }];
                    let data = online(&dir.0, name, None, rows, || {
                        let mut data = api.releases()?;
                        data[0].yanked = !indexed;
                        data[1].yanked = true;
                        Ok(data)
                    })
                    .unwrap()
                    .releases;
                    assert_eq!(data[1].yanked, indexed);
                    assert!(data[0].yanked);
                }
            }
            assert_eq!(api.0.get(), 2);
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-041"))]
        fn corrupt_history_is_replaced_once() {
            let dir = Scratch::new("corrupt");
            fs::write(dir.0.join("demo.json"), b"{").unwrap();
            let api = Api::default();
            for _ in 0..2 {
                online(&dir.0, "demo", None, vec![row("1.0.0")], || api.releases()).unwrap();
            }
            assert_eq!(api.0.get(), 1);
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-035"))]
        fn offline_requires_a_source() {
            let dir = Scratch::new("no-source");
            assert_eq!(
                offline(&dir.0, "demo", Err("no index".into())),
                Err("no index".into())
            );
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-042"))]
        fn missing_required_time_and_permanent_failures_are_fatal() {
            let dir = Scratch::new("missing");
            let run = |needed, error| {
                online(&dir.0, "demo", needed, vec![row("1.0.0")], || Err(error)).unwrap_err()
            };
            for needed in [None, Some("1.0.0")] {
                assert_eq!(
                    run(needed, Failure::Exhausted("HTTP 503".into())),
                    "HTTP 503: missing pubtime for 1.0.0"
                );
            }
            assert_eq!(
                run(Some("1.1.0"), Failure::Exhausted("HTTP 429".into())),
                "HTTP 429: missing sparse record for 1.1.0"
            );
            assert_eq!(run(None, Failure::Other("HTTP 404".into())), "HTTP 404");
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-025"))]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-026"))]
        fn sparse_or_required_addition_refreshes_once() {
            let dir = Scratch::new("new");
            for (name, version) in [("sparse", "1.1.0"), ("needed", "1.0.0")] {
                let initial = Api::default().releases().unwrap();
                publish(&dir.0, &dir.0.join(format!("{name}.json")), &initial[..1]).unwrap();
                let client = Api::default();
                for _ in 0..2 {
                    let needed = (name == "needed").then_some("1.1.0");
                    let data = online(&dir.0, name, needed, vec![row(version)], || {
                        client.releases()
                    })
                    .unwrap()
                    .releases;
                    assert_eq!(data[0].version, "1.1.0");
                }
                assert_eq!(client.0.get(), 1);
            }
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-027"))]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-035"))]
        fn expiry_only_refreshes_online() {
            let dir = Scratch::new("ttl");
            let api = Api::default();
            let run = || {
                online(&dir.0, "demo", None, vec![row("1.0.0")], || api.releases())
                    .unwrap()
                    .releases
            };
            let initial = run();
            fs::File::open(dir.0.join("demo.json"))
                .unwrap()
                .set_modified(SystemTime::now() - TTL)
                .unwrap();
            assert_eq!(
                offline(&dir.0, "demo", Err("missing".into())).unwrap(),
                initial
            );
            assert_eq!(run(), initial);
            assert_eq!(api.0.get(), 2);
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-024"))]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-039"))]
        fn capacity_removes_oldest_history_only() {
            let dir = Scratch::new("bound");
            for file in ["old.json", "new.json", "lock", "old.tmp", "live.tmp"] {
                fs::write(dir.0.join(file), "").unwrap();
            }
            fs::File::open(dir.0.join("old.json"))
                .unwrap()
                .set_modified(SystemTime::now() - TTL)
                .unwrap();
            fs::File::open(dir.0.join("old.tmp"))
                .unwrap()
                .set_modified(SystemTime::now() - TTL)
                .unwrap();
            prune(&dir.0, 1).unwrap();
            assert!(!dir.0.join("old.tmp").exists());
            assert!(dir.0.join("live.tmp").exists());
            assert!(!dir.0.join("old.json").exists());
            assert!(dir.0.join("new.json").exists());
            assert!(dir.0.join("lock").exists());
        }
    }
}

mod http {
    use super::Release;
    use serde::Deserialize;
    use std::{
        fs::{self, File},
        hash::{BuildHasher, RandomState},
        path::Path,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    use time::{OffsetDateTime, format_description::well_known::Rfc2822};

    const SECOND: Duration = Duration::from_secs(1);
    const LIMIT: Duration = Duration::from_secs(60);

    const MAX_WAIT: Duration = Duration::from_secs(3600);

    fn identifier(version: &str) -> String {
        format!("bloomery/{version} (https://github.com/actionable-work/bloomery)")
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum Failure {
        Exhausted(String),
        Other(String),
    }

    impl From<String> for Failure {
        fn from(message: String) -> Self {
            Self::Other(message)
        }
    }

    #[derive(Deserialize)]
    struct Versions {
        versions: Vec<ApiRelease>,
    }

    #[derive(Deserialize)]
    struct ApiRelease {
        num: String,
        created_at: String,
        yanked: bool,
    }

    enum Response {
        Success(Vec<Release>),
        Retry(u16, Option<String>),
    }

    pub(super) struct Client(ureq::Agent);

    impl Client {
        pub(super) fn new() -> Self {
            Self(
                ureq::Agent::config_builder()
                    .user_agent(identifier(
                        super::CLI_VERSION.get().copied().unwrap_or("unknown"),
                    ))
                    .http_status_as_error(false)
                    .max_redirects(0)
                    .build()
                    .into(),
            )
        }

        fn request(&self, name: &str, remaining: Duration) -> Result<Response, String> {
            let mut response = self
                .0
                .get(format!("https://crates.io/api/v1/crates/{name}/versions"))
                .config()
                .timeout_global(Some(remaining.min(Duration::from_secs(20))))
                .build()
                .call()
                .map_err(|e| e.to_string())?;
            let status = response.status().as_u16();
            if matches!(status, 429 | 500..=599) {
                let delay = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                return Ok(Response::Retry(status, delay));
            }
            if status != 200 {
                return Err(format!("HTTP {status}"));
            }
            let body = response
                .body_mut()
                .with_config()
                .limit(32 * 1024 * 1024)
                .read_to_vec()
                .map_err(|e| e.to_string())?;
            let api: Versions = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            Ok(Response::Success(
                api.versions
                    .into_iter()
                    .map(|v| Release {
                        version: v.num,
                        published: v.created_at,
                        yanked: v.yanked,
                    })
                    .collect(),
            ))
        }
    }

    impl Client {
        pub(super) fn fetch(&self, dir: &Path, name: &str) -> Result<Vec<Release>, Failure> {
            limited(dir, name, &Real, |remaining| self.request(name, remaining))
        }
    }

    trait Clock {
        fn now(&self) -> Duration;
        fn sleep(&self, delay: Duration);
    }

    struct Real;
    impl Clock for Real {
        fn now(&self) -> Duration {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
        }
        fn sleep(&self, delay: Duration) {
            std::thread::sleep(delay);
        }
    }

    fn retry_after(value: &str, now: Duration) -> Option<Duration> {
        if let Ok(seconds) = value.trim().parse() {
            return Some(Duration::from_secs(seconds));
        }
        let timestamp = OffsetDateTime::parse(value.trim(), &Rfc2822)
            .ok()?
            .unix_timestamp();
        Some(Duration::from_secs(timestamp.try_into().ok()?).saturating_sub(now))
    }

    fn reserve(dir: &Path, until: Duration) -> std::io::Result<()> {
        let temp = dir.join("next.tmp");
        fs::write(&temp, until.as_nanos().to_string())?;
        fs::rename(temp, dir.join("next"))
    }

    fn wait_time(dir: &Path, now: Duration) -> std::io::Result<Duration> {
        let bytes = match fs::read(dir.join("next")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Duration::ZERO),
            Err(e) => return Err(e),
        };
        let nanos = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|s| s.parse::<u128>().ok());
        let wait = match nanos {
            None => SECOND,
            Some(n) => {
                let delta = n.saturating_sub(now.as_nanos());
                if delta <= MAX_WAIT.as_nanos() {
                    return Ok(Duration::from_nanos(delta as u64));
                }
                MAX_WAIT
            }
        };
        // Persist the correction so the next reader sees a decreasing wait.
        reserve(dir, now + wait)?;
        Ok(wait)
    }

    fn limited(
        dir: &Path,
        name: &str,
        clock: &impl Clock,
        mut request: impl FnMut(Duration) -> Result<Response, String>,
    ) -> Result<Vec<Release>, Failure> {
        let start = clock.now();
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))
            .map_err(|e| e.to_string())?;
        let mut backoff = SECOND;
        let mut retry = None;
        loop {
            let acquired = match lock.try_lock() {
                Ok(()) => true,
                Err(std::fs::TryLockError::WouldBlock) => false,
                Err(e) => return Err(e.to_string().into()),
            };
            let now = clock.now();
            let elapsed = now.saturating_sub(start);
            let remaining = LIMIT.saturating_sub(elapsed);
            let wait = if acquired {
                wait_time(dir, now).map_err(|e| e.to_string())?
            } else {
                Duration::from_millis(25)
            };
            if wait >= remaining {
                let reason = retry.as_deref().unwrap_or("shared rate limit");
                let message = format!(
                    "{name}: {reason} after waiting {elapsed:?}, next wait {wait:?} exceeds {LIMIT:?} deadline"
                );
                // A shared reservation longer than the deadline can only come
                // from a previous request's backoff, never ordinary spacing.
                return Err(if retry.is_some() || wait >= LIMIT {
                    Failure::Exhausted(message)
                } else {
                    Failure::Other(message)
                });
            }
            if !wait.is_zero() {
                if acquired {
                    lock.unlock().map_err(|e| e.to_string())?;
                }
                clock.sleep(wait);
                continue;
            }
            // Reserve before sending so even an interrupted request consumes its slot.
            reserve(dir, now + SECOND).map_err(|e| e.to_string())?;
            match request(remaining)
                .map_err(|e| format!("{name} after {:?}: {e}", clock.now().saturating_sub(start)))?
            {
                Response::Success(data) => return Ok(data),
                Response::Retry(status, header) => {
                    retry = Some(match &header {
                        Some(value) => format!("HTTP {status} (Retry-After {value})"),
                        None => format!("HTTP {status}"),
                    });
                    let now = clock.now();
                    let jitter =
                        Duration::from_nanos(RandomState::new().hash_one(now) % 250_000_000);
                    let delay = header
                        .as_deref()
                        .and_then(|v| retry_after(v, now))
                        .unwrap_or_default()
                        .max(backoff + jitter);
                    reserve(dir, now.saturating_add(delay.min(MAX_WAIT)))
                        .map_err(|e| e.to_string())?;
                    backoff *= 2;
                    lock.unlock().map_err(|e| e.to_string())?;
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::tests::Scratch;
        use super::*;
        use std::sync::{Barrier, Mutex};

        #[derive(Default)]
        struct Fake(Mutex<Duration>);
        impl Clock for Fake {
            fn now(&self) -> Duration {
                *self.0.lock().unwrap()
            }
            fn sleep(&self, delay: Duration) {
                if delay < SECOND {
                    std::thread::yield_now();
                } else {
                    *self.0.lock().unwrap() += delay;
                }
            }
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-036"))]
        fn retry_exhaustion_uses_required_sparse_time_only() {
            use super::super::{IndexRecord, cache};
            for status in [429, 500, 503] {
                let dir = Scratch::new("fallback");
                let clock = Fake::default();
                let rows = vec![
                    IndexRecord {
                        vers: "0.9.0".into(),
                        pubtime: None,
                        yanked: false,
                    },
                    IndexRecord {
                        vers: "1.0.0".into(),
                        pubtime: Some("2026-01-01T00:00:00Z".into()),
                        yanked: true,
                    },
                ];
                let history = cache::online(&dir.0, "demo", Some("1.0.0"), rows, || {
                    limited(&dir.0, "demo", &clock, |_| {
                        Ok(Response::Retry(status, None))
                    })
                })
                .unwrap();
                assert!(!history.complete);
                assert_eq!(history.releases.len(), 1);
                assert_eq!(history.releases[0].version, "1.0.0");
                assert!(history.releases[0].yanked);
                assert!(!dir.0.join("demo.json").exists());
            }
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-038"))]
        fn corrupt_reservation_waits_once_and_recovers() {
            let dir = Scratch::new("broken");
            for bytes in [b"".as_slice(), b"oops", &[255]] {
                fs::write(dir.0.join("next"), bytes).unwrap();
                let clock = Fake::default();
                limited(&dir.0, "demo", &clock, |_| Ok(Response::Success(vec![]))).unwrap();
                assert_eq!(clock.now(), SECOND);
                assert_eq!(
                    fs::read_to_string(dir.0.join("next")).unwrap(),
                    "2000000000"
                );
            }
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-037"))]
        fn shared_wait_is_bounded_even_after_clock_rollback() {
            let dir = Scratch::new("cap");
            let clock = Fake::default();
            let error = limited(&dir.0, "demo", &clock, |_| {
                Ok(Response::Retry(503, Some("86400".into())))
            })
            .unwrap_err();
            assert_eq!(error, Failure::Exhausted("demo: HTTP 503 (Retry-After 86400) after waiting 0ns, next wait 3600s exceeds 60s deadline".into()));
            assert_eq!(
                fs::read_to_string(dir.0.join("next")).unwrap(),
                MAX_WAIT.as_nanos().to_string()
            );
            reserve(&dir.0, MAX_WAIT * 2).unwrap();
            assert_eq!(wait_time(&dir.0, Duration::ZERO).unwrap(), MAX_WAIT);
            assert_eq!(wait_time(&dir.0, SECOND).unwrap(), MAX_WAIT - SECOND);
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-030"))]
        fn concurrent_lookups_share_spacing() {
            let dir = Scratch::new("spacing");
            let clock = Fake::default();
            let starts = Mutex::new(vec![]);
            let barrier = Barrier::new(2);
            std::thread::scope(|scope| {
                let run = || {
                    barrier.wait();
                    limited(&dir.0, "demo", &clock, |_| {
                        starts.lock().unwrap().push(clock.now());
                        Ok(Response::Success(vec![]))
                    })
                    .unwrap();
                };
                scope.spawn(run);
                run();
            });
            assert_eq!(starts.into_inner().unwrap(), [Duration::ZERO, SECOND]);
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-031"))]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-032"))]
        fn respects_server_delay_and_backs_off() {
            let dir = Scratch::new("retry");
            let clock = Fake::default();
            let mut starts = vec![];
            limited(&dir.0, "demo", &clock, |_| {
                starts.push(clock.now());
                Ok(match starts.len() {
                    1 => Response::Retry(429, Some("3".into())),
                    2 => Response::Retry(503, Some("Thu, 01 Jan 1970 00:00:09 GMT".into())),
                    3 => Response::Retry(502, Some("garbage".into())),
                    4 => Response::Retry(429, None),
                    _ => Response::Success(vec![]),
                })
            })
            .unwrap();
            assert_eq!(starts[1], SECOND * 3);
            assert_eq!(starts[2], SECOND * 9);
            assert!((SECOND * 4..SECOND * 5).contains(&(starts[3] - starts[2])));
            assert!((SECOND * 8..SECOND * 9).contains(&(starts[4] - starts[3])));
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-033"))]
        fn gives_up_before_an_excessive_wait() {
            let dir = Scratch::new("deadline");
            let clock = Fake::default();
            let error = limited(&dir.0, "demo", &clock, |_| {
                Ok(Response::Retry(429, Some("90".into())))
            })
            .unwrap_err();
            assert_eq!(error, Failure::Exhausted("demo: HTTP 429 (Retry-After 90) after waiting 0ns, next wait 90s exceeds 60s deadline".into()));
            assert_eq!(clock.now(), Duration::ZERO);
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-034"))]
        fn public_identifier() {
            assert_eq!(
                identifier("2.4.1"),
                "bloomery/2.4.1 (https://github.com/actionable-work/bloomery)"
            );
        }
    }
}
