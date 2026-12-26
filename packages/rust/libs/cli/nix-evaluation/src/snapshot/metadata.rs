//! Direct derivation metadata for one snapshot generation. Output validity,
//! dynamic output resolution and recursive graphs always come from Nix.
use super::fingerprint;
use bloomery_nix::DerivationMetadata;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

type Paths = BTreeMap<String, Vec<String>>;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Missing paths and unusable records go through the same Nix query as a cold run.
#[derive(Default)]
pub struct PlanCache {
    pub(super) path: Option<PathBuf>,
    pub(super) referrers: BTreeMap<String, String>,
}

impl PlanCache {
    pub fn resolve(
        &self,
        requested: &[String],
        validate: impl FnOnce(&[String]) -> Result<BTreeSet<String>, String>,
        load: impl FnOnce(&[String]) -> Result<DerivationMetadata, String>,
    ) -> Result<DerivationMetadata, String> {
        if self.path.is_none() || requested.is_empty() {
            return load(requested);
        }
        let (mut outputs, mut dependencies) = self.read().unwrap_or_default();
        let candidates: Vec<_> = requested
            .iter()
            .filter(|drv| {
                outputs.get(*drv).is_some_and(|paths| !paths.is_empty())
                    && dependencies.contains_key(*drv)
            })
            .cloned()
            .collect();
        let valid = self.confirm(candidates, validate);
        outputs.retain(|drv, _| valid.contains(drv));
        dependencies.retain(|drv, _| valid.contains(drv));
        let missing: Vec<_> = requested
            .iter()
            .filter(|drv| !valid.contains(*drv))
            .cloned()
            .collect();
        let mut result = DerivationMetadata {
            outputs,
            dependencies,
            unresolved_outputs: vec![],
        };
        if !missing.is_empty() {
            let fresh = load(&missing)?;
            result.outputs.extend(fresh.outputs);
            result.dependencies.extend(fresh.dependencies);
            result.unresolved_outputs = fresh.unresolved_outputs;
            self.save(&result);
        }
        Ok(result)
    }

    // A live record retains its entire input closure. Recheck the small set of
    // records, together with any direct derivations outside those closures.
    fn confirm(
        &self,
        candidates: Vec<String>,
        validate: impl FnOnce(&[String]) -> Result<BTreeSet<String>, String>,
    ) -> BTreeSet<String> {
        if candidates.is_empty() {
            return BTreeSet::new();
        }
        let proof = |drv: &String| self.referrers.get(drv).unwrap_or(drv).clone();
        let required: BTreeSet<_> = candidates.iter().map(proof).collect();
        let valid = validate(&required.into_iter().collect::<Vec<_>>()).unwrap_or_default();
        candidates
            .into_iter()
            .filter(|drv| valid.contains(&proof(drv)))
            .collect()
    }

    fn read(&self) -> Option<(Paths, Paths)> {
        let bytes = read_checked(self.path.as_ref()?, MAX_BYTES)?;
        serde_json::from_slice(&bytes).ok()
    }

    fn save(&self, data: &DerivationMetadata) -> Option<()> {
        let path = self.path.as_ref()?;
        // Keep only complete, input-addressed rows. The caller still sees
        // every unresolved output for live resolution.
        let mut outputs = BTreeMap::new();
        let mut dependencies = BTreeMap::new();
        for (drv, paths) in &data.outputs {
            if !paths.is_empty()
                && let Some(inputs) = data.dependencies.get(drv)
            {
                outputs.insert(drv, paths);
                dependencies.insert(drv, inputs);
            }
        }
        let bytes = serde_json::to_vec(&(outputs, dependencies)).ok()?;
        save_checked(path, &bytes, MAX_BYTES)
    }
}

pub(super) fn read_checked(path: &std::path::Path, limit: u64) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut checksum = [0; 16];
    file.read_exact(&mut checksum).ok()?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 + 16 > limit || checksum != fingerprint(&bytes).as_bytes() {
        return None;
    }
    Some(bytes)
}

pub(super) fn save_checked(path: &std::path::Path, bytes: &[u8], limit: u64) -> Option<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    if bytes.len() as u64 + 16 > limit {
        return None;
    }
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("{}-{sequence}", std::process::id()));
    let mut file = File::create_new(&temp).ok()?;
    let saved = file
        .write_all(fingerprint(bytes).as_bytes())
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| fs::rename(&temp, path));
    if saved.is_err() {
        let _ = fs::remove_file(temp);
    }
    saved.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(paths: &[String]) -> Result<DerivationMetadata, String> {
        let project = |suffix: &str| {
            paths
                .iter()
                .map(|p| (p.clone(), vec![format!("{p}-{suffix}")]))
                .collect()
        };
        Ok(DerivationMetadata {
            outputs: project("out"),
            dependencies: project("input"),
            unresolved_outputs: vec![],
        })
    }

    fn confirm(paths: &[String]) -> Result<BTreeSet<String>, String> {
        Ok(paths.iter().cloned().collect())
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SNAPSHOT-018"))]
    fn one_live_record_confirms_many_inputs_but_never_other_derivations() {
        let covered: Vec<_> = (0..2048).map(|i| format!("{i}.drv")).collect();
        let mut cache = PlanCache::default();
        for drv in &covered {
            cache.referrers.insert(drv.clone(), "plan.drv".into());
        }
        let mut all = covered.clone();
        all.push("loose.drv".into());
        let confirmed = cache.confirm(all.clone(), |paths| {
            assert_eq!(paths, ["loose.drv", "plan.drv"]);
            Ok(["plan.drv".into()].into())
        });
        assert_eq!(confirmed, covered.into_iter().collect::<BTreeSet<_>>());
        let gone = cache.confirm(all, |_| Ok(["loose.drv".into()].into()));
        assert_eq!(gone, BTreeSet::from([String::from("loose.drv")]));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SNAPSHOT-016"))]
    fn only_changed_derivations_need_new_metadata() {
        let path = std::env::temp_dir().join(format!("metadata-warm-{}", std::process::id()));
        let cache = PlanCache {
            path: Some(path.clone()),
            ..Default::default()
        };
        let initial = ["a".into(), "b".into()];
        let first = cache.resolve(&initial, confirm, record).unwrap();
        let reordered = ["b".into(), "a".into(), "a".into()];
        let second = cache
            .resolve(&reordered, confirm, |_| {
                panic!("warm metadata queried again")
            })
            .unwrap();
        assert_eq!(first.outputs, second.outputs);
        assert_eq!(first.dependencies, second.dependencies);
        let changed = ["b".into(), "c".into()];
        let updated = cache
            .resolve(
                &changed,
                |seen| {
                    assert_eq!(seen, ["b"]);
                    confirm(seen)
                },
                |missing| {
                    assert_eq!(missing, ["c"]);
                    record(missing)
                },
            )
            .unwrap();
        let cold = record(&changed).unwrap();
        assert_eq!(updated.outputs, cold.outputs);
        assert_eq!(updated.dependencies, cold.dependencies);
        fs::remove_file(path).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SNAPSHOT-017"))]
    fn requery_unresolved_collected_and_unverified_derivations() {
        let path = std::env::temp_dir().join(format!("metadata-stale-{}", std::process::id()));
        let cache = PlanCache {
            path: Some(path.clone()),
            ..Default::default()
        };
        let all = ["a".into(), "b".into(), "c".into()];
        let mut incomplete = record(&all).unwrap();
        incomplete.outputs.get_mut("a").unwrap().clear();
        incomplete.unresolved_outputs.push(("a".into(), 1));
        cache.save(&incomplete).unwrap();
        let (outputs, dependencies) = cache.read().unwrap();
        assert!(!outputs.contains_key("a"));
        assert!(!dependencies.contains_key("a"));
        let result = cache
            .resolve(
                &all,
                |seen| {
                    assert_eq!(seen, ["b", "c"]);
                    Ok(["c".to_owned()].into())
                },
                |missing| {
                    assert_eq!(missing, ["a", "b"]);
                    record(missing)
                },
            )
            .unwrap();
        assert_eq!(result.outputs, record(&all).unwrap().outputs);
        cache
            .resolve(
                &all,
                |_| Err("offline".into()),
                |missing| {
                    assert_eq!(missing, all);
                    record(missing)
                },
            )
            .unwrap();

        let mut corrupt = fs::read(&path).unwrap();
        corrupt[0] ^= 1;
        fs::write(&path, corrupt).unwrap();
        let error = cache.resolve(
            &all,
            |_| panic!("corrupt cache"),
            |missing| {
                assert_eq!(missing, all);
                Err("metadata unavailable".into())
            },
        );
        assert_eq!(error.err().as_deref(), Some("metadata unavailable"));
        fs::remove_file(path).unwrap();
    }
}
