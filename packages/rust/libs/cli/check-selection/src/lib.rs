pub mod cutoff;
pub mod reports;
pub mod selection;
pub mod generated {
    use bloomery_check_catalog::catalog::SystemCatalog;
    use bloomery_check_storage::decisions;
    use bloomery_check_support::model::{CheckRecord, FailureDraft, Notice, Outcome};
    use bloomery_lockfile::{
        LOCK_VERSION, SharedLock, WorkspaceLock, canonical_text, decode_shared,
    };
    use serde_json::Value;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    pub struct Inventory<'a> {
        pub checks: &'a [String],
        pub manifests: Option<BTreeSet<&'a str>>,
        pub duration_path: &'a str,
        pub health_path: &'a str,
        pub test_count: usize,
    }

    pub struct Audit {
        growth: Vec<String>,
        failures: Vec<(String, String)>,
    }

    impl Audit {
        pub fn report(
            self,
            notices: &mut Vec<Notice>,
            outcomes: &mut BTreeMap<String, CheckRecord>,
            failures: &mut Vec<FailureDraft>,
        ) {
            if !self.growth.is_empty() {
                notices.insert(
                    0,
                    Notice {
                        code: "GeneratedFileGrowth".into(),
                        message: format!(
                            "Generated files against HEAD in bytes: {}",
                            self.growth.join(", ")
                        ),
                    },
                );
            }
            for (file, error) in self.failures {
                let id = "static:generated-files";
                outcomes.insert(
                    id.into(),
                    CheckRecord {
                        id: id.into(),
                        timing: None,
                        outcome: Outcome::Failed,
                        blocked_by: None,
                        logs: vec![],
                    },
                );
                failures.push(bloomery_check_support::model::finding(
                    id,
                    "GeneratedFileBudget",
                    &file,
                    format!("{file}: {error}"),
                ));
            }
        }
    }
    pub fn read_evaluation_decisions(path: &Path, force: bool) -> Result<(Value, bool), String> {
        use bloomery_check_storage::decisions::{evaluation, parse};
        use serde_json::json;
        use std::fs;
        bloomery_check_storage::decisions::require_migrated(path)?;
        let empty = || json!({"schema_version":2,"checks":{}});
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((empty(), false)),
            Err(e) => return Err(e.to_string()),
        };
        let parsed = parse(&bytes);
        match parsed.as_ref().map_err(Clone::clone).and_then(evaluation) {
            Ok(value) => Ok((value, false)),
            Err(_) if force => {
                let mut recovered = empty();
                if let Ok(value) = parsed
                    && let Some(rows) = value["checks"].as_object()
                {
                    for (id, row) in rows {
                        let single = json!({"schema_version":2,"checks":{(id):row}});
                        if evaluation(&single).is_ok() {
                            recovered["checks"][id] = row.clone();
                        }
                    }
                }
                Ok((recovered, true))
            }
            Err(e) => Err(e),
        }
    }

    pub fn prune_evaluation_decisions(
        decisions: &mut Value,
        catalogs: &BTreeMap<String, SystemCatalog>,
    ) -> Result<(), String> {
        decisions["checks"]
            .as_object_mut()
            .ok_or("missing checks")?
            .retain(|id, _| {
                let Some((system, attr)) = id.strip_prefix("nix:").and_then(|s| s.split_once(':'))
                else {
                    return false;
                };
                catalogs
                    .get(system)
                    .is_none_or(|catalog| catalog.attributes.iter().any(|name| name == attr))
            });
        Ok(())
    }

    fn base_size(root: &Path, revision: &str, path: &str) -> Option<usize> {
        let result = Command::new("git")
            .args(["cat-file", "-s", &format!("{revision}:./{path}")])
            .current_dir(root)
            .output()
            .ok()?;
        result
            .status
            .success()
            .then(|| {
                std::str::from_utf8(&result.stdout)
                    .ok()?
                    .trim()
                    .parse()
                    .ok()
            })
            .flatten()
    }

    fn growth(path: &str, size: usize, base: usize) -> String {
        format!("{path} {size} ({:+} B)", size as i128 - base as i128)
    }

    // Count bytes as stored, including padding, comments and table headers.
    fn sections(text: &str) -> Vec<(usize, &str)> {
        let mut entries = Vec::new();
        let mut name = "header";
        let mut size = 0;
        for line in text.split_inclusive('\n') {
            if line.starts_with('[') {
                entries.push((size, name));
                name = line.trim();
                size = 0;
            }
            size += line.len();
        }
        entries.push((size, name));
        entries
    }

    fn check_bytes(
        text: &str,
        bound: usize,
        entry_limit: impl Fn(&str) -> usize,
        problem: Option<String>,
    ) -> Result<(), String> {
        check_entries(text.len(), sections(text), bound, entry_limit, problem)
    }

    fn check_entries(
        size: usize,
        mut entries: Vec<(usize, &str)>,
        bound: usize,
        entry_limit: impl Fn(&str) -> usize,
        problem: Option<String>,
    ) -> Result<(), String> {
        entries.sort_unstable_by(|a, b| b.cmp(a));
        let oversized = entries.iter().find(|(n, key)| *n > entry_limit(key));
        if problem.is_none() && size <= bound && oversized.is_none() {
            return Ok(());
        }
        let detail = problem.unwrap_or_else(|| match oversized {
            Some((n, key)) => format!(
                "entry {} has {n} bytes, limit {}",
                key.chars().take(100).collect::<String>(),
                entry_limit(key)
            ),
            None => "file limit exceeded".into(),
        });
        let top = entries
            .iter()
            .take(3)
            .map(|(n, k)| format!("{} {n} B", k.chars().take(80).collect::<String>()))
            .collect::<Vec<_>>()
            .join(", ");
        Err(format!(
            "{} bytes, bound {bound} bytes. {detail}. Largest contributors: {top}",
            size
        ))
    }

    pub fn prune_durations(
        accepted: &mut BTreeMap<String, u64>,
        live: &BTreeMap<&str, BTreeSet<String>>,
        catalog: Option<&[String]>,
        adopt: bool,
        path: &str,
        failures: &mut Vec<FailureDraft>,
    ) {
        accepted.retain(|key, _| {
            let Some((id, subject)) = key.split_once(' ') else {
                return false;
            };
            let absent = catalog.is_some_and(|ids| !known_check(id, ids));
            let missing =
                subject != "derivation" && live.get(id).is_some_and(|set| !set.contains(subject));
            if (missing || absent) && adopt {
                return false;
            }
            if missing && catalog.is_some() {
                failures.push(bloomery_check_support::model::finding(
                    id,
                    "StaleDuration",
                    key,
                    format!(
                        "{}: stale timing {key}. Run bloomery check --init-durations",
                        path
                    ),
                ));
            }
            true
        });
    }
    fn known_check(id: &str, checks: &[String]) -> bool {
        let Some((system, attr)) = id.strip_prefix("nix:").and_then(|s| s.split_once(':')) else {
            return false;
        };
        let prefix = format!("nix:{system}:");
        if system.is_empty() || attr.is_empty() {
            return false;
        }
        if checks.iter().any(|key| key.starts_with(&prefix)) {
            return checks.iter().any(|key| key == id);
        }
        // There is no evidence of removal for systems outside discovery.
        true
    }

    impl Inventory<'_> {
        fn summary(&self, path: &str, text: &str) -> Result<(), String> {
            let health = path == self.health_path;
            let timing = path == self.duration_path;
            let count = self
                .checks
                .iter()
                .filter(|id| id.starts_with("nix:"))
                .count();
            let (bound, limit) = if health {
                (
                    1024 + 256 * self.manifests.as_ref().map_or(count, BTreeSet::len),
                    512,
                )
            } else if timing {
                (128 + 512 * (count + self.test_count), 1024)
            } else {
                (128 + 192 * count, 512)
            };
            let mut selection = 0;
            let mut validate = || -> Result<(), String> {
                let doc = decisions::parse(text.as_bytes())?;
                let (section, normalized) = if health {
                    selection = 128
                        * doc["policy"]["selection"]["members"]
                            .as_array()
                            .map_or(0, Vec::len);
                    ("crates", decisions::health(&doc)?)
                } else if timing {
                    ("accepted_ms", decisions::duration(&doc)?)
                } else {
                    ("checks", decisions::evaluation(&doc)?)
                };
                if normalized != doc {
                    return Err("unexpected legacy entries, run bloomery config upgrade".into());
                }
                for key in normalized[section].as_object().unwrap().keys() {
                    let live = if health {
                        self.manifests
                            .as_ref()
                            .is_none_or(|set| set.contains(key.as_str()))
                    } else {
                        let id = if timing {
                            key.split_once(' ').ok_or("invalid duration")?.0
                        } else {
                            key
                        };
                        known_check(id, self.checks)
                    };
                    if !live {
                        return Err(format!("stale {section} entry {key}"));
                    }
                }
                Ok(())
            };
            let problem = validate().err();
            check_bytes(
                text,
                bound + selection,
                |key| {
                    if key == "[policy.selection]" {
                        limit + selection
                    } else {
                        limit
                    }
                },
                problem,
            )
        }

        pub fn audit(
            &self,
            root: &Path,
            revision: Option<&str>,
            review: Option<&LockReview>,
        ) -> Audit {
            let mut audit = Audit {
                growth: vec![],
                failures: vec![],
            };
            for path in [
                "bloomery.lock",
                "Cargo.lock",
                "flake.lock",
                self.health_path,
                decisions::EVALUATION_SUMMARY,
                self.duration_path,
            ] {
                if path.ends_with(".toml")
                    && let Err(error) = decisions::require_migrated(&root.join(path))
                {
                    audit.failures.push((path.into(), error));
                    continue;
                }
                let text = match fs::read_to_string(root.join(path)) {
                    Ok(value) => value,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if let Some(old) = revision.and_then(|rev| base_size(root, rev, path)) {
                            audit.growth.push(growth(path, 0, old));
                        }
                        continue;
                    }
                    Err(e) => {
                        audit.failures.push((path.into(), e.to_string()));
                        continue;
                    }
                };
                if let Some(revision) = revision {
                    let old = base_size(root, revision, path)
                        .or_else(|| {
                            let json = decisions::legacy_summary(Path::new(path));
                            base_size(root, revision, json.to_str()?)
                        })
                        .unwrap_or_default();
                    audit.growth.push(growth(path, text.len(), old));
                }
                let checked = match path {
                    "bloomery.lock" => LockReview::check(review, root, &text),
                    "Cargo.lock" => check_cargo(&text),
                    "flake.lock" => check_flake(&text),
                    _ => self.summary(path, &text),
                };
                if let Err(error) = checked {
                    audit.failures.push((path.into(), error))
                }
            }
            audit
        }
    }

    // Cargo and Nix own the syntax of their locks. Keep their bytes intact.
    fn check_cargo(text: &str) -> Result<(), String> {
        let cargo: Value = toml::from_str(text).map_err(|e| e.to_string())?;
        let packages = cargo["package"]
            .as_array()
            .ok_or("missing Cargo packages")?;
        let mut entries = Vec::new();
        let mut limits = BTreeMap::new();
        let mut bound = 4096;
        let mut parts = text.split("[[package]]");
        entries.push((parts.next().unwrap().len(), "header"));
        for (package, part) in packages.iter().zip(parts) {
            let name = package["name"]
                .as_str()
                .ok_or("missing Cargo package name")?;
            let deps = package["dependencies"].as_array().map_or(0, Vec::len);
            // Cargo disambiguates duplicate package names with versions and sources.
            if let Some(dependencies) = package["dependencies"].as_array() {
                bound += dependencies
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|id| id.len().saturating_sub(48))
                    .sum::<usize>();
            }
            bound += 320
                + 64 * deps
                + package["source"]
                    .as_str()
                    .map_or(0, |v| v.len().saturating_sub(64));
            let limit = 8192 + 1024 * deps;
            limits
                .entry(name)
                .and_modify(|n: &mut usize| *n = (*n).max(limit))
                .or_insert(limit);
            entries.push((part.len() + 11, name));
        }
        check_entries(
            text.len(),
            entries,
            bound,
            |name| limits.get(name).copied().unwrap_or(4096),
            None,
        )
    }

    fn check_flake(text: &str) -> Result<(), String> {
        let doc: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let nodes = doc["nodes"].as_object().ok_or("missing flake nodes")?;
        let mut pending = vec![doc["root"].as_str().ok_or("missing flake root")?];
        let mut live = BTreeSet::new();
        while let Some(key) = pending.pop() {
            if !live.insert(key) {
                continue;
            }
            let node = nodes
                .get(key)
                .ok_or_else(|| format!("unknown input {key}"))?;
            if let Some(inputs) = node["inputs"].as_object() {
                pending.extend(inputs.values().filter_map(Value::as_str));
            }
        }
        let problem = nodes
            .keys()
            .find(|key| !live.contains(key.as_str()))
            .map(|key| format!("stale flake node {key}"));
        let inputs = |key: &str| nodes[key]["inputs"].as_object().map_or(0, |v| v.len());
        let bound = 512
            + live
                .iter()
                .map(|key| {
                    let source_bytes = ["original", "locked"]
                        .iter()
                        .filter_map(|field| nodes[*key][*field]["url"].as_str())
                        .map(|url| url.len().saturating_sub(64))
                        .sum::<usize>();
                    640 + 128 * inputs(key) + source_bytes
                })
                .sum::<usize>();
        let entries = nodes
            .iter()
            .map(|(key, v)| (key.len() + v.to_string().len(), key.as_str()))
            .collect();
        check_entries(
            text.len(),
            entries,
            bound,
            |key| 8192 + 1024 * inputs(key),
            problem,
        )
    }

    /// Hold both inputs for exact comparison at finalization, for this run only.
    pub struct LockReview {
        lock: std::sync::Arc<str>,
        cargo: String,
        result: Result<(), String>,
    }

    impl LockReview {
        pub fn prepare(root: &Path) -> Option<Self> {
            Self::prepare_with_lock(&WorkspaceLock::new(root))
        }

        pub fn prepare_with_lock(input: &WorkspaceLock<'_>) -> Option<Self> {
            let snapshot = input.read().ok()?;
            let cargo = fs::read_to_string(input.root().join("Cargo.lock")).ok()?;
            let result = check_lock(&snapshot.text, &cargo, snapshot.model.as_ref());
            Some(Self {
                lock: snapshot.text.clone(),
                cargo,
                result,
            })
        }

        fn check(prepared: Option<&Self>, root: &Path, text: &str) -> Result<(), String> {
            let cargo = fs::read_to_string(root.join("Cargo.lock")).map_err(|e| e.to_string())?;
            if let Some(first) = prepared
                && first.lock.as_ref() == text
                && first.cargo == cargo
            {
                return first.result.clone();
            }
            check_lock(text, &cargo, decode_shared(text).as_ref())
        }
    }

    fn check_lock(
        text: &str,
        cargo: &str,
        decoded: Result<&SharedLock, &String>,
    ) -> Result<(), String> {
        let cargo: Value = toml::from_str(cargo).map_err(|e| e.to_string())?;
        let packages = cargo["package"]
            .as_array()
            .ok_or("missing Cargo packages")?;
        let mut local = BTreeSet::new();
        let mut local_ids = BTreeSet::new();
        let mut limits = BTreeMap::new();
        let lock = decoded.map_err(Clone::clone)?;
        let variants = bloomery_lockfile::package_variants(lock);
        let mut bound = 1024;
        for row in packages {
            let name = row["name"].as_str().ok_or("missing Cargo package name")?;
            let id = format!(
                "{name}-{}",
                row["version"]
                    .as_str()
                    .ok_or("missing Cargo package version")?
            );
            if row.get("source").is_none() {
                local.insert(name);
                local_ids.insert(id.clone());
            }
            let deps = row["dependencies"].as_array().map_or(0, Vec::len);
            let mut limit = 1024 + 512 * deps;
            bound += 192 + 64 * deps;
            if let Some(package) = lock.packages.get(&id) {
                limit += 128 * package.features.len();
                bound += 48 * package.features.len();
            }
            if let Some(records) = variants.get(id.as_str()) {
                for (features, edges) in records {
                    limit += 256 + 128 * features.len() + 512 * edges.len();
                    bound += 192 + 48 * features.len() + 64 * edges.len();
                }
            }
            limits.insert(id, limit);
        }
        bound += local.len() * 384;
        bound += 64 * bloomery_lockfile::distinct_selection_indexes(lock, &variants);
        let validate = || -> Result<(), String> {
            for key in lock.packages.keys().chain(lock.contexts.keys()) {
                if !limits.contains_key(key) {
                    return Err(format!("stale package {key}"));
                }
            }
            for key in lock.manifest_hashes.keys() {
                if !local.contains(key.as_str()) {
                    return Err(format!("stale manifest {key}"));
                }
            }
            for key in lock.contexts.keys() {
                if !local_ids.contains(key) {
                    return Err(format!("unexpected context {key}"));
                }
            }
            if lock.version == LOCK_VERSION && canonical_text(lock)? != text {
                return Err("unexpected or redundant lock data, run bloomery sync".into());
            }
            Ok(())
        };
        check_bytes(
            text,
            bound,
            |key| {
                if key == "[manifest-hashes]" {
                    return 64 + 160 * local.len();
                }
                if key.starts_with("[contexts.") {
                    return 256 + 128 * packages.len();
                }
                key.split('"')
                    .nth(1)
                    .and_then(|id| limits.get(id))
                    .copied()
                    .unwrap_or(1024)
            },
            validate().err(),
        )
        .map_err(|error| {
            if lock.version < LOCK_VERSION {
                format!(
                    "{error}. Legacy lock version {}, run bloomery sync",
                    lock.version
                )
            } else {
                error
            }
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-018"))]
        fn pruning_only_removes_disproved_subjects() {
            let mut accepted = BTreeMap::from([
                ("nix:s:demo old".into(), 42),
                ("nix:s:demo new".into(), 10),
                ("nix:s:cached unmeasured".into(), 100),
            ]);
            let live = BTreeMap::from([("nix:s:demo", BTreeSet::from(["new".into()]))]);
            let mut failures = vec![];
            let ids = ["nix:s:demo".into(), "nix:s:cached".into()];
            prune_durations(
                &mut accepted,
                &live,
                Some(&ids),
                false,
                "times",
                &mut failures,
            );
            assert_eq!(
                failures,
                [bloomery_check_support::model::finding(
                    "nix:s:demo",
                    "StaleDuration",
                    "nix:s:demo old",
                    "times: stale timing nix:s:demo old. Run bloomery check --init-durations"
                        .into()
                )]
            );
            prune_durations(
                &mut accepted,
                &live,
                Some(&ids),
                true,
                "times",
                &mut failures,
            );
            assert_eq!(
                accepted,
                BTreeMap::from([
                    ("nix:s:demo new".into(), 10),
                    ("nix:s:cached unmeasured".into(), 100)
                ])
            );
        }
        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-018"))]
        fn flake_rejects_unreachable_nodes() {
            let error = check_flake(r#"{"root":"a","nodes":{"a":{},"old":{}}}"#).unwrap_err();
            assert_eq!(
                error,
                "38 bytes, bound 1152 bytes. stale flake node old. Largest contributors: old 5 B, a 3 B"
            );
        }
        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-017"))]
        fn padding_cannot_hide_in_a_single_entry() {
            let text = "[short]\n[big]\n#padding\n";
            let error = check_bytes(text, 100, |_| 10, None).unwrap_err();
            assert_eq!(
                error,
                "23 bytes, bound 100 bytes. entry [big] has 15 bytes, limit 10. Largest contributors: [big] 15 B, [short] 8 B, header 0 B"
            );
            assert_eq!(
                check_bytes(text, 12, |_| 100, None).unwrap_err(),
                "23 bytes, bound 12 bytes. file limit exceeded. Largest contributors: [big] 15 B, [short] 8 B, header 0 B"
            );
        }
        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-018"))]
        fn removed_checks_are_stale() {
            let inventory = Inventory {
                checks: &["nix:s:live".into()],
                manifests: None,
                duration_path: "duration",
                health_path: "health",
                test_count: 0,
            };
            let text = "schema_version = 2\n[checks.'nix:s:removed']\nthunks = 10\n";
            assert_eq!(
                inventory.summary("eval", text).unwrap_err(),
                "56 bytes, bound 320 bytes. stale checks entry nix:s:removed. Largest contributors: [checks.'nix:s:removed'] 37 B, header 19 B"
            );
            assert_eq!(
                inventory.summary("eval", &text.replace("removed", "live")),
                Ok(())
            );
        }
        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-019"))]
        fn signed_growth_includes_file_and_total() {
            let audit = Audit {
                growth: vec![growth("a", 110, 100), growth("b", 80, 100)],
                failures: vec![],
            };
            let mut notices = vec![];
            audit.report(&mut notices, &mut BTreeMap::new(), &mut vec![]);
            assert_eq!(
                notices,
                [Notice {
                    code: "GeneratedFileGrowth".into(),
                    message: "Generated files against HEAD in bytes: a 110 (+10 B), b 80 (-20 B)"
                        .into()
                }]
            );
        }
        #[test]
        #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-033"))]
        fn lock_upgrade_is_byte_stable() {
            let input = format!(
                "version = 6\ncargo-lock-hash = '{}'\n[packages.demo]\nedition = '2021'\nproc-macro = false\n",
                "a".repeat(64)
            );
            let cargo = "[[package]]\nname='demo'\nversion='1.0.0'\n";
            let registry =
                format!("{cargo}source='registry+https://github.com/rust-lang/crates.io-index'\n");
            assert_eq!(
                bloomery_lockfile::compact_lock(&input, &registry).unwrap_err(),
                "demo-1.0.0 lacks publication metadata, run bloomery sync"
            );
            let first = bloomery_lockfile::compact_lock(&input, cargo).unwrap();
            let rendered = std::str::from_utf8(&first).unwrap();
            assert_eq!(
                rendered,
                format!(
                    "# This file is automatically @generated by Bloomery.\n# It is not intended for manual editing.\nversion = 7\ncargo-lock-hash = \"{}\"\n\n[manifest-hashes]\n\n[packages.demo]\n",
                    "a".repeat(64)
                )
            );
            assert_eq!(
                first,
                bloomery_lockfile::compact_lock(rendered, cargo).unwrap()
            );
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-017"))]
        fn selection_allows_fifty_members() {
            let inventory = Inventory {
                checks: &[],
                manifests: None,
                health_path: "health",
                duration_path: "duration",
                test_count: 0,
            };
            let members: Vec<_> = (0..50).map(|i| format!("workspace-member-{i}")).collect();
            let summary = serde_json::json!({"schema_version":5,"algorithm_version":2,"policy":{"selection":{"members":members},"scoring":{}},"workspace":9000,"crates":{"a":9000}});
            let bytes = decisions::encode(&summary).unwrap();
            assert_eq!(
                inventory.summary("health", std::str::from_utf8(&bytes).unwrap()),
                Ok(())
            );
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-017"))]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-022"))]
        fn feature_heavy_variants_fit_lock_budget() {
            let root = std::env::temp_dir().join(format!("feature-budget-{}", std::process::id()));
            fs::create_dir(&root).unwrap();
            fs::write(
                root.join("Cargo.lock"),
                "[[package]]\nname='web-sys'\nversion='1.0.0'\n",
            )
            .unwrap();
            let features: Vec<_> = (0..500).map(|i| format!("WindowFeature{i:03}")).collect();
            for global in [&features[..], &features[..1]] {
                let input = format!(
                    "version=7\ncargo-lock-hash='{}'\n[packages.'web-sys-1.0.0']\nfeatures={global:?}\n[[packages.'web-sys-1.0.0'.variants]]\nfeatures={:?}\n[contexts.'web-sys-1.0.0'.variants]\n'web-sys-1.0.0'=0\n",
                    "0".repeat(64),
                    &features[..300]
                );
                let canonical = bloomery_lockfile::compact_lock(&input, "").unwrap();
                let text = std::str::from_utf8(&canonical).unwrap();
                assert_eq!(LockReview::check(None, &root, text), Ok(()));
                let padded = format!("{text}\n");
                assert_eq!(decode_shared(&padded), decode_shared(text));
                assert!(
                    LockReview::check(None, &root, &padded)
                        .unwrap_err()
                        .contains("unexpected or redundant lock data, run bloomery sync")
                );
            }
            fs::remove_dir_all(root).unwrap();
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-023"))]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-024"))]
        fn final_audit_reuses_only_the_same_pair_of_lock_files() {
            let root = std::env::temp_dir().join(format!("lock-review-{}", std::process::id()));
            fs::create_dir(&root).unwrap();
            let cargo = "[[package]]\nname='demo'\nversion='1.0.0'\n";
            let input = format!(
                "version=7\ncargo-lock-hash='{}'\n[packages.'demo-1.0.0']\n",
                "a".repeat(64)
            );
            let text =
                String::from_utf8(bloomery_lockfile::compact_lock(&input, cargo).unwrap()).unwrap();
            fs::write(root.join("Cargo.lock"), cargo).unwrap();
            fs::write(root.join("bloomery.lock"), &text).unwrap();
            assert_eq!(LockReview::check(None, &root, &text), Ok(()));
            let mut prepared = LockReview::prepare(&root).unwrap();
            assert_eq!(prepared.result, Ok(()));
            prepared.result = Err("prepared".into());
            assert_eq!(
                LockReview::check(Some(&prepared), &root, &text),
                Err("prepared".into())
            );
            let compare_cold = |input: &str, reason: &str| {
                let error = LockReview::check(Some(&prepared), &root, input).unwrap_err();
                assert!(error.contains(reason), "{error}");
                assert_eq!(Err(error), LockReview::check(None, &root, input));
            };
            compare_cold(
                &format!("{text}\n"),
                "unexpected or redundant lock data, run bloomery sync",
            );
            fs::write(root.join("Cargo.lock"), cargo.replace("demo", "also")).unwrap();
            compare_cold(&text, "stale package demo-1.0.0");
            fs::remove_dir_all(root).unwrap();
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-017"))]
        fn external_locks_allow_dependency_growth() {
            let source = format!("git+https://example.org/{}", "segment/".repeat(35));
            let mut cargo = String::from("version = 4\n");
            let mut nodes = serde_json::json!({"root":{"inputs":{}}});
            for i in 0..100 {
                let name = format!("package-{i}");
                cargo.push_str(&format!("[[package]]\nname='{name}'\nversion='1.0.0'\nsource='{source}'\ndependencies=['shared 1.0.0 ({source})']\n"));
                nodes["root"]["inputs"][&name] = name.clone().into();
                nodes[&name] = serde_json::json!({"original":{"type":"git","url":source},"locked":{"type":"git","url":source,"rev":"a".repeat(40),"narHash":"b".repeat(52)}});
            }
            let flake =
                serde_json::to_string_pretty(&serde_json::json!({"root":"root","nodes":nodes}))
                    .unwrap();
            assert_eq!(check_cargo(&cargo), Ok(()));
            assert_eq!(check_flake(&flake), Ok(()));
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-021"))]
        fn legacy_size_failures_recommend_sync() {
            let root = std::env::temp_dir().join(format!("legacy-budget-{}", std::process::id()));
            fs::create_dir(&root).unwrap();
            fs::write(
                root.join("Cargo.lock"),
                "[[package]]\nname='demo'\nversion='1.0.0'\n",
            )
            .unwrap();
            for version in [5, 6] {
                let input = format!(
                    "version={version}\ncargo-lock-hash='x'\n#{}",
                    "x".repeat(2000)
                );
                assert_eq!(
                    LockReview::check(None, &root, &input).unwrap_err(),
                    format!(
                        "{} bytes, bound 1600 bytes. entry header has {} bytes, limit 1024. Largest contributors: header {} B. Legacy lock version {version}, run bloomery sync",
                        input.len(),
                        input.len(),
                        input.len()
                    )
                );
            }
            fs::remove_dir_all(root).unwrap();
        }
    }
}

pub mod push {
    use crate::client::ClientOutcome;
    use bloomery_check_catalog::catalog::NixBackend;
    use bloomery_check_support::{client::PushBudget, interrupt::CancellationToken, model::Notice};
    use bloomery_config_model::config::{self, CacheConfig, CachePaths};
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;

    const PUSH_TIMEOUT: Duration = Duration::from_secs(120);
    const ARG_BATCH: usize = 128;
    /// Cache clients accept at most 1024 store paths per push invocation.
    const STDIN_BATCH: usize = 1024;

    pub const WORKER_ARG: &str = "--internal-cache-push";

    pub fn after_check(
        root: &Path,
        directory: &Path,
        roots: &[String],
        cancel: CancellationToken,
    ) -> Option<Notice> {
        if cancel.is_canceled() || roots.is_empty() {
            return None;
        }
        let setting = std::env::var("BLOOMERY_PUSH").ok();
        if setting.as_deref() == Some("0") {
            return None;
        }
        let project = match config::load(root) {
            Ok(config) => config.cache,
            Err(error) if setting.is_some() => return Some(notice(Err(error.message))),
            Err(_) => return None,
        };
        let config = match resolve(project, setting.as_deref()) {
            Ok(config) => config,
            Err(error) => return Some(notice(Err(error))),
        };
        config.push.as_ref()?;
        let logs = directory.join("logs");
        let result = std::env::current_exe()
            .and_then(|exe| {
                spawn(
                    Command::new(exe).arg(WORKER_ARG),
                    root,
                    &logs,
                    &config,
                    roots,
                )
            })
            .map(|child| {
                let id = child.id();
                // Embedded callers can outlive the worker. Reap it without joining.
                let _ = std::thread::Builder::new().spawn(move || {
                    let mut child = child;
                    let _ = child.wait();
                });
                format!(
                    "started (pid {id}), log {}",
                    logs.join("cache-push.log").display()
                )
            })
            .map_err(|e| format!("could not start worker: {e}"));
        Some(notice(result))
    }

    fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path)
    }

    fn spawn(
        command: &mut Command,
        root: &Path,
        logs: &Path,
        config: &CacheConfig,
        roots: &[String],
    ) -> std::io::Result<std::process::Child> {
        use std::io::{Seek, Write};
        use std::os::unix::process::CommandExt;
        // Roots can exceed ARG_MAX. Unlink before writing any client arguments.
        let path = logs.join("cache-push.input");
        let mut input = private_file(&path)?;
        std::fs::remove_file(path)?;
        input.write_all(&serde_json::to_vec(&(config, roots))?)?;
        input.rewind()?;
        let log = private_file(&logs.join("cache-push.log"))?;
        command
            .current_dir(root)
            .process_group(0)
            .stdin(input)
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .spawn()
    }

    pub fn run_worker() -> std::process::ExitCode {
        use bloomery_check_catalog::catalog::NixCli;
        use bloomery_check_support::interrupt::InterruptFlag;
        let cancel = CancellationToken::new(InterruptFlag::install());
        let result = deliver(
            Path::new("."),
            &NixCli::default(),
            std::io::stdin().lock(),
            cancel,
        );
        eprintln!("{}", result.message);
        if result.code == "CachePushFailed" {
            std::process::ExitCode::FAILURE
        } else {
            std::process::ExitCode::SUCCESS
        }
    }

    pub fn deliver(
        root: &Path,
        backend: &dyn NixBackend,
        input: impl std::io::Read,
        cancel: CancellationToken,
    ) -> Notice {
        let budget = PushBudget::new(PUSH_TIMEOUT, cancel);
        let Ok((config, roots)) = serde_json::from_reader::<_, (CacheConfig, Vec<String>)>(input)
        else {
            return notice(Err("invalid worker input".into()));
        };
        let Some(argv) = config.push else {
            return notice(Err("missing cache client".into()));
        };
        notice(
            backend
                .local_check_outputs(root, &roots, &budget)
                .and_then(|outputs| {
                    upload(
                        root,
                        &argv,
                        config.paths,
                        &outputs.into_iter().collect::<Vec<_>>(),
                        &budget,
                    )
                }),
        )
    }

    fn resolve(mut project: CacheConfig, setting: Option<&str>) -> Result<CacheConfig, String> {
        match setting {
            None => (),
            Some("0") => project.push = None,
            Some(value) => {
                project.push = Some(serde_json::from_str(value).map_err(|_| {
                    "expected BLOOMERY_PUSH=0 or a JSON array of strings".to_owned()
                })?)
            }
        }
        project.validate().map_err(|error| error.message)?;
        Ok(project)
    }

    fn notice(result: Result<String, String>) -> Notice {
        let (code, message) = match result {
            Ok(info) => ("CachePush", format!("cache push {info}")),
            Err(reason) => (
                "CachePushFailed",
                format!("warning: cache push failed: {reason}"),
            ),
        };
        Notice {
            code: code.into(),
            message: message
                .chars()
                .take(480)
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect(),
        }
    }

    pub fn upload(
        root: &Path,
        argv: &[String],
        mode: CachePaths,
        paths: &[String],
        budget: &PushBudget,
    ) -> Result<String, String> {
        if argv.is_empty() {
            return Err("missing cache client".into());
        }
        if paths.is_empty() {
            return Ok("skipped (no local outputs)".into());
        }

        let size = match mode {
            CachePaths::Args => ARG_BATCH,
            CachePaths::Stdin => STDIN_BATCH,
        };
        let mut failure: Option<String> = None;
        let mut failed_batches = 0;
        for batch in paths.chunks(size) {
            let mut command = Command::new(&argv[0]);
            command.current_dir(root).args(&argv[1..]);
            let input = match mode {
                CachePaths::Args => {
                    command.args(batch);
                    None
                }
                CachePaths::Stdin => Some(batch.join("\n") + "\n"),
            };
            // Keep delivering the remaining batches after a client failure so one
            // rejection does not strand later paths; report a single warning.
            match crate::client::run_client(&mut command, input, budget)? {
                ClientOutcome::Missing => return Ok(format!("skipped ({} not found)", argv[0])),
                ClientOutcome::Failed(reason) => {
                    failure.get_or_insert(reason);
                    failed_batches += 1;
                }
                ClientOutcome::Succeeded => {}
            }
        }
        match failure {
            Some(reason) if failed_batches > 1 => Err(format!(
                "{reason}; {} further batches failed",
                failed_batches - 1
            )),
            Some(reason) => Err(reason),
            None => Ok(format!("succeeded ({} paths)", paths.len())),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn parse(body: &str) -> Result<CacheConfig, bloomery_config_model::Diagnostic> {
            config::parse_contents(
                &format!("version = 4\n[cache]\n{body}"),
                Path::new("config.toml"),
            )
            .map(|loaded| loaded.config.cache)
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-001"))]
        fn config_requires_literal_argv_and_known_delivery_mode() {
            assert!(parse("").unwrap().push.is_none());
            let cfg = parse(r#"push = ["client", "two words"]"#).unwrap();
            assert_eq!(cfg.paths, CachePaths::Stdin);
            assert_eq!(cfg.push.unwrap(), ["client", "two words"]);
            for invalid in [
                "push = []",
                "push = ['']",
                "push = 'client'",
                "paths = 'file'",
            ] {
                assert!(parse(invalid).is_err());
            }
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-002"))]
        fn override_replaces_argv_or_disables_without_shell_parsing() {
            let project = parse("push = ['client']\npaths = 'args'").unwrap();
            assert!(resolve(project.clone(), Some("0")).unwrap().push.is_none());
            assert!(resolve(project.clone(), Some("[]")).is_err());
            let user = resolve(project, Some(r#"["other","$literal"]"#)).unwrap();
            assert_eq!(user.paths, CachePaths::Args);
            assert_eq!(user.push.unwrap(), ["other", "$literal"]);
        }

        use bloomery_check_support::interrupt::InterruptFlag;
        use std::fs;
        use std::path::PathBuf;

        #[derive(Clone, Copy)]
        enum FakeFailure {
            /// Fail only the numbered invocation.
            Batch(usize),
            /// Fail every invocation.
            All,
        }

        // Execute the installed interpreter directly. A concurrent fork can
        // briefly hold a freshly written script open and make exec fail with ETXTBSY.
        fn fake_push(name: &str, failure: Option<FakeFailure>) -> (PathBuf, Vec<String>) {
            let dir =
                std::env::temp_dir().join(format!("push-batch-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let fail = match failure {
                Some(FakeFailure::Batch(index)) => index.to_string(),
                Some(FakeFailure::All) => "all".to_owned(),
                None => "none".to_owned(),
            };
            let script = r#"
n=$(( $(cat count 2>/dev/null || echo 0) + 1 ))
echo "$n" > count
cat > "batch-$n"
if [ "$1" = all ] || [ "$1" = "$n" ]; then
    printf '%s' 'boom' >&2
    exit 3
fi
"#;
            (
                dir,
                vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    script.into(),
                    "client".into(),
                    fail,
                ],
            )
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-012"))]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-013"))]
        fn detached_worker_has_private_input_and_log() {
            use std::os::unix::fs::PermissionsExt;
            let (dir, _) = fake_push("worker", None);
            let config = parse("push = ['client', 'two words']\npaths = 'args'").unwrap();
            let roots = paths(10000);
            let mut worker = Command::new("/bin/sh");
            worker.args([
                "-c",
                "cat > received && echo ready >&2 && read reply < gate",
            ]);
            assert!(
                Command::new("mkfifo")
                    .arg(dir.join("gate"))
                    .status()
                    .unwrap()
                    .success()
            );
            use std::io::Write;
            let mut gate = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(dir.join("gate"))
                .unwrap();
            let mut child = spawn(&mut worker, &dir, &dir, &config, &roots).unwrap();
            assert!(child.try_wait().unwrap().is_none());
            assert!(!dir.join("cache-push.input").exists());
            writeln!(gate, "done").unwrap();
            assert!(child.wait().unwrap().success());
            let log = dir.join("cache-push.log");
            assert_eq!(fs::read_to_string(&log).unwrap(), "ready\n");
            assert_eq!(log.metadata().unwrap().permissions().mode() & 0o077, 0);
            let data = fs::read(dir.join("received")).unwrap();
            let (actual, received): (CacheConfig, Vec<String>) =
                serde_json::from_slice(&data).unwrap();
            assert_eq!(actual.push, config.push);
            assert_eq!(actual.paths, config.paths);
            assert_eq!(received, roots);
            fs::remove_dir_all(dir).unwrap();
        }

        fn budget() -> PushBudget {
            PushBudget::new(
                Duration::from_secs(60),
                CancellationToken::new(InterruptFlag::new()),
            )
        }

        fn paths(count: usize) -> Vec<String> {
            (0..count)
                .map(|index| format!("/nix/store/payload-{index}"))
                .collect()
        }

        fn invocations(dir: &Path) -> usize {
            match fs::read_to_string(dir.join("count")) {
                Ok(text) => text.trim().parse().unwrap(),
                Err(_) => 0,
            }
        }

        fn batch_lines(dir: &Path, index: usize) -> Vec<String> {
            fs::read_to_string(dir.join(format!("batch-{index}")))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-010"))]
        fn empty_selection_skips_the_client_and_reports_a_skip() {
            let (dir, client) = fake_push("empty", None);
            let result = upload(Path::new(&dir), &client, CachePaths::Stdin, &[], &budget());
            assert_eq!(result, Ok("skipped (no local outputs)".to_owned()));
            assert_eq!(invocations(&dir), 0);
            assert_eq!(
                notice(result),
                Notice {
                    code: "CachePush".into(),
                    message: "cache push skipped (no local outputs)".into(),
                }
            );
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-009"))]
        fn exactly_1024_paths_reach_the_client_in_one_invocation() {
            let (dir, client) = fake_push("one-batch", None);
            let result = upload(
                Path::new(&dir),
                &client,
                CachePaths::Stdin,
                &paths(1024),
                &budget(),
            );
            assert_eq!(result, Ok("succeeded (1024 paths)".to_owned()));
            assert_eq!(invocations(&dir), 1);
            assert_eq!(batch_lines(&dir, 1).len(), 1024);
            assert_eq!(
                notice(result),
                Notice {
                    code: "CachePush".into(),
                    message: "cache push succeeded (1024 paths)".into(),
                }
            );
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-009"))]
        fn one_thousand_twenty_five_paths_split_into_two_batches() {
            let (dir, client) = fake_push("remainder", None);
            let result = upload(
                Path::new(&dir),
                &client,
                CachePaths::Stdin,
                &paths(1025),
                &budget(),
            );
            assert_eq!(result, Ok("succeeded (1025 paths)".to_owned()));
            assert_eq!(invocations(&dir), 2);
            assert_eq!(batch_lines(&dir, 1).len(), 1024);
            assert_eq!(
                batch_lines(&dir, 2),
                vec!["/nix/store/payload-1024".to_owned()]
            );
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-009"))]
        fn three_thousand_paths_deliver_three_sequential_batches() {
            let (dir, client) = fake_push("three-batches", None);
            let result = upload(
                Path::new(&dir),
                &client,
                CachePaths::Stdin,
                &paths(3000),
                &budget(),
            );
            assert_eq!(result, Ok("succeeded (3000 paths)".to_owned()));
            assert_eq!(invocations(&dir), 3);
            let first = batch_lines(&dir, 1);
            let second = batch_lines(&dir, 2);
            let third = batch_lines(&dir, 3);
            assert_eq!((first.len(), second.len(), third.len()), (1024, 1024, 952));
            assert_eq!(first.first().unwrap(), "/nix/store/payload-0");
            assert_eq!(second.first().unwrap(), "/nix/store/payload-1024");
            assert_eq!(third.last().unwrap(), "/nix/store/payload-2999");
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-009"))]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-011"))]
        fn failing_batch_does_not_stop_the_remaining_batches() {
            let (dir, client) = fake_push("failing", Some(FakeFailure::Batch(2)));
            let result = upload(
                Path::new(&dir),
                &client,
                CachePaths::Stdin,
                &paths(2048),
                &budget(),
            );
            assert_eq!(result, Err("exit status: 3 boom".to_owned()));
            assert_eq!(invocations(&dir), 2);
            assert_eq!(batch_lines(&dir, 2).len(), 1024);
            assert_eq!(
                notice(result),
                Notice {
                    code: "CachePushFailed".into(),
                    message: "warning: cache push failed: exit status: 3 boom".into(),
                }
            );
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-011"))]
        fn repeated_batch_failures_report_one_warning() {
            let (dir, client) = fake_push("all-failing", Some(FakeFailure::All));
            let result = upload(
                Path::new(&dir),
                &client,
                CachePaths::Stdin,
                &paths(3000),
                &budget(),
            );
            assert_eq!(
                result,
                Err("exit status: 3 boom; 2 further batches failed".to_owned())
            );
            assert_eq!(invocations(&dir), 3);
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

mod client {
    use bloomery_check_support::client::PushBudget;
    use std::io::{self, Read, Write};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::time::Duration;
    const STDERR_LIMIT: u64 = 320;
    /// Outcome of delivering one batch to the cache client.
    pub enum ClientOutcome {
        /// The requested executable is absent.
        Missing,
        /// The client ran and exited successfully.
        Succeeded,
        /// The client ran but failed, with its status and bounded stderr excerpt.
        Failed(String),
    }

    // Spawn and budget errors abort the upload; a client failure becomes
    // `ClientOutcome::Failed` so the caller can keep delivering later batches.
    pub fn run_client(
        command: &mut Command,
        input: Option<String>,
        budget: &PushBudget,
    ) -> Result<ClientOutcome, String> {
        budget.check()?;
        command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        match command.spawn() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ClientOutcome::Missing),
            Err(e) => Err(e.to_string()),
            Ok(child) => supervise(child, input, budget),
        }
    }

    // Drain concurrently even when the client fills stderr before reading stdin.
    // A descendant holding either pipe open must not extend the deadline.
    fn supervise(
        mut child: Child,
        input: Option<String>,
        budget: &PushBudget,
    ) -> Result<ClientOutcome, String> {
        let writer =
            child.stdin.take().zip(input).map(|(mut stdin, data)| {
                std::thread::spawn(move || stdin.write_all(data.as_bytes()))
            });
        let mut stderr = child.stderr.take().expect("piped stderr");
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.by_ref().take(STDERR_LIMIT).read_to_end(&mut bytes);
            let _ = io::copy(&mut stderr, &mut io::sink());
            let text = String::from_utf8_lossy(&bytes);
            text[..text.floor_char_boundary(bytes.len().min(text.len()))].to_owned()
        });
        let status = wait(&mut child, budget, || {
            reader.is_finished() && writer.as_ref().is_none_or(|w| w.is_finished())
        })
        .inspect_err(|_| terminate(&mut child))?;
        if !status.success() {
            return Ok(ClientOutcome::Failed(format!(
                "{status} {}",
                reader.join().unwrap()
            )));
        }
        if let Some(writer) = writer {
            writer.join().unwrap().map_err(|e| e.to_string())?;
        }
        Ok(ClientOutcome::Succeeded)
    }

    // Keep the leader unreaped until both pipes close so its group ID cannot be reused.
    fn wait(
        child: &mut Child,
        budget: &PushBudget,
        pipes_closed: impl Fn() -> bool,
    ) -> Result<ExitStatus, String> {
        loop {
            budget.check()?;
            if pipes_closed()
                && let Some(status) = child.try_wait().map_err(|error| error.to_string())?
            {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn terminate(child: &mut Child) {
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            // SAFETY: the unreaped child leads its own process group.
            unsafe {
                kill(-(child.id() as i32), 9);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
