//! Declarative directional layer-boundary checks over `bloomery.lock`.

use crate::{WorkspaceGraph, load_lock};
use bloomery_model::Diagnostic;
use bloomery_model::layers::{LayerRule, LayersConfig};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

pub const LAYERS_ID: &str = "static:layer-boundaries";

/// Evaluate `static:layer-boundaries` against `bloomery.lock`.
pub fn check_layer_boundaries(root: &Path, config: &LayersConfig) -> Result<(), Vec<Diagnostic>> {
    if config.deny.is_empty() {
        return Ok(());
    }
    let lock = load_lock(root).map_err(|d| vec![d])?;
    let graph = WorkspaceGraph::from_lock(&lock, true);
    let lock_path = root.join("bloomery.lock");
    evaluate_layer_boundaries(&graph, config, &lock_path)
}

pub fn evaluate_layer_boundaries(
    graph: &WorkspaceGraph,
    config: &LayersConfig,
    lock_path: &Path,
) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    for rule in &config.deny {
        diagnostics.extend(check_rule(graph, rule, lock_path));
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

fn check_rule(graph: &WorkspaceGraph, rule: &LayerRule, lock_path: &Path) -> Vec<Diagnostic> {
    let from_crates = graph.select_members(&rule.from);
    let to_crates = graph.select_members(&rule.to);
    let kinds: BTreeSet<&str> = rule.kinds.iter().map(String::as_str).collect();
    let mut diagnostics = Vec::new();

    for from in &from_crates {
        for to in &to_crates {
            if from == to {
                continue;
            }
            if let Some(path) = find_violation_path(graph, from, to, &kinds, rule.transitive) {
                let mut diag = Diagnostic::new(
                    "LayerBoundaryViolation",
                    format!(
                        "forbidden dependency from '{from}' to '{to}': {}",
                        path.join(" -> ")
                    ),
                )
                .at(lock_path.to_path_buf(), None);
                if let Some(message) = &rule.message {
                    diag = diag.note(message.clone());
                }
                diagnostics.push(diag);
            }
        }
    }
    diagnostics
}

fn find_violation_path(
    graph: &WorkspaceGraph,
    from: &str,
    to: &str,
    kinds: &BTreeSet<&str>,
    transitive: bool,
) -> Option<Vec<String>> {
    if !transitive {
        let edge_kinds = graph.forward.get(from)?.get(to)?;
        return edge_kinds
            .iter()
            .any(|k| kinds.contains(k.as_str()))
            .then(|| vec![from.to_owned(), to.to_owned()]);
    }
    let mut visited = BTreeSet::from([from.to_owned()]);
    let mut parent = BTreeMap::new();
    let mut queue = VecDeque::from([from.to_owned()]);
    while let Some(current) = queue.pop_front() {
        for (dep, edge_kinds) in graph.forward.get(&current).into_iter().flatten() {
            if !edge_kinds.iter().any(|k| kinds.contains(k.as_str())) {
                continue;
            }
            if !visited.insert(dep.clone()) {
                continue;
            }
            parent.insert(dep.clone(), current.clone());
            if dep == to {
                return Some(crate::reconstruct_path(from, to, &parent));
            }
            queue.push_back(dep.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloomery_lockfile::{BloomeryDependencyEdge, BloomeryLock, BloomeryPackage, LOCK_VERSION};

    fn make_pkg(edges: Vec<(&str, &str)>) -> BloomeryPackage {
        BloomeryPackage {
            git_subdir: None,
            lib_path: None,
            crate_types: vec!["lib".to_owned()],
            build_script: None,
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

    fn sample_graph() -> WorkspaceGraph {
        let mut manifest_hashes = BTreeMap::new();
        for name in ["identity-web", "helper", "ui-pages", "dev-bridge"] {
            manifest_hashes.insert(name.to_owned(), "0".repeat(64));
        }
        let mut packages = BTreeMap::new();
        packages.insert("ui-pages-0.1.0".to_owned(), make_pkg(vec![]));
        packages.insert(
            "helper-0.1.0".to_owned(),
            make_pkg(vec![("ui-pages-0.1.0", "normal")]),
        );
        packages.insert(
            "identity-web-0.1.0".to_owned(),
            make_pkg(vec![("helper-0.1.0", "normal")]),
        );
        packages.insert(
            "dev-bridge-0.1.0".to_owned(),
            make_pkg(vec![("ui-pages-0.1.0", "dev")]),
        );
        let lock = BloomeryLock {
            version: LOCK_VERSION,
            cargo_lock_hash: "0".repeat(64),
            manifest_hashes,
            packages,
            contexts: BTreeMap::new(),
        };
        WorkspaceGraph::from_lock(&lock, true)
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-002"))]
    fn transitive_rule_catches_indirect_path_with_message() {
        let graph = sample_graph();
        let config = LayersConfig {
            enabled: true,
            deny: vec![LayerRule {
                from: vec!["identity-*".to_owned()],
                to: vec!["ui-pages".to_owned()],
                kinds: vec!["normal".to_owned(), "build".to_owned()],
                transitive: true,
                message: Some("move the contract trait to a lower crate".to_owned()),
            }],
        };
        let err =
            evaluate_layer_boundaries(&graph, &config, Path::new("bloomery.lock")).unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].code, "LayerBoundaryViolation");
        assert!(
            err[0]
                .message
                .contains("identity-web -> helper -> ui-pages")
        );
        assert!(err[0].notes.iter().any(|n| n.contains("contract trait")));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-003"))]
    fn direct_only_rule_allows_indirect_path() {
        let graph = sample_graph();
        let config = LayersConfig {
            enabled: true,
            deny: vec![LayerRule {
                from: vec!["identity-web".to_owned()],
                to: vec!["ui-pages".to_owned()],
                kinds: vec!["normal".to_owned(), "build".to_owned()],
                transitive: false,
                message: None,
            }],
        };
        assert!(evaluate_layer_boundaries(&graph, &config, Path::new("bloomery.lock")).is_ok());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-004"))]
    fn dev_edges_are_ignored_unless_listed_in_kinds() {
        let graph = sample_graph();
        let config = LayersConfig {
            enabled: true,
            deny: vec![LayerRule {
                from: vec!["dev-bridge".to_owned()],
                to: vec!["ui-pages".to_owned()],
                kinds: vec!["normal".to_owned(), "build".to_owned()],
                transitive: true,
                message: None,
            }],
        };
        assert!(evaluate_layer_boundaries(&graph, &config, Path::new("bloomery.lock")).is_ok());

        let with_dev = LayersConfig {
            enabled: true,
            deny: vec![LayerRule {
                kinds: vec!["dev".to_owned()],
                ..config.deny[0].clone()
            }],
        };
        assert!(evaluate_layer_boundaries(&graph, &with_dev, Path::new("bloomery.lock")).is_err());
    }
}
