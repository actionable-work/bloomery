//! Lockfile-based workspace dependency graph and blast-radius ratchet check.

pub mod build_script_inputs;
pub mod layers;

use bloomery_glob::matches as glob_matches;
pub use bloomery_lockfile::WorkspaceLock;
use bloomery_lockfile::{BloomeryDependencyEdge, ResolvedLock, SharedLock};
use bloomery_policy_model::Diagnostic;
use bloomery_policy_model::blast_radius::BlastRadiusConfig;
use bloomery_policy_model::build_script_inputs::BuildScriptInputsConfig;
use bloomery_policy_model::layers::LayersConfig;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

pub const BLAST_RADIUS_SCHEMA_VERSION: u32 = 1;
pub const BLAST_RADIUS_ID: &str = "static:blast-radius";

/// Selected lockfile graph policy checks to execute for one run.
#[derive(Debug, Clone, Default)]
pub struct GraphPolicies {
    pub blast_radius: Option<BlastRadiusConfig>,
    pub layers: Option<LayersConfig>,
    pub build_script_inputs: Option<BuildScriptInputsConfig>,
}

/// Check ID and deferred runner returned for a selected graph policy.
pub type GraphTask<'a> = (
    &'static str,
    Box<dyn FnOnce() -> Result<(), Vec<Diagnostic>> + Send + 'a>,
);

impl GraphPolicies {
    pub fn load(
        raw: Option<&toml::Value>,
        selected: &BTreeSet<String>,
    ) -> Result<Self, Diagnostic> {
        let blast_radius = selected
            .contains(BLAST_RADIUS_ID)
            .then(|| BlastRadiusConfig::from_raw(raw))
            .transpose()?;
        let layers = selected
            .contains(layers::LAYERS_ID)
            .then(|| LayersConfig::from_raw(raw))
            .transpose()?;
        let build_script_inputs = selected
            .contains(build_script_inputs::BUILD_SCRIPT_INPUTS_ID)
            .then(|| BuildScriptInputsConfig::from_raw(raw))
            .transpose()?;
        Ok(Self {
            blast_radius,
            layers,
            build_script_inputs,
        })
    }

    /// Return `(check_id, runner)` tasks for each selected graph policy.
    pub fn tasks<'a>(self, root: &'a Path) -> Vec<GraphTask<'a>> {
        self.tasks_with_lock(WorkspaceLock::new(root))
    }

    /// Share the same input with the full-run lock audit when scheduled.
    pub fn tasks_with_lock<'a>(self, input: WorkspaceLock<'a>) -> Vec<GraphTask<'a>> {
        self.tasks_with_directories(input, || Ok(BTreeMap::new()))
    }

    /// Resolve member directories only when a layer selector uses a path.
    pub fn tasks_with_directories<'a>(
        self,
        input: WorkspaceLock<'a>,
        directories: impl FnOnce() -> Result<layers::Directories, String> + Send + 'a,
    ) -> Vec<GraphTask<'a>> {
        let mut out: Vec<GraphTask<'a>> = Vec::new();
        if let Some(policy) = self.blast_radius {
            let input = input.clone();
            out.push((
                BLAST_RADIUS_ID,
                Box::new(move || blast_radius(&input, &policy)),
            ));
        }
        if let Some(policy) = self.layers {
            let input = input.clone();
            out.push((
                layers::LAYERS_ID,
                Box::new(move || layers::check(&input, &policy, directories)),
            ));
        }
        if let Some(policy) = self.build_script_inputs {
            out.push((
                build_script_inputs::BUILD_SCRIPT_INPUTS_ID,
                Box::new(move || build_script_inputs::check(&input, &policy)),
            ));
        }
        out
    }
}

/// Workspace-internal dependency graph derived from `bloomery.lock`.
#[derive(Debug, Clone)]
pub struct WorkspaceGraph {
    /// All workspace crate names present in `lock.manifest_hashes`.
    pub members: BTreeSet<String>,
    /// Forward edges: `crate -> (dep_crate -> kinds)`.
    pub forward: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    /// Reverse edges: `dep_crate -> consumer_crates`.
    pub reverse: BTreeMap<String, BTreeSet<String>>,
}

impl WorkspaceGraph {
    /// Build a workspace-internal dependency graph from a decoded `bloomery.lock`.
    pub fn from_lock<R>(lock: &ResolvedLock<R>, include_dev: bool) -> Self {
        let members: BTreeSet<String> = lock.manifest_hashes.keys().cloned().collect();
        let pkg_to_member = map_packages_to_members(lock, &members);
        let mut forward: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = members
            .iter()
            .map(|m| (m.clone(), BTreeMap::new()))
            .collect();
        let mut reverse: BTreeMap<String, BTreeSet<String>> = members
            .iter()
            .map(|m| (m.clone(), BTreeSet::new()))
            .collect();

        for (pkg_key, pkg) in &lock.packages {
            let Some(from) = pkg_to_member.get(pkg_key) else {
                continue;
            };
            for edge in &pkg.dependency_edges {
                record_edge(
                    from,
                    edge,
                    &pkg_to_member,
                    include_dev,
                    &mut forward,
                    &mut reverse,
                );
            }
        }
        Self {
            members,
            forward,
            reverse,
        }
    }

    /// Return all workspace crates that transitively depend on `target` (excluding `target` itself).
    pub fn transitive_rdeps(&self, target: &str) -> BTreeSet<String> {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::from([target]);
        while let Some(current) = queue.pop_front() {
            for consumer in self.reverse.get(current).into_iter().flatten() {
                if consumer != target && visited.insert(consumer.clone()) {
                    queue.push_back(consumer.as_str());
                }
            }
        }
        visited
    }

    /// Return the shortest forward dependency path from `from` to `to`, if one exists.
    pub fn shortest_path(&self, from: &str, to: &str) -> Option<Vec<String>> {
        if from == to {
            return Some(vec![from.to_owned()]);
        }
        let mut visited = BTreeSet::from([from.to_owned()]);
        let mut parent = BTreeMap::new();
        let mut queue = VecDeque::from([from.to_owned()]);
        while let Some(current) = queue.pop_front() {
            for dep in self
                .forward
                .get(&current)
                .into_iter()
                .flat_map(|m| m.keys())
            {
                if !visited.insert(dep.clone()) {
                    continue;
                }
                parent.insert(dep.clone(), current.clone());
                if dep == to {
                    return Some(reconstruct_path(from, to, &parent));
                }
                queue.push_back(dep.clone());
            }
        }
        None
    }

    /// Return the member crates selected by `patterns` (all members when `patterns` is empty).
    pub fn select_members(&self, patterns: &[String]) -> Vec<String> {
        if patterns.is_empty() {
            return self.members.iter().cloned().collect();
        }
        self.members
            .iter()
            .filter(|name| matches_any(name, patterns))
            .cloned()
            .collect()
    }
}

fn edge_kind(edge: &BloomeryDependencyEdge) -> &str {
    if edge.kind.is_empty() {
        "normal"
    } else {
        edge.kind.as_str()
    }
}

fn record_edge(
    from: &str,
    edge: &BloomeryDependencyEdge,
    pkg_to_member: &BTreeMap<String, String>,
    include_dev: bool,
    forward: &mut BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    reverse: &mut BTreeMap<String, BTreeSet<String>>,
) {
    let kind = edge_kind(edge);
    if !include_dev && kind == "dev" {
        return;
    }
    let Some(to) = pkg_to_member.get(&edge.package) else {
        return;
    };
    if from == to {
        return;
    }
    forward
        .entry(from.to_owned())
        .or_default()
        .entry(to.clone())
        .or_default()
        .insert(kind.to_owned());
    reverse
        .entry(to.clone())
        .or_default()
        .insert(from.to_owned());
}

pub(crate) fn reconstruct_path<K: Ord + std::borrow::Borrow<str>, V: AsRef<str>>(
    from: &str,
    to: &str,
    parent: &BTreeMap<K, V>,
) -> Vec<String> {
    let mut path = vec![to.to_owned()];
    let mut cursor = to;
    while cursor != from {
        cursor = parent[cursor].as_ref();
        path.push(cursor.to_owned());
    }
    path.reverse();
    path
}

pub(crate) fn matches_any(name: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| {
        pattern == name || (pattern.contains(['*', '?']) && glob_matches(pattern, name))
    })
}

fn is_versioned_member(pkg_key: &str, name: &str) -> bool {
    pkg_key
        .strip_prefix(name)
        .and_then(|s| s.strip_prefix('-'))
        .is_some_and(|rest| rest.bytes().next().is_some_and(|b| b.is_ascii_digit()))
}

/// Map `lock.packages` keys (`"<name>-<version>"`) back to workspace member names.
fn map_packages_to_members<R>(
    lock: &ResolvedLock<R>,
    members: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    // Sort longest names first so `check-command` matches before `check`.
    let mut names: Vec<&String> = members.iter().collect();
    names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    lock.packages
        .keys()
        .filter_map(|pkg_key| {
            let member = names
                .iter()
                .find(|name| is_versioned_member(pkg_key, name))?;
            Some((pkg_key.clone(), (*member).clone()))
        })
        .collect()
}

/// Parsed `.bloomery/blast-radius-summary.toml` baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlastRadiusBaseline {
    pub schema_version: u32,
    pub crates: BTreeMap<String, usize>,
}

impl BlastRadiusBaseline {
    pub fn parse(text: &str) -> Result<Self, String> {
        let value: toml::Value = toml::from_str(text).map_err(|e| e.to_string())?;
        let table = value
            .as_table()
            .ok_or("blast-radius baseline must be a TOML table")?;
        let schema_version = parse_schema_version(table)?;
        let crates = parse_crates_section(table)?;
        Ok(Self {
            schema_version,
            crates,
        })
    }

    pub fn encode(&self) -> String {
        let mut out = format!("schema_version = {}\n", self.schema_version);
        for (name, rdeps) in &self.crates {
            out.push_str(&format!("\n[crates.\"{name}\"]\nrdeps = {rdeps}\n"));
        }
        out.push_str("\n# end\n");
        out
    }
}

fn parse_schema_version(table: &toml::map::Map<String, toml::Value>) -> Result<u32, String> {
    let schema_version = table
        .get("schema_version")
        .and_then(toml::Value::as_integer)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or("blast-radius baseline is missing integer schema_version")?;
    if schema_version != BLAST_RADIUS_SCHEMA_VERSION {
        return Err(format!(
            "unsupported blast-radius baseline schema_version {schema_version}; expected {BLAST_RADIUS_SCHEMA_VERSION}"
        ));
    }
    Ok(schema_version)
}

fn parse_crates_section(
    table: &toml::map::Map<String, toml::Value>,
) -> Result<BTreeMap<String, usize>, String> {
    let mut crates = BTreeMap::new();
    let Some(section) = table.get("crates") else {
        return Ok(crates);
    };
    let section = section
        .as_table()
        .ok_or("blast-radius baseline [crates] must be a table")?;
    for (name, entry) in section {
        let rdeps = entry
            .as_table()
            .and_then(|t| t.get("rdeps"))
            .and_then(toml::Value::as_integer)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| {
                format!("blast-radius baseline crates.{name}.rdeps must be a non-negative integer")
            })?;
        crates.insert(name.clone(), rdeps);
    }
    Ok(crates)
}

fn load_lock<'a>(input: &'a WorkspaceLock<'_>) -> Result<&'a SharedLock, Vec<Diagnostic>> {
    let failure = |message: String| {
        vec![
            Diagnostic::new("BlastRadiusLockError", message)
                .at(input.root().join("bloomery.lock"), None),
        ]
    };
    input
        .read()
        .map_err(|error| failure(format!("unable to read bloomery.lock: {error}")))?
        .model
        .as_ref()
        .map_err(|error| failure(format!("invalid bloomery.lock: {error}")))
}

fn load_baseline(
    graph: &WorkspaceGraph,
    config: &BlastRadiusConfig,
    baseline_path: &Path,
) -> Result<BlastRadiusBaseline, Diagnostic> {
    let text = fs::read_to_string(baseline_path).map_err(|error| {
        let crates = graph
            .select_members(&config.crates)
            .into_iter()
            .map(|name| {
                let count = graph.transitive_rdeps(&name).len();
                (name, count)
            })
            .collect();
        let sample = BlastRadiusBaseline {
            schema_version: BLAST_RADIUS_SCHEMA_VERSION,
            crates,
        };
        Diagnostic::new(
            "BlastRadiusBaselineMissing",
            format!(
                "unable to read {}: {error}. Create it with the current counts:\n{}",
                config.baseline,
                sample.encode()
            ),
        )
        .at(baseline_path.to_path_buf(), None)
    })?;
    BlastRadiusBaseline::parse(&text).map_err(|error| {
        Diagnostic::new(
            "BlastRadiusBaselineInvalid",
            format!("{}: {error}", config.baseline),
        )
        .at(baseline_path.to_path_buf(), None)
    })
}

/// Evaluate `static:blast-radius` against `bloomery.lock` and the committed baseline.
pub fn check_blast_radius(root: &Path, config: &BlastRadiusConfig) -> Result<(), Vec<Diagnostic>> {
    blast_radius(&WorkspaceLock::new(root), config)
}

fn blast_radius(
    input: &WorkspaceLock<'_>,
    config: &BlastRadiusConfig,
) -> Result<(), Vec<Diagnostic>> {
    let graph = WorkspaceGraph::from_lock(load_lock(input)?, config.include_dev_dependencies);
    let baseline_path = input.root().join(&config.baseline);
    let baseline = load_baseline(&graph, config, &baseline_path).map_err(|d| vec![d])?;
    evaluate_blast_radius(&graph, &baseline, config, &baseline_path)
}

pub fn evaluate_blast_radius(
    graph: &WorkspaceGraph,
    baseline: &BlastRadiusBaseline,
    config: &BlastRadiusConfig,
    baseline_path: &Path,
) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    let selected = graph.select_members(&config.crates);
    let selected_set: BTreeSet<&str> = selected.iter().map(String::as_str).collect();

    for name in &selected {
        if let Some(diag) = check_crate_entry(graph, baseline, config, baseline_path, name) {
            diagnostics.push(diag);
        }
    }
    diagnostics.extend(stale_entries(
        graph,
        baseline,
        config,
        baseline_path,
        &selected_set,
    ));

    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

fn check_crate_entry(
    graph: &WorkspaceGraph,
    baseline: &BlastRadiusBaseline,
    config: &BlastRadiusConfig,
    baseline_path: &Path,
    name: &str,
) -> Option<Diagnostic> {
    let rdeps = graph.transitive_rdeps(name);
    let actual = rdeps.len();
    let Some(&recorded) = baseline.crates.get(name) else {
        return Some(
            Diagnostic::new(
                "BlastRadiusUnbaselined",
                format!(
                    "crate '{name}' has {actual} transitive reverse dependencies and no entry in {}; add [crates.\"{name}\"] rdeps = {actual}",
                    config.baseline
                ),
            )
            .at(baseline_path.to_path_buf(), None),
        );
    };
    let allowed = recorded.saturating_add(config.max_regression as usize);
    if actual <= allowed {
        return None;
    }
    let mut diag = Diagnostic::new(
        "BlastRadiusRegression",
        format!(
            "crate '{name}' blast radius grew from {recorded} to {actual} transitive reverse dependencies (max allowed {allowed})"
        ),
    )
    .at(baseline_path.to_path_buf(), None);
    if let Some(example) = rdeps.iter().next()
        && let Some(path) = graph.shortest_path(example, name)
    {
        diag = diag.note(format!("example path: {}", path.join(" -> ")));
    }
    Some(diag.note(format!(
        "update [crates.\"{name}\"] rdeps = {actual} in {} only if the added dependency edge is intentional",
        config.baseline
    )))
}

fn stale_entries(
    graph: &WorkspaceGraph,
    baseline: &BlastRadiusBaseline,
    config: &BlastRadiusConfig,
    baseline_path: &Path,
    selected: &BTreeSet<&str>,
) -> Vec<Diagnostic> {
    baseline
        .crates
        .keys()
        .filter_map(|name| {
            let reason = if !graph.members.contains(name) {
                format!(
                    "baseline {} contains unknown workspace crate '{name}'",
                    config.baseline
                )
            } else if !config.crates.is_empty() && !selected.contains(name.as_str()) {
                format!(
                    "baseline {} contains crate '{name}' outside checks.blastRadius.crates",
                    config.baseline
                )
            } else {
                return None;
            };
            Some(
                Diagnostic::new("BlastRadiusStaleEntry", reason)
                    .at(baseline_path.to_path_buf(), None),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloomery_lockfile::{BloomeryDependencyEdge, BloomeryLock, BloomeryPackage, LOCK_VERSION};

    fn policies() -> GraphPolicies {
        GraphPolicies {
            blast_radius: Some(BlastRadiusConfig::default()),
            layers: Some(LayersConfig {
                enabled: true,
                deny: vec![bloomery_policy_model::layers::LayerRule {
                    from: vec!["a".into()],
                    except: vec![],
                    to: vec!["b".into()],
                    kinds: vec!["normal".into()],
                    transitive: true,
                    message: None,
                }],
            }),
            build_script_inputs: Some(BuildScriptInputsConfig {
                enabled: true,
                deny: vec!["b".into()],
                allow: BTreeMap::new(),
            }),
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-RUN-026"))]
    fn graph_tasks_share_one_lazy_snapshot_and_retry_on_the_next_run() {
        let root = std::env::temp_dir().join(format!("bloomery-graph-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("bloomery.lock");
        let mut tasks = policies().tasks(&root).into_iter();
        let lock = "version=7\ncargo-lock-hash='x'\n";
        fs::write(&path, lock).unwrap();
        let (id, blast) = tasks.next().unwrap();
        assert_eq!(id, BLAST_RADIUS_ID);
        // The missing baseline proves the lock could be decoded.
        assert_eq!(blast().unwrap_err()[0].code, "BlastRadiusBaselineMissing");

        fs::write(&path, "not valid TOML").unwrap();
        let remaining: Vec<_> = tasks.map(|(_, run)| run()).collect();
        let mut retry = policies().tasks(&root).into_iter();
        let first_error = retry.next().unwrap().1().unwrap_err().remove(0);
        fs::write(&path, lock).unwrap();
        let errors: Vec<_> = retry.map(|(_, run)| run()).collect();
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();

        assert_eq!(remaining.len(), 2);
        for result in remaining {
            result.unwrap();
        }
        assert_eq!(first_error.code, "BlastRadiusLockError");
        for result in errors {
            assert_eq!(result.unwrap_err()[0].message, first_error.message);
        }
    }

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

    fn sample_lock() -> BloomeryLock {
        let mut manifest_hashes = BTreeMap::new();
        for name in ["core", "mid", "app", "tests-only"] {
            manifest_hashes.insert(name.to_owned(), "0".repeat(64));
        }
        let mut packages = BTreeMap::new();
        packages.insert("core-0.1.0".to_owned(), make_pkg(vec![]));
        packages.insert(
            "mid-0.1.0".to_owned(),
            make_pkg(vec![("core-0.1.0", "normal")]),
        );
        packages.insert(
            "app-0.1.0".to_owned(),
            make_pkg(vec![("mid-0.1.0", "normal")]),
        );
        packages.insert(
            "tests-only-0.1.0".to_owned(),
            make_pkg(vec![("core-0.1.0", "dev")]),
        );
        BloomeryLock {
            version: LOCK_VERSION,
            cargo_lock_hash: "0".repeat(64),
            manifest_hashes,
            packages,
            contexts: BTreeMap::new(),
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-BLAST-002"))]
    fn transitive_rdeps_excludes_dev_by_default() {
        let lock = sample_lock();
        let prod = WorkspaceGraph::from_lock(&lock, false);
        let core_rdeps: Vec<_> = prod.transitive_rdeps("core").into_iter().collect();
        assert_eq!(core_rdeps, vec!["app", "mid"]);

        let with_dev = WorkspaceGraph::from_lock(&lock, true);
        let core_with_dev: Vec<_> = with_dev.transitive_rdeps("core").into_iter().collect();
        assert_eq!(core_with_dev, vec!["app", "mid", "tests-only"]);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-BLAST-003"))]
    fn regression_fails_with_shortest_path_note() {
        let graph = WorkspaceGraph::from_lock(&sample_lock(), false);
        let baseline = BlastRadiusBaseline {
            schema_version: BLAST_RADIUS_SCHEMA_VERSION,
            crates: BTreeMap::from([
                ("app".to_owned(), 0),
                ("core".to_owned(), 1),
                ("mid".to_owned(), 1),
                ("tests-only".to_owned(), 0),
            ]),
        };
        let config = BlastRadiusConfig {
            enabled: true,
            ..BlastRadiusConfig::default()
        };
        let err = evaluate_blast_radius(&graph, &baseline, &config, Path::new("baseline.toml"))
            .unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].code, "BlastRadiusRegression");
        assert!(
            err[0]
                .notes
                .iter()
                .any(|n| n.contains("app -> mid -> core"))
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-BLAST-004"))]
    fn baseline_round_trips_with_end_marker() {
        let baseline = BlastRadiusBaseline {
            schema_version: BLAST_RADIUS_SCHEMA_VERSION,
            crates: BTreeMap::from([("core".to_owned(), 2), ("mid".to_owned(), 1)]),
        };
        let encoded = baseline.encode();
        assert!(encoded.ends_with("# end\n"));
        assert_eq!(BlastRadiusBaseline::parse(&encoded).unwrap(), baseline);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-BLAST-005"))]
    fn unbaselined_and_stale_entries_are_reported() {
        let graph = WorkspaceGraph::from_lock(&sample_lock(), false);
        let baseline = BlastRadiusBaseline {
            schema_version: BLAST_RADIUS_SCHEMA_VERSION,
            crates: BTreeMap::from([
                ("core".to_owned(), 2),
                ("mid".to_owned(), 1),
                ("removed".to_owned(), 0),
            ]),
        };
        let config = BlastRadiusConfig {
            enabled: true,
            ..BlastRadiusConfig::default()
        };
        let err = evaluate_blast_radius(&graph, &baseline, &config, Path::new("baseline.toml"))
            .unwrap_err();
        let codes: Vec<_> = err.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"BlastRadiusUnbaselined"));
        assert!(codes.contains(&"BlastRadiusStaleEntry"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-BLAST-006"))]
    fn member_names_match_longest_prefix_first() {
        let mut manifest_hashes = BTreeMap::new();
        manifest_hashes.insert("check".to_owned(), "0".repeat(64));
        manifest_hashes.insert("check-command".to_owned(), "0".repeat(64));
        let mut packages = BTreeMap::new();
        packages.insert("check-0.1.0".to_owned(), make_pkg(vec![]));
        packages.insert(
            "check-command-0.1.0".to_owned(),
            make_pkg(vec![("check-0.1.0", "normal")]),
        );
        let lock = BloomeryLock {
            version: LOCK_VERSION,
            cargo_lock_hash: "0".repeat(64),
            manifest_hashes,
            packages,
            contexts: BTreeMap::new(),
        };
        let graph = WorkspaceGraph::from_lock(&lock, false);
        assert_eq!(graph.transitive_rdeps("check").len(), 1);
        assert_eq!(graph.transitive_rdeps("check-command").len(), 0);
    }
}
