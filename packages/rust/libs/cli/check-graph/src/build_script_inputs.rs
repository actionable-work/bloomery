//! `build.rs` dependency input hygiene checks over `bloomery.lock`.

use crate::{WorkspaceLock, matches_any};
use bloomery_lockfile::ResolvedLock;
use bloomery_policy_model::Diagnostic;
use bloomery_policy_model::build_script_inputs::BuildScriptInputsConfig;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

pub const BUILD_SCRIPT_INPUTS_ID: &str = "static:build-script-inputs";

/// Strip the trailing `-<version>` suffix from a `bloomery.lock` package key.
fn package_name(pkg_key: &str) -> &str {
    for (idx, ch) in pkg_key.char_indices().rev() {
        if ch == '-'
            && pkg_key[idx + 1..]
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_digit())
        {
            return &pkg_key[..idx];
        }
    }
    pkg_key
}

/// Evaluate `static:build-script-inputs` against `bloomery.lock`.
pub fn check_build_script_inputs(
    root: &Path,
    config: &BuildScriptInputsConfig,
) -> Result<(), Vec<Diagnostic>> {
    check(&WorkspaceLock::new(root), config)
}

pub(super) fn check(
    input: &WorkspaceLock<'_>,
    config: &BuildScriptInputsConfig,
) -> Result<(), Vec<Diagnostic>> {
    if config.deny.is_empty() && config.allow.is_empty() {
        return Ok(());
    }
    let lock_path = input.root().join("bloomery.lock");
    evaluate_build_script_inputs(crate::load_lock(input)?, config, &lock_path)
}

pub fn evaluate_build_script_inputs<R>(
    lock: &ResolvedLock<R>,
    config: &BuildScriptInputsConfig,
    lock_path: &Path,
) -> Result<(), Vec<Diagnostic>> {
    let members: BTreeSet<&str> = lock.manifest_hashes.keys().map(String::as_str).collect();
    let mut diagnostics = Vec::new();

    for (pkg_key, pkg) in &lock.packages {
        let name = package_name(pkg_key);
        if !members.contains(name) || pkg.build_script.is_none() {
            continue;
        }
        let build_deps: Vec<&str> = pkg
            .dependency_edges
            .iter()
            .filter(|e| e.kind == "build")
            .map(|e| e.package.as_str())
            .collect();
        if let Some(allowed) = config.allow.get(name) {
            diagnostics.extend(check_allow(name, &build_deps, allowed, lock_path));
        }
        if !config.deny.is_empty() {
            diagnostics.extend(check_deny(lock, name, &build_deps, &config.deny, lock_path));
        }
    }

    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

fn check_allow(
    crate_name: &str,
    build_deps: &[&str],
    allowed: &[String],
    lock_path: &Path,
) -> Vec<Diagnostic> {
    build_deps
        .iter()
        .filter_map(|dep_key| {
            let dep = package_name(dep_key);
            (!matches_any(dep, allowed)).then(|| {
                Diagnostic::new(
                    "BuildScriptInputViolation",
                    format!(
                        "crate '{crate_name}' build.rs depends on '{dep}', which is not in checks.buildScriptInputs.allow.{crate_name}"
                    ),
                )
                .at(lock_path.to_path_buf(), None)
            })
        })
        .collect()
}

fn check_deny<R>(
    lock: &ResolvedLock<R>,
    crate_name: &str,
    build_deps: &[&str],
    deny: &[String],
    lock_path: &Path,
) -> Vec<Diagnostic> {
    let mut visited = BTreeSet::new();
    let mut parent = BTreeMap::new();
    let mut queue = VecDeque::new();
    for dep_key in build_deps {
        if visited.insert((*dep_key).to_owned()) {
            parent.insert((*dep_key).to_owned(), crate_name.to_owned());
            queue.push_back((*dep_key).to_owned());
        }
    }
    let mut diagnostics = Vec::new();
    while let Some(current) = queue.pop_front() {
        let cur_name = package_name(&current);
        if matches_any(cur_name, deny) {
            let path = crate::reconstruct_path(crate_name, &current, &parent);
            diagnostics.push(
                Diagnostic::new(
                    "BuildScriptInputViolation",
                    format!(
                        "crate '{crate_name}' build.rs depends on denied input '{cur_name}': {}",
                        path.join(" -> ")
                    ),
                )
                .at(lock_path.to_path_buf(), None),
            );
            continue;
        }
        let Some(pkg) = lock.packages.get(&current) else {
            continue;
        };
        for edge in &pkg.dependency_edges {
            if edge.kind == "dev" {
                continue;
            }
            if visited.insert(edge.package.clone()) {
                parent.insert(edge.package.clone(), current.clone());
                queue.push_back(edge.package.clone());
            }
        }
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloomery_lockfile::{BloomeryDependencyEdge, BloomeryLock, BloomeryPackage, LOCK_VERSION};

    fn make_pkg(build_script: Option<&str>, edges: Vec<(&str, &str)>) -> BloomeryPackage {
        BloomeryPackage {
            git_subdir: None,
            lib_path: None,
            crate_types: vec!["lib".to_owned()],
            build_script: build_script.map(str::to_owned),
            links: None,
            lib_name: None,
            features: Vec::new(),
            dependencies: edges.iter().map(|(p, _)| (*p).to_owned()).collect(),
            dependency_edges: edges
                .into_iter()
                .map(|(p, kind)| BloomeryDependencyEdge {
                    package: p.to_owned(),
                    extern_name: p.to_owned(),
                    kind: kind.to_owned(),
                    target: None,
                })
                .collect(),
            proc_macro: false,
            edition: "2024".to_owned(),
            license: None,
            yanked: None,
            published: None,
            license_file: None,
        }
    }

    fn sample_lock() -> BloomeryLock {
        let manifest_hashes = BTreeMap::from([("ui-pages".to_owned(), "0".repeat(64))]);
        let packages = BTreeMap::from([
            (
                "ui-pages-0.1.0".to_owned(),
                make_pkg(Some("build.rs"), vec![("bundler-0.1.0", "build")]),
            ),
            (
                "bundler-0.1.0".to_owned(),
                make_pkg(None, vec![("pulldown-cmark-0.12.0", "normal")]),
            ),
            ("pulldown-cmark-0.12.0".to_owned(), make_pkg(None, vec![])),
        ]);
        BloomeryLock {
            version: LOCK_VERSION,
            cargo_lock_hash: "0".repeat(64),
            manifest_hashes,
            packages,
            contexts: BTreeMap::new(),
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-BUILDSCRIPT-002"))]
    fn deny_catches_transitive_build_script_input() {
        let config = BuildScriptInputsConfig {
            enabled: true,
            deny: vec!["pulldown-*".to_owned()],
            allow: BTreeMap::new(),
        };
        let err = evaluate_build_script_inputs(&sample_lock(), &config, Path::new("bloomery.lock"))
            .unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].code, "BuildScriptInputViolation");
        assert!(err[0].message.contains("pulldown-cmark"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-BUILDSCRIPT-003"))]
    fn allowlist_rejects_unlisted_direct_build_dep() {
        let config = BuildScriptInputsConfig {
            enabled: true,
            deny: Vec::new(),
            allow: BTreeMap::from([("ui-pages".to_owned(), vec!["cc".to_owned()])]),
        };
        let err = evaluate_build_script_inputs(&sample_lock(), &config, Path::new("bloomery.lock"))
            .unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].code, "BuildScriptInputViolation");
        assert!(err[0].message.contains("bundler"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-BUILDSCRIPT-004"))]
    fn allowlist_permits_listed_direct_build_dep() {
        let config = BuildScriptInputsConfig {
            enabled: true,
            deny: Vec::new(),
            allow: BTreeMap::from([("ui-pages".to_owned(), vec!["bundler".to_owned()])]),
        };
        assert!(
            evaluate_build_script_inputs(&sample_lock(), &config, Path::new("bloomery.lock"))
                .is_ok()
        );
    }
}
