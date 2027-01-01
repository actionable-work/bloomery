//! Join the single source scan to the evaluated plan, before cache filtering.
use bloomery_model::{
    Context, Diagnostic,
    specifications::{self, NotRun},
};
use bloomery_workspace::{cargo::ownership::selected_crates, source::FilesystemTree};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct RunningEvidence {
    missing: BTreeMap<String, Diagnostic>,
    sites: BTreeMap<String, Vec<Place>>,
    declared: BTreeMap<String, Option<&'static str>>,
    deny_on: Vec<String>,
}

struct Place {
    scanner: &'static str,
    ignored: bool,
    package: Option<String>,
    location: String,
}

impl RunningEvidence {
    pub(crate) fn collect(
        context: &Context,
        (discovery, conditions): (
            bloomery_evidence::ScanOutput,
            Vec<bloomery_evidence::RustCondition>,
        ),
        missing: BTreeMap<String, Diagnostic>,
    ) -> Result<Self, Vec<Diagnostic>> {
        let policy = specifications::from_config(&context.config).map_err(|d| vec![d])?;
        let mut facts = Self {
            missing,
            ..Self::default()
        };
        if policy.not_run == NotRun::Deny {
            facts.deny_on = policy.not_run_systems;
        }
        for (_, _, r) in context.requirements() {
            let reason = if r.entry.planned {
                Some("remove `planned`")
            } else if r.entry.manual {
                Some("manual requirement")
            } else {
                None
            };
            facts.declared.insert(r.entry.id.clone(), reason);
        }
        let harness = crate::report::harness_annotations(None, &conditions);
        let evidence = discovery.evidence;
        let mut crates = BTreeMap::<PathBuf, String>::new();
        if evidence.iter().any(|e| e.scanner == "rust") {
            let tree = FilesystemTree::new(&context.root);
            if let Ok(packages) = selected_crates(&tree, &context.config) {
                for package in packages {
                    if let Some(dir) = Path::new(&package.manifest).parent() {
                        crates.insert(context.root.join(dir), package.name);
                    }
                }
            }
        }
        for item in evidence {
            let package = item
                .location
                .path
                .ancestors()
                .find_map(|dir| crates.get(dir))
                .cloned();
            let location = format!(
                "{}:{}",
                item.location.display_slash_path(&context.root),
                item.location.line.unwrap_or(1)
            );
            facts.sites.entry(item.id).or_default().push(Place {
                scanner: item.scanner,
                ignored: harness
                    .get(&item.location)
                    .is_some_and(|record| record.state != crate::report::ConditionState::Satisfied),
                package,
                location,
            });
        }
        Ok(facts)
    }

    pub fn assess<'a>(
        &self,
        system: &str,
        checks: impl Iterator<Item = (&'a str, &'a [String])>,
    ) -> (Vec<String>, Vec<Diagnostic>) {
        let mut ids = BTreeSet::new();
        let mut crates = BTreeSet::new();
        for (name, references) in checks {
            ids.extend(references.iter().map(String::as_str));
            if let Some(package) = name
                .strip_suffix(":test")
                .or_else(|| name.strip_suffix(":doctest"))
            {
                crates.insert(package);
            }
        }
        let mut errors: Vec<_> = self
            .missing
            .iter()
            .filter(|(id, _)| !ids.contains(id.as_str()))
            .map(|(_, error)| error.clone())
            .collect();
        for id in &ids {
            match self.declared.get(*id) {
                Some(None) => (),
                Some(Some(reason)) => errors.push(Diagnostic::new(
                    "IllegalPlanReference",
                    format!("{id} referenced by check, {reason}"),
                )),
                None => errors.push(Diagnostic::new(
                    "OrphanTestReference",
                    format!("Planned check references unknown ID '{id}'"),
                )),
            }
        }
        let deny = self.deny_on.iter().any(|s| s == system);
        let mut messages = Vec::new();
        for (id, sites) in &self.sites {
            if ids.contains(id.as_str()) || sites.iter().any(|s| s.reason(&crates).is_none()) {
                continue;
            }
            let places = sites
                .iter()
                .filter_map(|s| {
                    s.reason(&crates)
                        .map(|why| format!("{} ({why})", s.location))
                })
                .collect::<Vec<_>>();
            let message = format!("{id} not run. {}", places.join(", "));
            if deny {
                errors.push(Diagnostic::new("RequirementNotRun", &message));
            }
            messages.push(message);
        }
        (messages, errors)
    }
}

impl Place {
    fn reason(&self, crates: &BTreeSet<&str>) -> Option<&'static str> {
        let active = self.package.as_deref().is_some_and(|p| crates.contains(p));
        ineligible(self.scanner, !self.ignored, Some(active))
    }
}

// Static reports can establish a binding without a plan. Only a full
// check can decide whether that binding is part of a run.
pub(crate) fn ineligible(
    scanner: &str,
    eligible: bool,
    active: Option<bool>,
) -> Option<&'static str> {
    match (scanner, active) {
        ("rust", _) if !eligible => Some("ignored"),
        ("rust", Some(false)) => Some("crate without a test check"),
        ("nix", Some(_)) => Some("no planned check"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-023"))]
    fn coverage_requires_one_eligible_place_in_an_evaluated_check() {
        let id = "DEMO-TESTS-BIND-001";
        let ids = [id.to_string()];
        // Combined and split harnesses share the public :test attribute.
        for form in ["ordinary", "combined", "split", "doctest", "disabled"] {
            for mask in 1u32..16 {
                for linked in [false, true] {
                    let mut facts = RunningEvidence::default();
                    facts.declared.insert(id.into(), None);
                    facts.deny_on.push("ci".into());
                    for (bit, scanner) in ["nix", "rust", "rust", "playwright"]
                        .into_iter()
                        .enumerate()
                    {
                        if mask & (1 << bit) != 0 {
                            facts.sites.entry(id.into()).or_default().push(Place {
                                scanner,
                                ignored: bit == 2,
                                package: Some("example".into()),
                                location: bit.to_string(),
                            });
                        }
                    }
                    let name = match form {
                        "disabled" => "example:doc",
                        "doctest" => "example:doctest",
                        _ => "example:test",
                    };
                    let covered = linked || mask & 8 != 0 || (mask & 2 != 0 && form != "disabled");
                    for system in ["ci", "local"] {
                        let references = if linked { ids.as_slice() } else { &[] };
                        let (messages, errors) =
                            facts.assess(system, [(name, references)].into_iter());
                        assert_eq!(messages.is_empty(), covered);
                        assert_eq!(errors.is_empty(), covered || system != "ci");
                        if !covered {
                            assert_eq!(
                                messages[0].matches('(').count(),
                                mask.count_ones() as usize
                            );
                        }
                    }
                }
            }
        }
    }
}
