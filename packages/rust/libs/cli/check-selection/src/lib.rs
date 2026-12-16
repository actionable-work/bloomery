pub mod cutoff;
pub mod selection;
pub mod generated {
    use bloomery_check_catalog::catalog::SystemCatalog;
    use bloomery_check_storage::decisions;
    use bloomery_check_support::model::{CheckRecord, FailureDraft, Notice, Outcome};
    use bloomery_lockfile::{LOCK_VERSION, decode, serialize_candidate};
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

        pub fn audit(&self, root: &Path, revision: Option<&str>) -> Audit {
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
                    "bloomery.lock" => check_lock(root, &text),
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

    fn check_lock(root: &Path, text: &str) -> Result<(), String> {
        let cargo: Value = toml::from_str(
            &fs::read_to_string(root.join("Cargo.lock")).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let packages = cargo["package"]
            .as_array()
            .ok_or("missing Cargo packages")?;
        let mut local = BTreeSet::new();
        let mut local_ids = BTreeSet::new();
        let mut limits = BTreeMap::new();
        let lock = decode(text)?;
        let variants = bloomery_lockfile::package_variants(&lock);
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
        bound += 64 * bloomery_lockfile::distinct_selection_indexes(&lock, &variants);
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
            if lock.version == LOCK_VERSION && serialize_candidate(&lock)? != text.as_bytes() {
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
                assert_eq!(
                    check_lock(&root, std::str::from_utf8(&canonical).unwrap()),
                    Ok(())
                );
            }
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
                    check_lock(&root, &input).unwrap_err(),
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
