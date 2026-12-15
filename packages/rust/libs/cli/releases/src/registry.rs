//! Cargo populates the sparse index during resolution. Join it with the
//! versions endpoint once per name, sharing the result across all flakes.
use bloomery_semver::Version;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, fs, path::PathBuf, time::Duration};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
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

pub trait Lookup {
    fn releases(&self, name: &str) -> Result<Vec<Release>, String>;
}

pub struct Registry<L> {
    lookup: L,
    cache: BTreeMap<String, Vec<Release>>,
}

impl<L: Lookup> Registry<L> {
    pub fn new(lookup: L) -> Self {
        Self {
            lookup,
            cache: BTreeMap::new(),
        }
    }

    pub fn get(&mut self, name: &str) -> Result<&[Release], String> {
        if !self.cache.contains_key(name) {
            let releases = self
                .lookup
                .releases(name)
                .map_err(|e| format!("crates.io lookup for {name} failed: {e}"))?;
            self.cache.insert(name.into(), releases);
        }
        Ok(&self.cache[name])
    }

    pub fn find(&mut self, name: &str, version: &str) -> Result<&Release, String> {
        self.get(name)?.iter().find(|v|v.version==version).ok_or_else(|| {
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

pub struct CratesIo {
    agent: Option<ureq::Agent>,
}

impl CratesIo {
    pub fn from_env() -> Self {
        let offline = env::var("CARGO_NET_OFFLINE").is_ok_and(|v| v == "true" || v == "1");
        Self {
            agent: (!offline).then(|| {
                ureq::Agent::config_builder()
                    .user_agent("bloomery")
                    .timeout_global(Some(Duration::from_secs(20)))
                    .build()
                    .into()
            }),
        }
    }

    fn versions(&self, name: &str) -> Result<BTreeMap<String, ApiRelease>, String> {
        let Some(agent) = &self.agent else {
            return Ok(BTreeMap::new());
        };
        let body = agent
            .get(format!("https://crates.io/api/v1/crates/{name}/versions"))
            .call()
            .and_then(|mut r| {
                r.body_mut()
                    .with_config()
                    .limit(32 * 1024 * 1024)
                    .read_to_vec()
            })
            .map_err(|e| e.to_string())?;
        let api: Versions = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        if api.versions.is_empty() {
            return Err("empty versions response".into());
        }
        Ok(api
            .versions
            .into_iter()
            .map(|v| (v.num.clone(), v))
            .collect())
    }
}

// Sparse cache v3 contains NUL-separated version / JSON pairs after the header.
fn sparse(name: &str) -> Result<Vec<IndexRecord>, String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("invalid crate name".into());
    }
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

impl Lookup for CratesIo {
    fn releases(&self, name: &str) -> Result<Vec<Release>, String> {
        let rows = sparse(name)?;
        self.join_versions(name, rows)
    }
}

impl CratesIo {
    fn join_versions(&self, name: &str, rows: Vec<IndexRecord>) -> Result<Vec<Release>, String> {
        let api = self.versions(name)?;
        let mut releases = Vec::new();
        for row in rows {
            let (published, yanked) = if self.agent.is_some() {
                let v = api
                    .get(&row.vers)
                    .ok_or_else(|| format!("missing versions API record for {}", row.vers))?;
                (v.created_at.clone(), v.yanked || row.yanked)
            } else {
                (
                    row.pubtime.ok_or_else(|| {
                        format!("missing pubtime for {} in offline index", row.vers)
                    })?,
                    row.yanked,
                )
            };
            let version = Version::locked(&row.vers)?;
            releases.push((
                version,
                Release {
                    version: row.vers,
                    published,
                    yanked,
                },
            ));
        }
        releases.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(releases.into_iter().map(|(_, v)| v).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Overrides, Policy, Registry, enforce};

    struct Offline(bool);
    impl Lookup for Offline {
        fn releases(&self, name: &str) -> Result<Vec<Release>, String> {
            CratesIo { agent: None }.join_versions(
                name,
                vec![IndexRecord {
                    vers: "1.0.0".into(),
                    yanked: false,
                    pubtime: self.0.then(|| "2026-01-01T00:00:00Z".into()),
                }],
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
        assert!(run(false).unwrap_err().contains("missing pubtime"));
        fs::remove_dir_all(root).unwrap();
    }
}
