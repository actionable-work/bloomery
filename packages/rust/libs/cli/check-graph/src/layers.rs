//! Declarative directional layer-boundary checks over `bloomery.lock`.

use crate::{WorkspaceGraph, WorkspaceLock};
use bloomery_policy_model::Diagnostic;
use bloomery_policy_model::layers::{LayerRule, LayersConfig};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

pub const LAYERS_ID: &str = "static:layer-boundaries";

/// Evaluate `static:layer-boundaries` against `bloomery.lock`.
pub fn check_layer_boundaries(root: &Path, config: &LayersConfig) -> Result<(), Vec<Diagnostic>> {
    check(&WorkspaceLock::new(root), config, || Ok(Directories::new()))
}

pub(super) fn check(
    input: &WorkspaceLock<'_>,
    config: &LayersConfig,
    directories: impl FnOnce() -> Result<Directories, String>,
) -> Result<(), Vec<Diagnostic>> {
    if config.deny.is_empty() {
        return Ok(());
    }
    let graph = WorkspaceGraph::from_lock(crate::load_lock(input)?, true);
    let lock_path = input.root().join("bloomery.lock");
    evaluate(&graph, config, &lock_path, directories, |warning| {
        eprintln!("warning: {warning}")
    })
}

pub fn evaluate_layer_boundaries(
    graph: &WorkspaceGraph,
    config: &LayersConfig,
    lock_path: &Path,
) -> Result<(), Vec<Diagnostic>> {
    evaluate(
        graph,
        config,
        lock_path,
        || Ok(Directories::new()),
        |warning| eprintln!("warning: {warning}"),
    )
}

pub type Directories = BTreeMap<String, std::path::PathBuf>;

fn evaluate(
    graph: &WorkspaceGraph,
    config: &LayersConfig,
    lock_path: &Path,
    directories: impl FnOnce() -> Result<Directories, String>,
    mut warn: impl FnMut(String),
) -> Result<(), Vec<Diagnostic>> {
    let needs_paths = config.deny.iter().any(|rule| {
        rule.from
            .iter()
            .chain(&rule.except)
            .chain(&rule.to)
            .any(|s| s.starts_with("path:"))
    });
    let dirs = if needs_paths {
        let dirs = directories().map_err(|_| {
            vec![Diagnostic::new(
                "LayerDirectoryError",
                "unable to discover Cargo workspace directories",
            )]
        })?;
        if graph.members.iter().any(|name| !dirs.contains_key(name)) {
            return Err(vec![Diagnostic::new(
                "LayerDirectoryError",
                "missing workspace directories for locked crates; check workspace membership and run bloomery sync",
            )]);
        }
        dirs
    } else {
        Directories::new()
    };
    let mut diagnostics = Vec::new();
    for (index, rule) in config.deny.iter().enumerate() {
        let mut select = |field: &str, patterns: &[String]| {
            select_members(graph, &dirs, patterns, |position| {
                warn(format!(
                    "checks.layers.deny[{index}].{field}[{position}] matches no workspace crate"
                ));
            })
        };
        let sources = select("from", &rule.from);
        let excluded = select("except", &rule.except);
        let targets = select("to", &rule.to);
        diagnostics.extend(check_rule(
            graph,
            rule,
            index,
            lock_path,
            sources.difference(&excluded),
            &targets,
        ));
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

fn select_members(
    graph: &WorkspaceGraph,
    dirs: &Directories,
    patterns: &[String],
    mut unmatched: impl FnMut(usize),
) -> BTreeSet<String> {
    let mut selected = BTreeSet::new();
    for (position, pattern) in patterns.iter().enumerate() {
        let mut matches = graph
            .members
            .iter()
            .filter(|name| match pattern.strip_prefix("path:") {
                Some(path) => bloomery_glob::path_matches(path, &dirs[*name]),
                None => crate::matches_any(name, std::slice::from_ref(pattern)),
            })
            .peekable();
        if matches.peek().is_none() {
            unmatched(position);
        }
        selected.extend(matches.cloned());
    }
    selected
}

fn check_rule(
    graph: &WorkspaceGraph,
    rule: &LayerRule,
    index: usize,
    lock_path: &Path,
    sources: std::collections::btree_set::Difference<'_, String>,
    targets: &BTreeSet<String>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let kinds = rule.kinds.iter().map(String::as_str).collect();
    for from in sources {
        let parent = predecessors(graph, from, targets, &kinds, rule.transitive);
        // Keep diagnostics in target order, independent of traversal order.
        for &to in parent.keys().filter(|&&to| targets.contains(to)) {
            let path = crate::reconstruct_path(from, to, &parent);
            let mut diag = Diagnostic::new(
                "LayerBoundaryViolation",
                format!(
                    "checks.layers.deny[{index}]: forbidden dependency from '{from}' to '{to}': {}",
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
    diagnostics
}

#[cfg(test)]
thread_local! {
    static SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One breadth-first search produces the first shortest path to every
/// matching target. Borrow crate names and retain only the predecessor links.
fn predecessors<'a>(
    graph: &'a WorkspaceGraph,
    from: &'a str,
    targets: &BTreeSet<String>,
    kinds: &BTreeSet<&str>,
    transitive: bool,
) -> BTreeMap<&'a str, &'a str> {
    let mut parent = BTreeMap::new();
    let mut missing = targets.len() - usize::from(targets.contains(from));
    if missing == 0 {
        return parent;
    }
    #[cfg(test)]
    SEARCHES.set(SEARCHES.get() + 1);
    let mut queue = VecDeque::from([from]);
    while let Some(current) = queue.pop_front() {
        for (dep, edge_kinds) in graph.forward.get(current).into_iter().flatten() {
            if dep == from || !edge_kinds.iter().any(|k| kinds.contains(k.as_str())) {
                continue;
            }
            let std::collections::btree_map::Entry::Vacant(slot) = parent.entry(dep.as_str())
            else {
                continue;
            };
            slot.insert(current);
            if targets.contains(dep) {
                missing -= 1;
                if missing == 0 {
                    return parent;
                }
            }
            if transitive {
                queue.push_back(dep.as_str());
            }
        }
    }
    parent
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
                except: vec![],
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
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-005"))]
    fn one_search_reports_all_targets_in_order_even_with_cycles() {
        let mut graph = sample_graph();
        graph
            .forward
            .get_mut("helper")
            .unwrap()
            .insert("identity-web".into(), BTreeSet::from(["normal".into()]));
        let rule = LayerRule {
            from: vec!["identity-web".into()],
            except: vec![],
            to: vec!["*".into()],
            kinds: vec!["normal".into()],
            transitive: true,
            message: None,
        };
        let before = SEARCHES.get();
        let config = LayersConfig {
            enabled: true,
            deny: vec![rule],
        };
        let errors = evaluate(
            &graph,
            &config,
            Path::new("bloomery.lock"),
            || panic!("unexpected directory lookup"),
            |_| panic!("unexpected warning"),
        )
        .unwrap_err();
        assert_eq!(errors.len(), 2);
        assert!(errors[0].message.ends_with("identity-web -> helper"));
        assert!(
            errors[1]
                .message
                .ends_with("identity-web -> helper -> ui-pages")
        );
        assert_eq!(SEARCHES.get() - before, 1);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-003"))]
    fn direct_only_rule_allows_indirect_path() {
        let graph = sample_graph();
        let config = LayersConfig {
            enabled: true,
            deny: vec![LayerRule {
                from: vec!["identity-web".to_owned()],
                except: vec![],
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
                except: vec![],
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

    fn policy(text: &str) -> LayersConfig {
        LayersConfig::from_raw(Some(&toml::from_str(text).unwrap())).unwrap()
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-006"))]
    fn new_production_crate_is_covered_without_editing_rules() {
        let config = policy(
            "[[checks.layers.deny]]\nfrom=['*']\nexcept=['tools_*','path:*/testing/*']\nto=['path:*/testing/*']",
        );
        let mut graph = sample_graph();
        let mut dirs = Directories::new();
        for name in &graph.members {
            dirs.insert(name.clone(), format!("libs/testing/{name}").into());
        }
        let run = |graph: &WorkspaceGraph, dirs: &Directories| {
            evaluate(
                graph,
                &config,
                Path::new("bloomery.lock"),
                || Ok(dirs.clone()),
                |_| {},
            )
        };
        assert!(run(&graph, &dirs).is_ok());
        for name in ["tools_gen", "new"] {
            graph.members.insert(name.into());
            graph.forward.insert(
                name.into(),
                BTreeMap::from([("helper".into(), BTreeSet::from(["build".into()]))]),
            );
            dirs.insert(name.into(), format!("libs/{name}").into());
        }
        let errors = run(&graph, &dirs).unwrap_err();
        assert_eq!(errors.len(), 2);
        assert_eq!(
            errors[1].message,
            "checks.layers.deny[0]: forbidden dependency from 'new' to 'ui-pages': new -> helper -> ui-pages"
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-007"))]
    fn dead_selectors_warn_individually_without_failing() {
        let config = policy(
            "[[checks.layers.deny]]\nfrom=['*','gone']\nexcept=['*','missing']\nto=['unused','helper']",
        );
        let mut warnings = Vec::new();
        evaluate(
            &sample_graph(),
            &config,
            Path::new("bloomery.lock"),
            || panic!(),
            |w| warnings.push(w),
        )
        .unwrap();
        assert_eq!(
            warnings,
            ["from[1]", "except[1]", "to[0]"]
                .map(|field| format!("checks.layers.deny[0].{field} matches no workspace crate"))
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-008"))]
    fn missing_directories_cannot_hide_a_violation() {
        let config = policy("[[checks.layers.deny]]\nfrom=['path:**']\nto=['helper']");
        let errors =
            evaluate_layer_boundaries(&sample_graph(), &config, Path::new("bloomery.lock"))
                .unwrap_err();
        assert_eq!(errors[0].code, "LayerDirectoryError");
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-006"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-LAYERS-008"))]
    fn exhaustive_three_crate_dags_match_two_hop_model() {
        for edges in 0..64 {
            let kinds = [edges % 4, edges / 4 % 4, edges / 16];
            let mut graph = WorkspaceGraph {
                members: ["a", "b", "c"].map(String::from).into(),
                forward: BTreeMap::new(),
                reverse: BTreeMap::new(),
            };
            for ((source, target), kind) in
                [("a", "b"), ("a", "c"), ("b", "c")].into_iter().zip(kinds)
            {
                if kind != 0 {
                    graph.forward.entry(source.into()).or_default().insert(
                        target.into(),
                        BTreeSet::from([["", "normal", "build", "dev"][kind].into()]),
                    );
                }
            }
            for folders in 0..8 {
                let testing = [1, 2, 4].map(|bit| folders & bit != 0);
                for flags in 0..16 {
                    compare_model(&graph, kinds, testing, flags);
                }
            }
        }
    }

    fn compare_model(graph: &WorkspaceGraph, kinds: [usize; 3], testing: [bool; 3], flags: usize) {
        let names = ["a", "b", "c"];
        let path_source = flags & 1 != 0;
        let except = flags & 2 != 0;
        let transitive = flags & 4 != 0;
        let dev = flags & 8 != 0;
        let rule = LayerRule {
            from: vec![if path_source { "path:src/*" } else { "*" }.into()],
            except: if except { vec!["b".into()] } else { vec![] },
            to: vec!["path:**/testing/*".into()],
            kinds: if dev {
                vec!["dev".into()]
            } else {
                vec!["normal".into(), "build".into()]
            },
            transitive,
            message: None,
        };
        let config = LayersConfig {
            enabled: true,
            deny: vec![rule],
        };
        let dirs = || {
            Ok(names
                .into_iter()
                .zip(testing)
                .map(|(name, test)| {
                    let parent = if test { "libs/testing" } else { "src" };
                    (name.into(), format!("{parent}/{name}").into())
                })
                .collect())
        };
        let errors = evaluate(graph, &config, Path::new("bloomery.lock"), dirs, |_| {})
            .err()
            .unwrap_or_default();
        let actual: Vec<_> = errors
            .iter()
            .map(|d| d.message.rsplit_once(": ").unwrap().1)
            .collect();
        let [ab, ac, bc] = kinds.map(|kind| {
            if dev {
                kind == 3
            } else {
                kind == 1 || kind == 2
            }
        });
        let mut expected = Vec::new();
        if !path_source || !testing[0] {
            if ab && testing[1] {
                expected.push("a -> b");
            }
            if ac && testing[2] {
                expected.push("a -> c");
            } else if transitive && ab && bc && testing[2] {
                expected.push("a -> b -> c");
            }
        }
        if !except && (!path_source || !testing[1]) && bc && testing[2] {
            expected.push("b -> c");
        }
        assert_eq!(actual, expected, "{kinds:?} {testing:?} {flags}");
    }
}
