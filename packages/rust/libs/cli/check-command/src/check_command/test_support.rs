use super::catalog::{
    BatchRealization, CheckPlan, EvalBaseline, EvalCost, FailureBlock, NixBackend, NixTaskResult,
    PlanError, PlanRequest, PlannedSystem, RecordedCatalog, RecordedFormatter, SystemCatalog,
    nix_log_store_path,
};
use super::command::{CheckArgs, CheckContext, run_at_with};
use super::interrupt::{CancellationToken, InterruptFlag};
use super::progress::{DerivationEvent, ProgressSink};
use bloomery_cli_output::TerminalFacts;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

pub(super) mod subprocess;

static FIXTURE: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct FakeNix {
    pub(super) systems: Mutex<Vec<String>>,
    pub(super) planning_progress: Option<std::sync::Arc<Mutex<Vec<u8>>>>,
    pub(super) fail_profile: bool,
    pub(super) block_profiles: bool,
    pub(super) release_on_profile: Option<String>,
    pub(super) profile_started: std::sync::atomic::AtomicBool,
    pub(super) canceled_profiles: AtomicUsize,
    pub(super) canceled_batches: AtomicUsize,
    pub(super) version: AtomicUsize,
    pub(super) overlap: Option<ProfileGate>,
    pub(super) profiles: Mutex<Vec<(EvalBaseline, Vec<String>)>>,
    pub(super) evaluations: AtomicUsize,
    pub(super) realizations: AtomicUsize,
    pub(super) build_commands: AtomicUsize,
    pub(super) built_derivations: Mutex<std::collections::BTreeSet<String>>,
    pub(super) names: Vec<String>,
    pub(super) health_crates: Vec<bloomery_check::HealthSourceCrate>,
    pub(super) interrupt_on_health_source: Option<InterruptFlag>,
    /// Number of `healthSources` projections requested.
    pub(super) health_source_calls: AtomicUsize,
    pub(super) panic_worker: Option<&'static str>,
    pub(super) discovery_error: Option<String>,
    /// Recorded catalog facts returned with every system catalog; `None`
    /// models a generic flake.
    pub(super) recorded: Option<RecordedCatalog>,
    /// Attributes requested by each `plan_checks` call, as `system:attribute`.
    pub(super) planned_attributes: Mutex<Vec<Vec<String>>>,
    pub(super) nested_tests: BTreeMap<String, Vec<String>>,
    pub(super) evidence: BTreeMap<String, Vec<String>>,
    /// Check attribute to `(flake path, crate)` declarations.
    pub(super) runs_ignored: BTreeMap<String, Vec<(String, String)>>,
    /// Formatter passed to each formatter gate run.
    pub(super) formatters: Mutex<Vec<Option<RecordedFormatter>>>,
    pub(super) interrupt_after_build: Option<InterruptFlag>,
    pub(super) cutoff_waits_for_build: Option<Mutex<std::sync::mpsc::Receiver<()>>>,
    pub(super) notify_build: Option<std::sync::mpsc::Sender<()>>,
    pub(super) check_cutoff_roots: bool,
    pub(super) cutoff_links: Mutex<Vec<PathBuf>>,
    pub(super) cutoff: Option<Result<String, String>>,
    pub(super) unique_derivations: bool,
    /// Attributes whose derivation fails during `plan_checks` evaluation.
    pub(super) plan_eval_failures: Vec<String>,
    /// Attributes whose derivation fails during batched realization. When empty
    /// and `realization_result` is a failure, every derivation fails.
    pub(super) failing_attributes: Vec<String>,
    /// `(dependent attribute, dependency attribute)` edges used for causal
    /// dependency-failure attribution.
    pub(super) derivation_dependencies: Vec<(String, String)>,
    pub(super) validity_queries: AtomicUsize,
    pub(super) queried_outputs: Mutex<Vec<Vec<String>>>,
    pub(super) valid_outputs: Mutex<std::collections::BTreeSet<String>>,
    /// Outputs collected immediately after the first validity probe.
    pub(super) transient_outputs: Mutex<std::collections::BTreeSet<String>>,
    /// Store outputs present before the fake realization starts.
    pub(super) preexisting_outputs: Mutex<std::collections::BTreeSet<String>>,
    pub(super) interrupt_on_evaluation: Option<InterruptFlag>,
    pub(super) force_manifest_failure: bool,
    pub(super) wait_for_cancellation: bool,
    pub(super) realization_result: Option<NixTaskResult<()>>,
    pub(super) log_contents: Option<Vec<u8>>,
    pub(super) nix_logs: Mutex<std::collections::BTreeMap<String, Result<Vec<u8>, String>>>,
    pub(super) nix_log_requests: AtomicUsize,
    pub(super) active: AtomicUsize,
    pub(super) maximum_active: AtomicUsize,
    /// Derivation events emitted for every realization request. Tests use this
    /// to exercise progress wiring without a real Nix daemon.
    pub(super) scripted_events: Mutex<Vec<DerivationEvent>>,
    /// Ordered record of formatter and realization activity so tests can assert
    /// that the formatter gate precedes every selected check.
    pub(super) events: Mutex<Vec<String>>,
    /// Number of times the formatter gate ran.
    pub(super) formatter_runs: AtomicUsize,
    /// Optional formatter result; defaults to success.
    pub(super) formatter_result: Option<NixTaskResult<()>>,
    /// Optional formatter log contents.
    pub(super) formatter_log_contents: Option<Vec<u8>>,
    /// Files the fake formatter writes relative to the workspace root. Applied
    /// regardless of the result so partial edits can be tested.
    pub(super) formatter_edits: Vec<(String, Vec<u8>)>,
    /// Files the fake formatter removes relative to the workspace root.
    pub(super) formatter_removals: Vec<String>,
    /// Ordered catalog, formatting, and planning calls for mode assertions.
    pub(super) catalog_events: Mutex<Vec<String>>,
    /// Events emitted only when the realized attribute matches the key.
    pub(super) events_by_attribute: Mutex<BTreeMap<String, Vec<DerivationEvent>>>,
    /// When set, realize_check blocks until the test releases this barrier so a
    /// run can be observed while one Nix task is still active.
    pub(super) hold_until_released: Option<std::sync::Arc<std::sync::Barrier>>,
    /// When set, realize_check blocks until the run is canceled so tests can
    /// observe a completed check while another task is still active.
    pub(super) complete_after_cancellation: bool,
}

#[derive(Default)]
pub(super) struct ProfileGate {
    arrivals: Mutex<(bool, usize)>,
    ready: std::sync::Condvar,
    active: AtomicUsize,
    pub(super) peak: AtomicUsize,
    pub(super) paths: Mutex<std::collections::BTreeSet<PathBuf>>,
}

impl ProfileGate {
    fn arrive(&self, stats: Option<&Path>) {
        let mut state = self.arrivals.lock().unwrap();
        if let Some(stats) = stats {
            assert!(self.paths.lock().unwrap().insert(stats.to_owned()));
            self.peak.fetch_max(
                self.active.fetch_add(1, Ordering::SeqCst) + 1,
                Ordering::SeqCst,
            );
            state.1 += 1;
        } else {
            state.0 = true;
        }
        self.ready.notify_all();
        let (state, _) = self
            .ready
            .wait_timeout_while(state, Duration::from_secs(3), |(build, count)| {
                !*build || *count < 2
            })
            .unwrap();
        assert!(
            state.0 && state.1 >= 2,
            "expected build alongside two profiles"
        );
        if stats.is_some() {
            self.active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl NixBackend for FakeNix {
    fn nix_version(&self, _: &Path, _: &CancellationToken) -> Result<Vec<u8>, String> {
        Ok(self.version.load(Ordering::SeqCst).to_le_bytes().to_vec())
    }
    fn eval_cost(
        &self,
        _root: &Path,
        _system: &str,
        names: &[String],
        baseline: EvalBaseline,
        _stats: &Path,
        cancel: &CancellationToken,
    ) -> Result<EvalCost, String> {
        if let Some(gate) = &self.overlap {
            gate.arrive(Some(_stats));
        }
        let release = self
            .release_on_profile
            .as_ref()
            .is_some_and(|name| names == std::slice::from_ref(name));
        if release {
            self.profile_started.store(true, Ordering::SeqCst);
        }
        if self.block_profiles && (self.release_on_profile.is_none() || release) {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !cancel.is_canceled() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "profile was not canceled"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            self.canceled_profiles.fetch_add(1, Ordering::SeqCst);
            return Err("profile canceled".into());
        }
        if self.fail_profile {
            return Err("profile failed".into());
        }
        self.profiles
            .lock()
            .unwrap()
            .push((baseline, names.to_vec()));
        let shared = if baseline == EvalBaseline::Workspace {
            100
        } else {
            0
        };
        Ok(EvalCost {
            thunks: shared + 7 * names.len() as u64,
            bytes: shared + 11 * names.len() as u64,
            cpu_ms: 1,
        })
    }

    fn host_system(&self, _root: &Path) -> Result<String, String> {
        Ok("x86_64-linux".to_owned())
    }

    fn catalog(
        &self,
        _root: &Path,
        system: &str,
        _cancellation: CancellationToken,
    ) -> Result<SystemCatalog, String> {
        self.catalog_events
            .lock()
            .expect("catalog event lock")
            .push(format!("discover:{system}"));
        self.systems
            .lock()
            .expect("systems lock")
            .push(system.to_owned());
        if let Some(error) = &self.discovery_error {
            return Err(error.clone());
        }
        Ok(SystemCatalog {
            attributes: self.names.clone(),
            recorded: self.recorded.clone(),
        })
    }

    fn format_workspace(
        &self,
        root: &Path,
        formatter: Option<&RecordedFormatter>,
        log_path: &Path,
        _cancellation: CancellationToken,
    ) -> NixTaskResult<()> {
        self.formatter_runs.fetch_add(1, Ordering::SeqCst);
        self.formatters
            .lock()
            .expect("formatter lock")
            .push(formatter.cloned());
        self.events
            .lock()
            .expect("event lock")
            .push("format".to_owned());
        self.catalog_events
            .lock()
            .expect("catalog event lock")
            .push("format".to_owned());
        let contents = self
            .formatter_log_contents
            .clone()
            .unwrap_or_else(|| b"formatter output\n".to_vec());
        fs::write(log_path, contents).expect("formatter log");
        for (path, contents) in &self.formatter_edits {
            fs::write(root.join(path), contents).expect("formatter edit");
        }
        for path in &self.formatter_removals {
            let _ = fs::remove_file(root.join(path));
        }
        self.formatter_result
            .clone()
            .unwrap_or(NixTaskResult::Succeeded(()))
    }

    fn plan_checks(
        &self,
        _root: &Path,
        system: &str,
        request: &PlanRequest<'_>,
    ) -> Result<PlannedSystem, String> {
        assert_ne!(self.panic_worker, Some("planning"));
        if let Some(progress) = &self.planning_progress {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !String::from_utf8_lossy(&progress.lock().unwrap()).contains("checks 2/3") {
                assert!(
                    std::time::Instant::now() < deadline,
                    "structure did not complete during planning"
                );
                std::thread::yield_now();
            }
        }
        self.planned_attributes
            .lock()
            .expect("planned attribute lock")
            .push(
                request
                    .attributes
                    .iter()
                    .map(|attribute| format!("{system}:{attribute}"))
                    .collect(),
            );
        self.catalog_events
            .lock()
            .expect("catalog event lock")
            .push(format!("plan:{system}"));
        self.systems
            .lock()
            .expect("systems lock")
            .push(system.to_owned());
        self.evaluations.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = &self.discovery_error {
            return Err(error.clone());
        }
        let mut plans = Vec::new();
        for attribute in self
            .names
            .iter()
            .filter(|attribute| request.attributes.contains(*attribute))
        {
            let derivation = if self.unique_derivations {
                format!("/nix/store/{attribute}.drv")
            } else {
                "/nix/store/check.drv".to_owned()
            };
            if self.plan_eval_failures.contains(attribute) {
                plans.push(CheckPlan {
                    nested_tests: Default::default(),
                    runs_ignored: Default::default(),
                    evidence: Default::default(),
                    cutoff: None,
                    attribute: attribute.clone(),
                    derivation: None,
                    eval_error: Some(PlanError {
                        code: "EvaluationFailed".to_owned(),
                        message: format!("attribute evaluation failed for {attribute}"),
                    }),
                    outputs: Vec::new(),
                });
                continue;
            }
            let output = if self.unique_derivations {
                format!("/nix/store/{attribute}-out")
            } else {
                "/nix/store/check-out".to_owned()
            };
            plans.push(CheckPlan {
                nested_tests: self
                    .nested_tests
                    .get(attribute)
                    .cloned()
                    .unwrap_or_default(),
                evidence: self.evidence.get(attribute).cloned().unwrap_or_default(),
                runs_ignored: self
                    .runs_ignored
                    .get(attribute)
                    .into_iter()
                    .flatten()
                    .map(|(flake, package)| (flake.clone(), package.clone(), attribute.clone()))
                    .collect(),
                cutoff: self
                    .cutoff
                    .as_ref()
                    .filter(|_| self.cutoff_waits_for_build.is_none() || attribute != "ordinary")
                    .map(|_| vec![]),
                attribute: attribute.clone(),
                derivation: Some(derivation),
                eval_error: None,
                outputs: vec![output],
            });
        }
        let mut outputs_by_derivation = plans
            .iter()
            .filter_map(|plan| {
                plan.derivation
                    .as_ref()
                    .map(|derivation| (derivation.clone(), plan.outputs.clone()))
            })
            .collect::<BTreeMap<_, _>>();
        let mut dependencies = BTreeMap::new();
        for (dependent, dependency) in &self.derivation_dependencies {
            let dependent_drv = if self.unique_derivations {
                format!("/nix/store/{dependent}.drv")
            } else {
                "/nix/store/check.drv".to_owned()
            };
            let dependency_drv = if self.unique_derivations {
                format!("/nix/store/{dependency}.drv")
            } else {
                "/nix/store/check.drv".to_owned()
            };
            dependencies.insert(dependent_drv, vec![dependency_drv]);
            if self.unique_derivations {
                outputs_by_derivation
                    .entry(format!("/nix/store/{dependency}.drv"))
                    .or_insert_with(|| vec![format!("/nix/store/{dependency}-out")]);
            }
        }
        Ok(PlannedSystem {
            uncached: false,
            legacy: false,
            plans,
            outputs_by_derivation,
            dependencies,
        })
    }

    fn cutoff_keys(
        &self,
        _root: &Path,
        links: &Path,
        tasks: &[(&String, &CheckPlan)],
        _cancel: &CancellationToken,
    ) -> Vec<Result<String, String>> {
        if let Some(rx) = &self.cutoff_waits_for_build {
            rx.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .expect("ordinary build blocked on cutoff");
        }
        let mut paths = self.cutoff_links.lock().unwrap();
        for index in 0..tasks.len() {
            let link = links.join(format!("input-{index}"));
            fs::write(&link, "root").unwrap();
            paths.push(link);
        }
        vec![self.cutoff.clone().unwrap(); tasks.len()]
    }
    fn realize_batch(
        &self,
        _root: &Path,
        plans: &[CheckPlan],
        options: super::catalog::BatchOptions,
        log_path: &Path,
        cancellation: CancellationToken,
        progress: &ProgressSink,
    ) -> BatchRealization {
        assert_ne!(self.panic_worker, Some("build"));
        if let Some(gate) = &self.overlap {
            assert_eq!(self.evaluations.load(Ordering::SeqCst), 1);
            assert_eq!(self.validity_queries.load(Ordering::SeqCst), 1);
            gate.arrive(None);
        }
        if self.release_on_profile.is_some() {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !self.profile_started.load(Ordering::SeqCst) {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
        }
        if let Some(tx) = &self.notify_build {
            tx.send(()).unwrap();
        }
        self.build_commands.fetch_add(1, Ordering::SeqCst);
        self.events
            .lock()
            .expect("event lock")
            .push("batch".to_owned());
        let contents = self.log_contents.clone().unwrap_or_else(|| {
            plans
                .iter()
                .map(|plan| format!("build log output for {}\n", plan.attribute))
                .collect::<String>()
                .into_bytes()
        });
        fs::write(log_path, &contents).expect("batch log");
        if self.force_manifest_failure {
            let run_directory = log_path.parent().unwrap().parent().unwrap();
            fs::create_dir(run_directory.join("manifest.toml"))
                .expect("preempt manifest publication");
        }
        let mut build_started = Vec::new();
        for plan in plans {
            let emitted = self
                .events_by_attribute
                .lock()
                .expect("scripted event lock")
                .get(&plan.attribute)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .chain(
                    self.scripted_events
                        .lock()
                        .expect("scripted event lock")
                        .clone(),
                )
                .collect::<Vec<_>>();
            for event in &emitted {
                if let DerivationEvent::BuildStarted { drv } = event {
                    build_started.push(drv.clone());
                }
                progress.work(event.clone());
            }
        }
        if let Some(interrupt) = &self.interrupt_on_evaluation {
            interrupt.interrupt();
        }
        let all_fail = matches!(self.realization_result, Some(NixTaskResult::Failed { .. }));
        let mut failures = BTreeMap::new();
        let mut valid = std::collections::BTreeSet::new();
        let mut new_realizations = 0usize;
        let hint = nix_log_store_path(&contents);
        for plan in plans {
            let Some(derivation) = &plan.derivation else {
                continue;
            };
            let first = self
                .built_derivations
                .lock()
                .expect("derivation lock")
                .insert(derivation.clone());
            if first {
                new_realizations += 1;
                let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.maximum_active.fetch_max(active, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(10));
                self.active.fetch_sub(1, Ordering::SeqCst);
            }
            let fails = if !self.failing_attributes.is_empty() {
                self.failing_attributes.contains(&plan.attribute)
            } else {
                all_fail
            };
            let dependency_failed =
                self.derivation_dependencies
                    .iter()
                    .any(|(dependent, dependency)| {
                        dependent == &plan.attribute && self.failing_attributes.contains(dependency)
                    });
            if fails {
                let (code, message) = match &self.realization_result {
                    Some(NixTaskResult::Failed { code, message }) => {
                        (code.clone(), message.clone())
                    }
                    _ => ("NixCheckFailed".to_owned(), "build failed".to_owned()),
                };
                failures.insert(
                    derivation.clone(),
                    FailureBlock {
                        derivation: derivation.clone(),
                        code,
                        message,
                        log_hint: hint.clone().or_else(|| Some(derivation.clone())),
                        excerpt: Vec::new(),
                    },
                );
                if options.fail_fast {
                    break;
                }
            } else if !dependency_failed {
                valid.extend(plan.outputs.iter().cloned());
            }
        }
        self.realizations
            .fetch_add(new_realizations, Ordering::SeqCst);
        if self.wait_for_cancellation || self.complete_after_cancellation {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !cancellation.is_canceled() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        if let Some(barrier) = &self.hold_until_released {
            barrier.wait();
        }
        let interrupted = self
            .interrupt_on_evaluation
            .as_ref()
            .is_some_and(|interrupt| interrupt.is_set());
        if cancellation.is_canceled() || interrupted {
            self.canceled_batches.fetch_add(1, Ordering::SeqCst);
            *self.valid_outputs.lock().expect("valid outputs lock") =
                std::collections::BTreeSet::new();
            return BatchRealization {
                failures: BTreeMap::new(),
                canceled: true,
                operational_error: None,
                ..BatchRealization::default()
            };
        }
        self.valid_outputs
            .lock()
            .expect("valid outputs lock")
            .extend(valid);
        if failures.is_empty() {
            if build_started.is_empty() {
                progress.emit(super::progress::ProgressEvent::DerivationMetadataAvailable);
            } else {
                for drv in &build_started {
                    progress.work(DerivationEvent::BuildSucceeded { drv: drv.clone() });
                }
            }
        }
        if self.check_cutoff_roots {
            let links = self.cutoff_links.lock().unwrap();
            assert_eq!(links.len(), plans.len());
            assert!(links.iter().all(|path| path.is_file()));
        }
        if let Some(flag) = &self.interrupt_after_build {
            flag.interrupt();
        }
        BatchRealization {
            failures,
            canceled: false,
            operational_error: None,
            ..BatchRealization::default()
        }
    }

    fn validate_outputs(
        &self,
        _root: &Path,
        outputs: &[String],
    ) -> Result<std::collections::BTreeSet<String>, String> {
        self.validity_queries.fetch_add(1, Ordering::SeqCst);
        self.queried_outputs
            .lock()
            .expect("query history")
            .push(outputs.to_vec());
        let mut valid = self
            .valid_outputs
            .lock()
            .expect("valid outputs lock")
            .clone();
        valid.append(&mut self.transient_outputs.lock().unwrap());
        valid.extend(
            self.preexisting_outputs
                .lock()
                .expect("preexisting outputs lock")
                .iter()
                .cloned(),
        );
        Ok(outputs
            .iter()
            .filter(|output| valid.contains(*output))
            .cloned()
            .collect())
    }

    fn read_derivation_log(&self, _root: &Path, store_path: &str) -> Result<Vec<u8>, String> {
        self.nix_log_requests.fetch_add(1, Ordering::SeqCst);
        self.nix_logs
            .lock()
            .expect("Nix log lock")
            .get(store_path)
            .cloned()
            .unwrap_or_else(|| Err(format!("no fake log configured for {store_path}")))
    }

    fn health_sources(
        &self,
        _root: &Path,
        _system: &str,
    ) -> Result<Vec<bloomery_check::HealthSourceCrate>, String> {
        self.health_source_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(interrupt) = &self.interrupt_on_health_source {
            interrupt.interrupt();
        }
        Ok(self.health_crates.clone())
    }
}

pub(super) fn fixture(with_flake: bool) -> (PathBuf, PathBuf) {
    let id = FIXTURE.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "bloomery-check-command-{}-{id}",
        std::process::id()
    ));
    let cache = std::env::temp_dir().join(format!(
        "bloomery-check-command-cache-{}-{id}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("workspace root");
    if with_flake {
        fs::write(root.join("flake.nix"), "{}\n").expect("flake marker");
    }
    fs::create_dir_all(root.join(".bloomery")).expect("configuration directory");
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\n[specs]\ndir = \"specs\"\n\n[checks.specifications]\nenable = true\n\n[checks.codeHealth]\nenable = false\n",
    )
    .expect("configuration");
    let feature = root.join(".bloomery/specs/CLI/CHECK");
    fs::create_dir_all(feature.join("design")).expect("design directory");
    fs::create_dir_all(feature.join("requirements")).expect("requirements directory");
    fs::write(
        root.join(".bloomery/specs/CLI/README.md"),
        "---\nid: CLI\nname: CLI\ntagline: CLI\ndescription: Area\n---\n# CLI\n",
    )
    .expect("area README");
    fs::write(
        feature.join("README.md"),
        "---\nid: CHECK\nname: Check\ntagline: Check\ndescription: Feature\n---\n# Check\n",
    )
    .expect("feature README");
    fs::write(feature.join("design/pipeline.md"), "# Pipeline\n").expect("design file");
    fs::write(
        feature.join("requirements/CONTRACT.toml"),
        "group = \"CONTRACT\"\n\n[[requirements]]\nid = \"CLI-CHECK-CONTRACT-001\"\ntitle = \"Fixture\"\nmanual = true\n\n[requirements.ears]\ntype = \"ubiquitous\"\nsystem = \"fixture\"\naction = \"exercise\"\n",
    )
    .expect("requirements");
    (root, cache)
}

/// Workspace fixture with no specification tree. `config` supplies the
/// non-version fields so callers can exercise auto-detection or an explicit
/// `specs.enable` value.
pub(super) fn fixture_without_specs(with_flake: bool, config: &str) -> (PathBuf, PathBuf) {
    let id = FIXTURE.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "bloomery-check-command-{}-{id}",
        std::process::id()
    ));
    let cache = std::env::temp_dir().join(format!(
        "bloomery-check-command-cache-{}-{id}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("workspace root");
    if with_flake {
        fs::write(root.join("flake.nix"), "{}\n").expect("flake marker");
    }
    fs::create_dir_all(root.join(".bloomery")).expect("configuration directory");
    let config = if config.contains("[checks.codeHealth]") {
        format!("version = 4\n{config}")
    } else {
        format!("version = 4\n{config}\n[checks.codeHealth]\nenable = false\n")
    };
    fs::write(root.join(".bloomery/config.toml"), config).expect("configuration");
    (root, cache)
}

pub(super) fn request() -> CheckArgs {
    CheckArgs::default()
}

pub(super) fn invoke(
    args: CheckArgs,
    root: &Path,
    cache: &Path,
    backend: &dyn NixBackend,
    json: bool,
) -> (std::process::ExitCode, Vec<u8>, Vec<u8>) {
    invoke_with_mode(args, root, cache, backend, json, false)
}

pub(super) fn invoke_with_mode(
    args: CheckArgs,
    root: &Path,
    cache: &Path,
    backend: &dyn NixBackend,
    json: bool,
    no_write: bool,
) -> (std::process::ExitCode, Vec<u8>, Vec<u8>) {
    invoke_with_interrupt_and_mode(
        args,
        root,
        cache,
        backend,
        json,
        InterruptFlag::new(),
        no_write,
    )
}

pub(super) fn invoke_with_interrupt(
    args: CheckArgs,
    root: &Path,
    cache: &Path,
    backend: &dyn NixBackend,
    json: bool,
    interrupt: InterruptFlag,
) -> (std::process::ExitCode, Vec<u8>, Vec<u8>) {
    invoke_with_interrupt_and_mode(args, root, cache, backend, json, interrupt, false)
}

pub(super) fn invoke_with_interrupt_and_mode(
    args: CheckArgs,
    root: &Path,
    cache: &Path,
    backend: &dyn NixBackend,
    json: bool,
    interrupt: InterruptFlag,
    no_write: bool,
) -> (std::process::ExitCode, Vec<u8>, Vec<u8>) {
    invoke_with_terminal_and_mode(
        args,
        TerminalInvocation {
            root,
            cache,
            backend,
            json,
            interrupt,
            no_write,
            terminal: TerminalFacts::default(),
        },
    )
}

pub(super) fn invoke_with_terminal(
    args: CheckArgs,
    root: &Path,
    cache: &Path,
    backend: &dyn NixBackend,
    json: bool,
    interrupt: InterruptFlag,
    terminal: TerminalFacts,
) -> (std::process::ExitCode, Vec<u8>, Vec<u8>) {
    invoke_with_terminal_and_mode(
        args,
        TerminalInvocation {
            root,
            cache,
            backend,
            json,
            interrupt,
            no_write: false,
            terminal,
        },
    )
}

pub(super) struct TerminalInvocation<'a> {
    pub(super) root: &'a Path,
    pub(super) cache: &'a Path,
    pub(super) backend: &'a dyn NixBackend,
    pub(super) json: bool,
    pub(super) interrupt: InterruptFlag,
    pub(super) no_write: bool,
    pub(super) terminal: TerminalFacts,
}

pub(super) fn invoke_with_terminal_and_mode(
    args: CheckArgs,
    invocation: TerminalInvocation<'_>,
) -> (std::process::ExitCode, Vec<u8>, Vec<u8>) {
    let TerminalInvocation {
        root,
        cache,
        backend,
        json,
        interrupt,
        no_write,
        terminal,
    } = invocation;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run_at_with(
        args,
        CheckContext {
            analysis_runtime: None,
            root,
            json_mode: json,
            color: bloomery_cli_output::ColorMode::Auto,
            no_write,
            backend,
            interrupt,
            cache_base: Some(cache),
            terminal,
        },
        &mut stdout,
        &mut stderr,
    );
    (code, stdout, stderr)
}
