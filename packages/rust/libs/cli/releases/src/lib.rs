//! Crates.io release snapshots and Cargo update selection.
mod registry;
mod yank;
use bloomery_lockfile::BloomeryLock;
use bloomery_schema::catalog::effective_value;
use bloomery_semver::Version;
pub use registry::{CratesIo, Lookup, Registry, Release, set_cli_version};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, path::Path};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Default)]
pub struct Overrides<'a> {
    pub cooldown: Option<&'a str>,
    pub cutoff: Option<&'a str>,
}

pub struct Policy {
    cutoff: Option<OffsetDateTime>,
    exempt: BTreeSet<String>,
}

impl Policy {
    pub fn from_config(raw: Option<&toml::Value>, options: &Overrides) -> Result<Self, String> {
        Self::new(raw, options, OffsetDateTime::now_utc())
    }

    fn new(
        raw: Option<&toml::Value>,
        options: &Overrides,
        now: OffsetDateTime,
    ) -> Result<Self, String> {
        let days = effective_value(raw, &["sync", "cooldownDays"])
            .and_then(|v| v.as_integer())
            .unwrap_or(7);
        let age = match options.cooldown {
            None => Duration::days(days),
            Some("0") => Duration::ZERO,
            Some(s) => {
                let (value, multiplier) = s
                    .strip_suffix('d')
                    .map(|v| (v, 24))
                    .or_else(|| s.strip_suffix('h').map(|v| (v, 1)))
                    .ok_or("use --cooldown 7d, 24h or 0")?;
                let hours = value
                    .parse::<u64>()
                    .ok()
                    .and_then(|n| n.checked_mul(multiplier))
                    .filter(|h| *h <= 365000 * 24)
                    .ok_or("invalid --cooldown duration")?;
                Duration::hours(hours as i64)
            }
        };
        let cutoff = match options.cutoff {
            Some(s) => Some(
                OffsetDateTime::parse(s, &Rfc3339)
                    .map_err(|e| format!("invalid RFC3339 --cutoff: {e}"))?,
            ),
            None if age.is_zero() => None,
            None => Some(
                now.to_offset(time::UtcOffset::UTC)
                    .date()
                    .midnight()
                    .assume_utc()
                    - age,
            ),
        };
        let exempt = effective_value(raw, &["sync", "cooldownExempt"])
            .and_then(|v| v.try_into().ok())
            .unwrap_or_default();
        Ok(Self { cutoff, exempt })
    }

    fn applies(&self, name: &str) -> bool {
        self.cutoff.is_some() && !self.exempt.contains(name)
    }
}

#[derive(Deserialize, Default)]
struct CargoLock {
    #[serde(default)]
    package: Vec<Pin>,
}

#[derive(Deserialize)]
struct Pin {
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

impl Pin {
    fn crates_io(&self) -> bool {
        matches!(
            self.source.as_deref().map(|s| s.trim_end_matches('/')),
            Some(
                "registry+https://github.com/rust-lang/crates.io-index"
                    | "registry+https://index.crates.io"
                    | "sparse+https://index.crates.io"
            )
        )
    }
}

fn graph(bytes: &[u8]) -> Result<Vec<Pin>, String> {
    toml::from_slice::<CargoLock>(bytes)
        .map(|lock| lock.package)
        .map_err(|e| format!("cannot read Cargo.lock: {e}"))
}

fn pins(bytes: &[u8]) -> Result<Vec<Pin>, String> {
    Ok(graph(bytes)?.into_iter().filter(Pin::crates_io).collect())
}

pub fn snapshot(
    lock: &mut BloomeryLock,
    bytes: &[u8],
    registry: &mut Registry<impl Lookup>,
    previous: Option<&BloomeryLock>,
) -> Result<(), String> {
    for pin in pins(bytes)? {
        let key = format!("{}-{}", pin.name, pin.version);
        let local = previous
            .and_then(|lock| lock.packages.get(&key))
            .and_then(|package| package.published.as_deref())
            .and_then(|published| registry.local(&pin.name, &pin.version, published));
        let release = match &local {
            Some(record) => record,
            None => registry.find(&pin.name, &pin.version)?,
        };
        // Store the sparse index's whole-second precision for stable offline locks.
        let published = release
            .instant()?
            .replace_nanosecond(0)
            .map_err(|e| e.to_string())?
            .format(&Rfc3339)
            .map_err(|e| e.to_string())?;
        let package = lock
            .packages
            .get_mut(&key)
            .ok_or_else(|| format!("missing metadata for {key}"))?;
        package.yanked = Some(release.yanked);
        package.published = Some(published);
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Hold {
    pub name: String,
    pub current: Option<Release>,
    pub newest: Release,
    pub eligible: Option<Release>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bypass: Option<Release>,
}

impl std::fmt::Display for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let (Some(old), Some(new)) = (&self.current, &self.bypass) {
            return write!(
                f,
                "cooldown bypassed for yanked {} {} -> {} (published {})",
                self.name, old.version, new.version, new.published
            );
        }
        let label = |v: Option<&Release>| {
            v.map_or_else(
                || "none".into(),
                |v| format!("{} ({})", v.version, v.published),
            )
        };
        write!(
            f,
            "Cooldown {}: current {}, newest {}, eligible {}",
            self.name,
            label(self.current.as_ref()),
            label(Some(&self.newest)),
            label(self.eligible.as_ref())
        )
    }
}

pub fn cargo_rejected_yank(message: &str) -> bool {
    message.lines().any(|line| {
        line.trim()
            .strip_prefix("version ")
            .and_then(|s| s.strip_suffix(" is yanked"))
            .is_some_and(|v| Version::locked(v).is_ok())
    })
}

fn prerelease(version: &str) -> bool {
    version.split('+').next().unwrap_or_default().contains('-')
}

fn line(version: &str) -> &str {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let mut components = core.split('.');
    match components.next() {
        Some("0") => match components.next() {
            Some("0") => core,
            Some(_) => core.rsplit_once('.').map_or(core, |(prefix, _)| prefix),
            None => core,
        },
        Some(major) => major,
        None => core,
    }
}

fn candidates<'a>(
    all: &'a [Release],
    newest: &Release,
    current: Option<&Release>,
    cutoff: OffsetDateTime,
) -> Result<Vec<&'a Release>, String> {
    let ceiling = Version::locked(&newest.version)?;
    let floor = current.map(|r| Version::locked(&r.version)).transpose()?;
    let mut allowed = Vec::new();
    for r in all {
        if r.yanked
            || line(&r.version) != line(&newest.version)
            || (prerelease(&r.version) && !current.is_some_and(|v| prerelease(&v.version)))
        {
            continue;
        }
        let version = Version::locked(&r.version)?;
        if version > ceiling || floor.as_ref().is_some_and(|v| version < *v) {
            continue;
        }
        if r.instant()? <= cutoff || current == Some(r) {
            allowed.push(r)
        }
    }
    Ok(allowed)
}

// Cargo checks all incoming manifest ranges, features and target constraints.
// A newly resolved parent can constrain another pin, so retry blocked children
// after each successful change and reject cycles.
fn precise(
    update: &mut impl FnMut(&str, &str) -> Result<(), String>,
    pin: &Pin,
    choices: &[&Release],
) -> Result<Release, String> {
    let spec = format!("{}@{}", pin.name, pin.version);
    let mut detail = String::new();
    for candidate in choices {
        match update(&spec, &candidate.version) {
            Ok(()) => return Ok((*candidate).clone()),
            Err(error) => detail = error,
        }
    }
    Err(format!(
        "no compatible eligible release for {spec}. Review manifest constraints or sync.cooldownExempt. {detail}"
    ))
}

fn current_release<'a>(all: &'a [Release], pin: &Pin, before: &[Pin]) -> Option<&'a Release> {
    let locked = |r: &&Release| {
        before
            .iter()
            .any(|p| p.name == pin.name && p.version == r.version)
    };
    let mut prior = all.iter().filter(locked);
    prior
        .clone()
        .find(|r| r.version == pin.version)
        .or_else(|| prior.find(|r| line(&r.version) == line(&pin.version)))
}

pub fn enforce(
    root: &Path,
    original: Option<&[u8]>,
    policy: &Policy,
    registry: &mut Registry<impl Lookup>,
    mut update: impl FnMut(&str, &str) -> Result<(), String>,
) -> Result<Vec<Hold>, String> {
    let before = original.map(pins).transpose()?.unwrap_or_default();
    // A broad update can hide the original yank, so verify its registry record too.
    for pin in &before {
        registry.find(&pin.name, &pin.version)?;
    }
    let mut relaxed = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut holds = Vec::new();
    loop {
        let bytes = fs::read(root.join("Cargo.lock")).map_err(|e| e.to_string())?;
        let resolved = graph(&bytes)?;
        if !seen.insert(bytes.clone()) {
            return Err("cooldown resolution cycled. Review manifest constraints".into());
        }
        let mut blocked = None;
        let mut constraints = Vec::new();
        let mut changed = false;
        let mut repairs = Vec::new();
        for pin in resolved.iter().filter(|p| p.crates_io()) {
            let newest = registry.find(&pin.name, &pin.version)?.clone();
            let all = registry.get(&pin.name)?;
            let current = current_release(all, pin, &before).or_else(|| {
                // Cargo can cross release lines under broad manifest requirements.
                let mut prior = before.iter().filter(|p| p.name == pin.name);
                let old = prior.next()?;
                if relaxed.contains(&pin.name)
                    || prior.next().is_some()
                    || resolved
                        .iter()
                        .filter(|p| p.crates_io() && p.name == pin.name)
                        .count()
                        != 1
                {
                    return None;
                }
                all.iter().find(|r| r.yanked && r.version == old.version)
            });
            if let Some(old) = current
                .filter(|r| r.yanked)
                .or_else(|| newest.yanked.then_some(&newest))
            {
                repairs.push((pin, old.clone()));
                continue;
            }
            let Some(cutoff) = policy.cutoff.filter(|_| policy.applies(&pin.name)) else {
                continue;
            };
            let already = current == Some(&newest);
            if newest.instant()? <= cutoff
                && !newest.yanked
                && (!prerelease(&pin.version) || current.is_some_and(|r| prerelease(&r.version)))
            {
                continue;
            }
            let mut hold = Hold {
                name: pin.name.clone(),
                current: current.cloned(),
                newest: newest.clone(),
                eligible: None,
                bypass: None,
            };
            if already && !newest.yanked {
                if !holds
                    .iter()
                    .any(|h: &Hold| h.name == pin.name && h.current == hold.current)
                {
                    holds.push(hold)
                }
                continue;
            }
            let choices = candidates(all, &newest, current, cutoff)?;
            match precise(&mut update, pin, &choices) {
                Ok(selected) => {
                    if selected.instant()? <= cutoff {
                        hold.eligible = Some(selected)
                    }
                    holds.push(hold);
                    changed = true;
                    break;
                }
                Err(e) => constraints.push((pin, e)),
            }
        }
        if changed {
            continue;
        }
        let mut bypasses = Vec::new();
        for (pin, old) in &repairs {
            let repair = yank::Repair {
                pin,
                old,
                graph: &resolved,
                before: &before,
                policy,
            };
            match repair.resolve(registry, &mut update, root, &bytes, &seen)? {
                yank::Outcome::DependentChanged => {
                    relaxed.insert(pin.name.clone());
                    changed = true;
                    break;
                }
                yank::Outcome::Changed => {
                    changed = true;
                    break;
                }
                yank::Outcome::Stable(Some(fix)) => bypasses.push(Hold {
                    name: pin.name.clone(),
                    current: Some(old.clone()),
                    newest: fix.clone(),
                    eligible: None,
                    bypass: Some(fix),
                }),
                yank::Outcome::Stable(None) => (),
                yank::Outcome::Blocked(error) => blocked = Some(error),
            }
        }
        if !changed {
            for (child, error) in constraints {
                if let Some(reason) = yank::blocked_dependency(&resolved, child, &repairs, &error) {
                    return Err(reason);
                }
                blocked.get_or_insert(error);
            }
            holds.extend(bypasses);
            return blocked.map_or(Ok(holds), Err);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn at(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &Rfc3339).unwrap()
    }
    const DATE: &str = "2026-01-01T00:00:00Z";
    fn release(v: &str) -> Release {
        Release {
            version: v.into(),
            published: DATE.into(),
            yanked: false,
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-001"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-002"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-013"))]
    fn cutoff_uses_midnight_or_override() {
        let now = at("2026-01-07T23:18:00-02:00");
        for (cooldown, cutoff, expected) in [
            (None, None, DATE),
            (Some("12h"), None, "2026-01-07T12:00:00Z"),
            (None, Some(DATE), DATE),
        ] {
            let policy = Policy::new(None, &Overrides { cooldown, cutoff }, now).unwrap();
            assert_eq!(policy.cutoff, Some(at(expected)));
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-008"))]
    fn exemptions_and_zero() {
        let raw = toml::from_str("[sync]\ncooldownExempt=['fast']").unwrap();
        let policy = Policy::new(Some(&raw), &Overrides::default(), at(DATE)).unwrap();
        assert!(!policy.applies("fast"));
        assert!(policy.applies("slow"));
        assert!(
            !Policy::new(
                None,
                &Overrides {
                    cooldown: Some("0"),
                    cutoff: None
                },
                at(DATE)
            )
            .unwrap()
            .applies("slow")
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-003"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-004"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-006"))]
    fn newest_in_range_includes_cutoff_skips_yanks_and_separates_majors() {
        let mut all = ["2.0.0", "1.5.0", "1.4.0", "1.3.0", "1.2.0", "1.1.0"].map(release);
        all[1].published = "2026-01-01T00:00:00.001Z".into();
        all[2].yanked = true;
        let choices = candidates(&all, &all[1], None, at(DATE)).unwrap();
        assert_eq!(choices[0], &all[3]);
        assert_eq!(
            candidates(&all, &all[0], None, at(DATE)).unwrap(),
            [&all[0]]
        );
        let range = bloomery_semver::Range::parse(">=1.2, <1.3").unwrap();
        assert_eq!(
            choices
                .into_iter()
                .find(|v| range.matches(&Version::locked(&v.version).unwrap())),
            Some(&all[4])
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-005"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-007"))]
    fn prerelease_and_locked_floor() {
        let mut all = ["1.2.0", "1.2.0-beta.2", "1.2.0-beta.1", "1.1.0"].map(release);
        all[0].published = "2026-01-02T00:00:00Z".into();
        assert_eq!(
            candidates(&all, &all[0], Some(&all[3]), at(DATE)).unwrap(),
            [&all[3]]
        );
        assert_eq!(
            candidates(&all, &all[0], Some(&all[2]), at(DATE)).unwrap()[0],
            &all[1]
        );
        assert_eq!(
            candidates(&all, &all[0], Some(&all[0]), at(DATE)).unwrap(),
            [&all[0]]
        );
    }

    struct Fake<'a>(&'a Cell<usize>);
    impl Lookup for Fake<'_> {
        fn local(&self, _: &str, version: &str, _: &str) -> Option<Release> {
            Some(Release {
                yanked: true,
                ..release(version)
            })
        }

        fn releases(&self, name: &str) -> Result<Vec<Release>, String> {
            self.0.set(self.0.get() + 1);
            if name == "bad" {
                return Err("timeout".into());
            }
            Ok(vec![release("1.0.0")])
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-009"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-010"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-012"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-028"))]
    fn snapshot_reuses_lookups_and_fails_closed() {
        let calls = Cell::new(0);
        let mut registry = Registry::new(Fake(&calls));
        let bytes = br#"[[package]]
name="demo"
version="1.0.0"
source="registry+https://github.com/rust-lang/crates.io-index"
"#;
        let mut lock = bloomery_lockfile::decode(
            r#"version = 5
cargo-lock-hash = "0000000000000000000000000000000000000000000000000000000000000000"
[packages."demo-1.0.0"]
edition = "2024"
proc-macro = false
"#,
        )
        .unwrap();
        for _ in 0..2 {
            snapshot(&mut lock, bytes, &mut registry, None).unwrap()
        }
        let package = &lock.packages["demo-1.0.0"];
        assert_eq!(package.yanked, Some(false));
        assert_eq!(package.published.as_deref(), Some(DATE));
        assert_eq!(calls.get(), 1);
        let previous = lock.clone();
        snapshot(
            &mut lock,
            bytes,
            &mut Registry::new(Fake(&calls)),
            Some(&previous),
        )
        .unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(lock.packages["demo-1.0.0"].yanked, Some(true));
        assert_eq!(
            registry.get("bad").unwrap_err(),
            "crates.io lookup for bad failed: timeout"
        );
        assert!(registry.find("demo", "2.0.0").is_err());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-003"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-007"))]
    fn resolution_rechecks_transitive_changes_and_reports_existing_pins() {
        struct Graph;
        impl Lookup for Graph {
            fn releases(&self, _: &str) -> Result<Vec<Release>, String> {
                let mut recent = release("1.3.0");
                recent.published = "2026-01-02T00:00:00Z".into();
                Ok(vec![recent, release("1.2.0"), release("1.1.0")])
            }
        }
        let dir = std::env::temp_dir().join(format!("bloomery-releases-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Cargo.lock");
        let pin = |name: &str, v: &str| {
            format!(
                r#"[[package]]
name="{name}"
version="{v}"
source="registry+https://github.com/rust-lang/crates.io-index"
"#
            )
        };
        let existing = pin("existing", "1.3.0");
        fs::write(&path, existing.clone() + &pin("parent", "1.3.0")).unwrap();
        let policy = Policy {
            cutoff: Some(at(DATE)),
            exempt: BTreeSet::new(),
        };
        let mut attempts = Vec::new();
        let result = enforce(
            &dir,
            Some(existing.as_bytes()),
            &policy,
            &mut Registry::new(Graph),
            |spec, v| {
                attempts.push((spec.to_string(), v.to_string()));
                let mut next = existing.clone() + &pin("parent", "1.2.0");
                match (spec, v) {
                    ("parent@1.3.0", "1.2.0") => next += &pin("child", "1.3.0"),
                    ("child@1.3.0", "1.2.0") => return Err("child requires <1.2".into()),
                    ("child@1.3.0", "1.1.0") => next += &pin("child", v),
                    _ => panic!("unexpected precise pin"),
                }
                fs::write(&path, next).unwrap();
                Ok(())
            },
        );
        fs::remove_dir_all(dir).unwrap();
        let holds = result.unwrap();
        assert_eq!(attempts.len(), 3);
        assert_eq!(holds.len(), 3);
        assert_eq!(holds[0].current, Some(holds[0].newest.clone()));
        assert_eq!(holds[2].eligible, Some(release("1.1.0")));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-011"))]
    fn human_and_json_holds() {
        let hold = Hold {
            name: "demo".into(),
            current: Some(release("1.0.0")),
            newest: release("1.2.0"),
            eligible: Some(release("1.1.0")),
            bypass: None,
        };
        let json = serde_json::to_value(&hold).unwrap();
        for key in ["current", "newest", "eligible"] {
            assert_eq!(json[key]["published"], DATE);
            assert!(
                hold.to_string()
                    .contains(json[key]["version"].as_str().unwrap())
            );
        }
        assert!(hold.to_string().contains(DATE));
    }
}
