use bloomery_check_catalog::catalog::{
    self, BatchOptions, BatchRealization, CheckPlan, NixBackend, PlanRequest, SystemCatalog,
};
use bloomery_check_support::context::CheckError;
use bloomery_check_support::interrupt::CancellationToken;
use bloomery_check_support::model::{Notice, RunSelection, valid_system_name};
use bloomery_check_support::progress::{DerivationEvent, ProgressSink};
use bloomery_cli_types::{CheckArgs, MISSING_FLAKE_CODE, MISSING_FLAKE_MESSAGE, flake_present};
use bloomery_glob::may_match_prefix;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::{sync::mpsc, time::Duration};

pub struct Catalog {
    pub ids: Vec<String>,
    pub systems: Vec<String>,
    pub notices: Vec<Notice>,
    /// Catalogs read for the selected systems, keyed by system.
    pub catalogs: BTreeMap<String, SystemCatalog>,
}

/// Derivation plans for selected Nix checks, keyed by check ID, with their
/// output and direct dependency metadata.
#[derive(Default)]
pub struct PlannedCatalog {
    pub notices: Vec<Notice>,
    pub plans: BTreeMap<String, CheckPlan>,
    pub outputs_by_derivation: BTreeMap<String, Vec<String>>,
    pub dependencies: BTreeMap<String, Vec<String>>,
}

pub fn validate_execution_selection(selected: &[String]) -> Result<(), CheckError> {
    if selected.is_empty() {
        Err(CheckError::usage("execution selection contains no checks"))
    } else {
        Ok(())
    }
}

/// The host system and its catalog, reusing a catalog already read for the
/// selection.
pub fn host_catalog(
    root: &Path,
    backend: &dyn NixBackend,
    catalog: &Catalog,
    cancellation: CancellationToken,
) -> Result<(String, SystemCatalog), CheckError> {
    let system = backend.host_system(root).map_err(CheckError::operational)?;
    let host = match catalog.catalogs.get(&system) {
        Some(host) => host.clone(),
        None => backend
            .catalog(root, &system, cancellation)
            .map_err(CheckError::operational)?,
    };
    Ok((system, host))
}

pub fn prepare_selection(
    args: &CheckArgs,
    catalog: &Catalog,
) -> Result<(BTreeSet<String>, RunSelection), CheckError> {
    let direct = select_ids(&catalog.ids, &args.selectors).map_err(CheckError::usage)?;
    validate_execution_selection(&direct)?;
    let mut selected = direct.into_iter().collect::<BTreeSet<_>>();
    if selected.contains("static:traceability") {
        selected.insert("static:structure".to_owned());
    }
    let selection = RunSelection {
        selectors: args.selectors.clone(),
        systems: catalog.systems.clone(),
        selected_checks: selected.iter().cloned().collect(),
        partial: !args.selectors.is_empty() || !args.systems.is_empty(),
    };
    Ok((selected, selection))
}

pub fn formatted_plan(
    root: &Path,
    catalog: &Catalog,
    selected: &BTreeSet<String>,
    backend: &dyn NixBackend,
) -> Result<PlannedCatalog, String> {
    let refreshed =
        plan_selected(root, catalog, selected, backend).map_err(|error| error.message)?;
    let missing = selected
        .iter()
        .filter(|id| id.starts_with("nix:") && !refreshed.plans.contains_key(*id))
        .cloned()
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!(
            "selected check attributes disappeared after formatting: {}",
            missing.join(", ")
        ));
    }
    Ok(refreshed)
}

pub fn publish_valid_checks<'a>(
    plans: impl IntoIterator<Item = &'a CheckPlan>,
    valid: &BTreeSet<String>,
    sink: &ProgressSink,
) {
    for plan in plans {
        if !plan.outputs.is_empty()
            && plan.outputs.iter().all(|path| valid.contains(path))
            && let Some(drv) = &plan.derivation
        {
            sink.work(DerivationEvent::OutputsValid { drv: drv.clone() });
        }
    }
}

pub fn observe_pending_checks(
    backend: &dyn NixBackend,
    root: &Path,
    plans: &[CheckPlan],
    sink: &ProgressSink,
    stop: mpsc::Receiver<()>,
    cancel: &CancellationToken,
) -> BTreeSet<String> {
    let mut pending = plans
        .iter()
        .flat_map(|plan| plan.outputs.iter().cloned())
        .collect::<BTreeSet<_>>();
    let mut observed = BTreeSet::new();
    let mut interval = Duration::from_millis(250);
    while !pending.is_empty()
        && matches!(
            stop.recv_timeout(interval),
            Err(mpsc::RecvTimeoutError::Timeout)
        )
    {
        interval = (interval * 2).min(Duration::from_secs(2));
        let paths = pending.iter().cloned().collect::<Vec<_>>();
        if let Ok(valid) = backend.poll_outputs(root, &paths, cancel) {
            pending.retain(|path| !valid.contains(path));
            let completed = plans
                .iter()
                .filter(|plan| plan.outputs.iter().any(|p| valid.contains(p)));
            observed.extend(valid.iter().cloned());
            publish_valid_checks(completed, &observed, sink);
        }
    }
    observed
}

pub fn validate_selected_outputs(
    root: &Path,
    nix_checks: &[String],
    plans: &BTreeMap<String, CheckPlan>,
    backend: &dyn NixBackend,
    mut observed: BTreeSet<String>,
    operational_error: &mut Option<String>,
) -> BTreeSet<String> {
    let output_paths = nix_checks
        .iter()
        .filter_map(|id| plans.get(id))
        .flat_map(|plan| plan.outputs.iter().cloned())
        .filter(|path| !observed.contains(path))
        .collect::<Vec<_>>();
    if output_paths.is_empty() {
        return observed;
    }
    match backend.validate_outputs(root, &output_paths) {
        Ok(valid) => observed.extend(valid),
        Err(message) => {
            operational_error.get_or_insert(message);
        }
    }
    observed
}

fn static_check_ids(root: &Path) -> Result<Vec<String>, CheckError> {
    let loaded = bloomery_config_model::config::load_with_raw(root)
        .map_err(|diagnostic| CheckError::operational(diagnostic.message))?;
    let mut checks = Vec::new();
    if loaded.config.spec_management_enabled(root)
        && bloomery_config_model::catalog::effective_value(
            loaded.raw.as_ref(),
            &["checks", "specifications", "enable"],
        )
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        checks.extend([
            "static:structure".to_owned(),
            "static:traceability".to_owned(),
        ]);
    }
    let health = bloomery_policy_model::health::HealthConfig::from_raw(loaded.raw.as_ref())
        .map_err(|diagnostic| CheckError::operational(diagnostic.message))?;
    let has_cargo = loaded
        .config
        .has_root_manifest(root)
        .map_err(CheckError::operational)?;
    if has_cargo && health.enabled {
        checks.push("static:code-health".to_owned());
    }
    if bloomery_config_model::catalog::effective_value(
        loaded.raw.as_ref(),
        &["checks", "tests", "forbidIgnored"],
    )
    .and_then(|v| v.as_bool())
        == Some(true)
    {
        checks.push("static:ignored-tests".to_owned());
    }
    if bloomery_policy_model::slow_tests::SlowTests::from_raw(loaded.raw.as_ref()).enabled {
        checks.push("static:slow-tests".to_owned());
    }
    let clippy =
        bloomery_policy_model::clippy::ClippySuppressionConfig::from_raw(loaded.raw.as_ref())
            .map_err(|diagnostic| CheckError::operational(diagnostic.message))?;
    let unused = bloomery_policy_model::unused_dependencies::UnusedDependencyConfig::from_raw(
        loaded.raw.as_ref(),
    )
    .map_err(|diagnostic| CheckError::operational(diagnostic.message))?;
    let blast_radius =
        bloomery_policy_model::blast_radius::BlastRadiusConfig::from_raw(loaded.raw.as_ref())
            .map_err(|diagnostic| CheckError::operational(diagnostic.message))?;
    let layers = bloomery_policy_model::layers::LayersConfig::from_raw(loaded.raw.as_ref())
        .map_err(|diagnostic| CheckError::operational(diagnostic.message))?;
    let build_scripts =
        bloomery_policy_model::build_script_inputs::BuildScriptInputsConfig::from_raw(
            loaded.raw.as_ref(),
        )
        .map_err(|diagnostic| CheckError::operational(diagnostic.message))?;
    if has_cargo {
        for (enabled, id) in [
            (clippy.enabled, "static:clippy-suppressions"),
            (unused.enabled, "static:unused-dependencies"),
            (blast_radius.enabled, "static:blast-radius"),
            (layers.enabled, "static:layer-boundaries"),
            (build_scripts.enabled, "static:build-script-inputs"),
        ] {
            if enabled {
                checks.push(id.to_owned());
            }
        }
    }
    Ok(checks)
}

pub fn warn_missing_check_controls(root: &Path) {
    let Ok(loaded) = bloomery_config_model::config::load_with_raw(root) else {
        return;
    };
    let Some(raw) = loaded.raw.as_ref() else {
        return;
    };
    for (key, check) in missing_check_controls(raw, loaded.config.spec_management_enabled(root)) {
        tracing::warn!(
            check = %check,
            key = %key,
            "missing check control; run `bloomery config upgrade` to explicitly enable supported checks"
        );
    }
}

pub fn missing_check_controls(
    raw: &toml::Value,
    specifications_available: bool,
) -> Vec<(String, String)> {
    let nix_checks_explicitly_disabled =
        bloomery_config_model::catalog::raw_at(raw, &["checks", "enable"])
            .and_then(toml::Value::as_bool)
            == Some(false);
    let mut controls = vec![
        ("checks.enable", "nix:*"),
        ("checks.packages.enable", "nix:package"),
        ("checks.crates.enable", "nix:crate-check"),
        ("checks.lockFreshness.enable", "nix:lock-validation"),
        (
            "checks.workspaceDependencies.enable",
            "nix:workspace-dependencies",
        ),
        ("checks.noDefaultFeatures.enable", "nix:no-default-features"),
        ("checks.testDuration.enable", "nix:*"),
        ("checks.evalCost.enable", "nix:*"),
        ("checks.slowTests.enable", "static:slow-tests"),
        ("checks.codeHealth.enable", "static:code-health"),
        (
            "checks.clippySuppressions.enable",
            "static:clippy-suppressions",
        ),
        (
            "checks.unusedDependencies.enable",
            "static:unused-dependencies",
        ),
        (
            "checks.unusedDependencies.compiler",
            "nix:unused-dependencies",
        ),
        ("checks.blastRadius.enable", "static:blast-radius"),
        ("checks.layers.enable", "static:layer-boundaries"),
        (
            "checks.buildScriptInputs.enable",
            "static:build-script-inputs",
        ),
    ];
    if specifications_available {
        controls.push(("checks.specifications.enable", "static:structure"));
    }
    controls
        .into_iter()
        .filter(|(key, _)| {
            !(nix_checks_explicitly_disabled
                && *key != "checks.enable"
                && *key != "checks.slowTests.enable"
                && *key != "checks.codeHealth.enable"
                && *key != "checks.clippySuppressions.enable"
                && *key != "checks.unusedDependencies.enable"
                && *key != "checks.blastRadius.enable"
                && *key != "checks.layers.enable"
                && *key != "checks.buildScriptInputs.enable"
                && *key != "checks.specifications.enable")
        })
        .filter(|(key, _)| {
            let path = key.split('.').collect::<Vec<_>>();
            bloomery_config_model::catalog::raw_at(raw, &path).is_none()
        })
        .map(|(key, check)| (key.to_owned(), check.to_owned()))
        .collect()
}

/// Which catalog sources a selection needs before any Nix evaluation.
enum SelectionScope {
    /// Only static checks can match; Nix is not consulted.
    StaticOnly(Vec<String>),
    /// Nix checks may match on these effective systems.
    WithNix {
        static_ids: Vec<String>,
        systems: Vec<String>,
    },
}

fn selection_scope(
    root: &Path,
    selectors: &[String],
    requested_systems: &[String],
    backend: &dyn NixBackend,
) -> Result<SelectionScope, CheckError> {
    if !flake_present(root) {
        return Err(CheckError {
            code: MISSING_FLAKE_CODE,
            message: MISSING_FLAKE_MESSAGE.to_owned(),
        });
    }
    let static_ids = static_check_ids(root)?;
    if requested_systems.is_empty()
        && !selectors.is_empty()
        && selectors
            .iter()
            .all(|selector| !may_match_prefix(selector, "nix:"))
    {
        return Ok(SelectionScope::StaticOnly(static_ids));
    }
    let systems = effective_systems(root, requested_systems, backend)?;
    Ok(SelectionScope::WithNix {
        static_ids,
        systems,
    })
}

/// Select catalog IDs matched by any selector; every selector must match.
///
/// An empty selector list selects the whole catalog.
pub fn select_ids(catalog: &[String], selectors: &[String]) -> Result<Vec<String>, String> {
    if selectors.is_empty() {
        return Ok(catalog.to_vec());
    }

    let mut selected = std::collections::BTreeSet::new();
    for selector in selectors {
        let matches = catalog
            .iter()
            .filter(|id| bloomery_glob::matches(selector, id))
            .collect::<Vec<_>>();
        if matches.is_empty() {
            return Err(format!(
                "check selector '{selector}' matched no available check"
            ));
        }
        selected.extend(matches.into_iter().cloned());
    }
    Ok(selected.into_iter().collect())
}

/// Plan the selected Nix checks with one plan invocation per system that has
/// a selected check.
pub fn plan_selected(
    root: &Path,
    catalog: &Catalog,
    selected: &BTreeSet<String>,
    backend: &dyn NixBackend,
) -> Result<PlannedCatalog, CheckError> {
    let mut planned = PlannedCatalog::default();
    for (system, system_catalog) in &catalog.catalogs {
        let prefix = format!("nix:{system}:");
        let attributes = selected
            .iter()
            .filter_map(|id| id.strip_prefix(&prefix))
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        if attributes.is_empty() {
            continue;
        }
        let request = PlanRequest {
            catalog: system_catalog,
            attributes: &attributes,
        };
        let system_plan = backend
            .plan_checks(root, system, &request)
            .map_err(CheckError::operational)?;
        planned
            .outputs_by_derivation
            .extend(system_plan.outputs_by_derivation);
        planned.dependencies.extend(system_plan.dependencies);
        if system_plan.uncached {
            planned
                .notices
                .push(catalog::uncached_notice(system, "plan"));
        }
        for plan in system_plan.plans {
            planned
                .plans
                .insert(catalog::nix_check_id(system, &plan.attribute), plan);
        }
    }
    Ok(planned)
}

pub fn discover_for_selection(
    root: &Path,
    selectors: &[String],
    requested_systems: &[String],
    backend: &dyn NixBackend,
    cancellation: CancellationToken,
) -> Result<Catalog, CheckError> {
    let (static_ids, systems) = match selection_scope(root, selectors, requested_systems, backend)?
    {
        SelectionScope::StaticOnly(static_ids) => {
            return Ok(Catalog {
                ids: static_ids,
                systems: Vec::new(),
                notices: Vec::new(),
                catalogs: BTreeMap::new(),
            });
        }
        SelectionScope::WithNix {
            static_ids,
            systems,
        } => (static_ids, systems),
    };
    let discovered = catalog::discover_catalog(root, &systems, backend, cancellation)
        .map_err(CheckError::operational)?;
    let mut ids = discovered.ids;
    ids.extend(static_ids);
    ids.sort();
    ids.dedup();
    Ok(Catalog {
        ids,
        systems,
        notices: discovered.notices,
        catalogs: discovered.catalogs,
    })
}

pub fn effective_systems(
    root: &Path,
    requested_systems: &[String],
    backend: &dyn NixBackend,
) -> Result<Vec<String>, CheckError> {
    if requested_systems.is_empty() {
        return backend
            .host_system(root)
            .map(|system| vec![system])
            .map_err(CheckError::operational);
    }
    let systems = requested_systems
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    if let Some(invalid) = systems.iter().find(|system| !valid_system_name(system)) {
        return Err(CheckError::usage(format!(
            "invalid Nix system name '{invalid}'"
        )));
    }
    Ok(systems)
}

/// Observe only selected check outputs while Nix owns dependency scheduling.
/// Polling runs alongside realization and stops as soon as the batch returns.
pub fn realize_observing_checks(
    backend: &dyn NixBackend,
    root: &Path,
    plans: &[CheckPlan],
    options: BatchOptions,
    log_path: &Path,
    cancellation: CancellationToken,
    sink: &ProgressSink,
) -> BatchRealization {
    if options.rebuild {
        // Nix requires valid outputs for --rebuild. Warm missing outputs first,
        // then rerun only checks that were reused or substituted.
        let warm = backend.realize_batch(
            root,
            plans,
            BatchOptions {
                rebuild: false,
                ..options
            },
            log_path,
            cancellation.clone(),
            sink,
        );
        if warm.canceled || warm.operational_error.is_some() || !warm.failures.is_empty() {
            return warm;
        }
        let cached = plans
            .iter()
            .filter(|plan| {
                plan.derivation
                    .as_ref()
                    .is_some_and(|drv| sink.timing(drv).is_none())
            })
            .cloned()
            .collect::<Vec<_>>();
        if cached.is_empty() {
            return warm;
        }
        return backend.realize_batch(root, &cached, options, log_path, cancellation, sink);
    }
    if !sink.is_enabled() {
        return backend.realize_batch(root, plans, options, log_path, cancellation, sink);
    }
    std::thread::scope(|scope| {
        let (stop, receiver) = mpsc::channel();
        let poll = cancellation.child();
        let token = poll.clone();
        let observer = scope
            .spawn(move || observe_pending_checks(backend, root, plans, sink, receiver, &token));
        let batch = backend.realize_batch(root, plans, options, log_path, cancellation, sink);
        poll.cancel();
        drop(stop);
        observer.join().unwrap();
        batch
    })
}

#[cfg(test)]
mod tests {
    use super::select_ids;
    use bloomery_glob::{matches as glob_matches, may_match_prefix};

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-002"))]
    fn exact_selectors_match_one_complete_catalog_id() {
        assert!(glob_matches("static:structure", "static:structure"));
        assert!(!glob_matches("static:struct", "static:structure"));
        assert!(!glob_matches("Static:structure", "static:structure"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-003"))]
    fn globs_are_anchored_case_sensitive_and_support_only_star_and_question() {
        assert!(glob_matches(
            "nix:*:core:?est",
            "nix:x86_64-linux:core:test"
        ));
        assert!(glob_matches("*", "anything"));
        assert!(glob_matches("a?c", "a/c"));
        assert!(!glob_matches("nix:*", "prefix-nix:system:check"));
        assert!(!glob_matches("a[bc]", "ab"));
        assert!(may_match_prefix("nix:*", "nix:"));
        assert!(may_match_prefix("*", "nix:"));
        assert!(!may_match_prefix("static:*", "nix:"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-004"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-005"))]
    fn selectors_form_a_deduplicated_union_and_reject_unmatched_patterns() {
        let catalog = vec![
            "nix:x86_64-linux:core:doc".to_owned(),
            "nix:x86_64-linux:core:test".to_owned(),
            "static:structure".to_owned(),
        ];
        assert_eq!(
            select_ids(
                &catalog,
                &["nix:*:core:*".to_owned(), "nix:*:core:test".to_owned()]
            )
            .expect("matching selection"),
            vec![
                "nix:x86_64-linux:core:doc".to_owned(),
                "nix:x86_64-linux:core:test".to_owned(),
            ]
        );
        assert!(select_ids(&catalog, &["missing:*".to_owned()]).is_err());
    }
}
