use crate::selection::PlannedCatalog;
use bloomery_check_catalog::catalog::{CheckPlan, NixBackend};
use bloomery_check_storage::store::RunStore;
use bloomery_check_support::interrupt::CancellationToken;
use bloomery_check_support::model::{CheckRecord, Notice, Outcome};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Cutoff {
    hits: BTreeSet<String>,
    used: BTreeSet<String>,
    pub warnings: Vec<Notice>,
}

impl Cutoff {
    pub fn batch(
        &self,
        planned: &PlannedCatalog,
    ) -> (Vec<CheckPlan>, BTreeMap<String, Vec<String>>) {
        let mut batch_plans = Vec::new();
        let mut checks = BTreeMap::<String, Vec<String>>::new();
        for (id, plan) in &planned.plans {
            if self.hits.contains(id) {
                continue;
            }
            batch_plans.push(plan.clone());
            if let Some(drv) = &plan.derivation {
                checks.entry(drv.clone()).or_default().push(id.clone());
            }
        }
        (batch_plans, checks)
    }

    pub fn apply(&self, checks: &mut Vec<String>, outcomes: &mut BTreeMap<String, CheckRecord>) {
        for id in &self.hits {
            if let Some(record) = outcomes.get_mut(id) {
                record.outcome = Outcome::CachedByOutput;
            }
        }
        checks.retain(|id| !self.hits.contains(id) || !outcomes.contains_key(id));
    }
    pub fn save(&self, store: &RunStore, notices: &mut Vec<Notice>) {
        if let Err(error) = store.record_cutoff(&self.used) {
            notices.push(warning(format!("cannot save cutoff results ({error})")));
        }
    }

    pub fn emit_hits(&self, sink: &bloomery_check_support::progress::ProgressSink) {
        for id in &self.hits {
            sink.emit(
                bloomery_check_support::progress::ProgressEvent::CheckFinalized {
                    id: id.clone(),
                    outcome: Outcome::CachedByOutput,
                },
            );
        }
    }

    pub fn lookup(
        backend: &dyn NixBackend,
        store: &RunStore,
        planned: &PlannedCatalog,
        selected: &BTreeSet<String>,
        roots: &std::path::Path,
        cancel: &CancellationToken,
    ) -> Self {
        let mut result = Self::default();
        // Only skip plans with a corresponding selected outcome.
        let mut tasks: Vec<_> = planned
            .plans
            .iter()
            .filter(|(id, p)| selected.contains(*id) && p.cutoff.is_some())
            .collect();
        // An existing check output goes through ordinary admission and final
        // verification. This probe alone must never mark a check as passed.
        let own: Vec<_> = tasks
            .iter()
            .flat_map(|(_, plan)| plan.outputs.iter().cloned())
            .collect();
        if !own.is_empty()
            && let Ok(mut valid) = backend.poll_outputs(store.root(), &own, cancel)
        {
            let missing = own
                .into_iter()
                .filter(|p| !valid.contains(p))
                .collect::<BTreeSet<_>>();
            if !missing.is_empty() {
                let paths = Vec::from_iter(missing);
                backend.substitute_outputs(&paths, cancel);
                if let Ok(found) = backend.poll_outputs(store.root(), &paths, cancel) {
                    valid.extend(found);
                }
            }
            tasks.retain(|(_, plan)| {
                plan.outputs.is_empty() || plan.outputs.iter().any(|path| !valid.contains(path))
            });
        }
        if tasks.is_empty() {
            return result;
        }
        let keys = match store.cutoff_keys() {
            Ok(keys) => keys.into_iter().collect::<BTreeSet<_>>(),
            Err(e) => {
                result.warnings.push(warning(format!(
                    "cannot read cutoff cache, running checks ({e})"
                )));
                if e.kind() != std::io::ErrorKind::InvalidData {
                    return result;
                }
                BTreeSet::new()
            }
        };
        if let Err(error) = std::fs::create_dir(roots) {
            result
                .warnings
                .push(warning(format!("cannot root cutoff inputs ({error})")));
            return result;
        }
        if cancel.is_canceled() {
            return result;
        }
        let resolved = backend.cutoff_keys(store.root(), roots, &tasks, cancel);
        for ((id, _), key) in tasks.into_iter().zip(resolved) {
            match key {
                Ok(key) => {
                    if keys.contains(&key) {
                        result.hits.insert(id.clone());
                    }
                    result.used.insert(key);
                }
                Err(error) => result.warnings.push(warning(format!(
                    "running {id} without output cutoff ({error})"
                ))),
            }
        }
        result
    }
}

fn warning(message: String) -> Notice {
    Notice {
        code: "CutoffUnavailable".into(),
        message: format!("warning: {message}"),
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-021"))]
fn hit_emits_completion_before_build() {
    use bloomery_check_support::progress::{ProgressEvent, ProgressSink};
    let (tx, rx) = std::sync::mpsc::channel();
    let cutoff = Cutoff {
        hits: ["runtime".into()].into(),
        ..Cutoff::default()
    };
    cutoff.emit_hits(&ProgressSink::new(tx, true));
    assert!(
        matches!(rx.try_recv(),Ok(ProgressEvent::CheckFinalized{id,outcome:Outcome::CachedByOutput}) if id=="runtime")
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-031"))]
fn file_cache_hit_never_enters_program_realization() {
    use bloomery_check_catalog::catalog::NixCli;
    let root = std::env::temp_dir().join("file-cache-hit");
    std::fs::create_dir(&root).unwrap();
    let store = RunStore::open(&root, Some(&root)).unwrap();
    let backend = NixCli::default();
    let outputs = vec![std::env::var("BLOOMERY_CACHED_RUN").unwrap()];
    assert!(
        backend
            .validate_outputs(&root, &outputs)
            .unwrap()
            .is_empty()
    );
    let mut planned = PlannedCatalog::default();
    planned.plans.insert(
        "run".into(),
        CheckPlan {
            nested_tests: Default::default(),
            runs_ignored: Default::default(),
            evidence: Default::default(),
            attribute: "run".into(),
            derivation: Some("/nix/store/run.drv".into()),
            cutoff: Some(vec!["/nix/store/test-programs.drv".into()]),
            outputs: outputs.clone(),
            eval_error: None,
        },
    );
    let roots = root.join("program-roots");
    let result = Cutoff::lookup(
        &backend,
        &store,
        &planned,
        &["run".into()].into(),
        &roots,
        &CancellationToken::new(Default::default()),
    );
    assert!(!roots.exists(), "entered program realization");
    assert!(result.hits.is_empty() && result.warnings.is_empty());
    assert!(
        backend
            .validate_outputs(&root, &outputs)
            .unwrap()
            .contains(&outputs[0])
    );
    std::fs::remove_dir_all(root).unwrap();
}
