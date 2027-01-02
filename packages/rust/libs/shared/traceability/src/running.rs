//! Join the single source scan to the evaluated plan, before cache filtering.
use crate::report::{ConditionState, RustCfg};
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
    children: BTreeMap<String, PathBuf>,
    deny_on: Vec<String>,
}

struct Place {
    scanner: &'static str,
    harness: Option<bloomery_evidence::CfgExpression>,
    packages: Vec<String>,
    location: String,
}

fn child_flakes(root: &Path, config: &bloomery_model::Config) -> BTreeMap<String, PathBuf> {
    let Some(flakes) = config.flakes.as_ref().and_then(|f| f.as_table()) else {
        return BTreeMap::new();
    };
    flakes
        .iter()
        .filter_map(|(name, spec)| {
            let path = spec.get("path")?.as_str()?;
            let safe = !path.is_empty()
                && Path::new(path)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)));
            safe.then(|| (name.clone(), root.join(path)))
        })
        .collect()
}

fn collect_crates(
    root: &Path,
    config: &bloomery_model::Config,
    prefix: &str,
    sites: &[&Path],
    crates: &mut BTreeMap<PathBuf, Vec<String>>,
) {
    if let Ok(packages) = selected_crates(&FilesystemTree::new(root), config) {
        for package in packages {
            if let Some(dir) = Path::new(&package.manifest).parent() {
                crates
                    .entry(root.join(dir))
                    .or_default()
                    .push(format!("{prefix}{}", package.name));
            }
        }
    }
    for (name, child) in child_flakes(root, config) {
        if !sites.iter().any(|p| p.starts_with(&child)) {
            continue;
        }
        let child_config = bloomery_model::config::load(&child).unwrap_or_default();
        collect_crates(
            &child,
            &child_config,
            &format!("{prefix}{name}:"),
            sites,
            crates,
        );
    }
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
            children: child_flakes(&context.root, &context.config),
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
        let mut harness = BTreeMap::new();
        for condition in conditions {
            for reference in condition.references {
                harness.insert(reference, condition.harness.clone());
            }
            harness.insert(condition.test, condition.harness);
        }
        let evidence = discovery.evidence;
        let mut crates = BTreeMap::new();
        if evidence.iter().any(|e| e.scanner == "rust") {
            collect_crates(
                &context.root,
                &context.config,
                "",
                &evidence
                    .iter()
                    .filter(|e| e.scanner == "rust")
                    .map(|e| e.location.path.as_path())
                    .collect::<Vec<_>>(),
                &mut crates,
            );
        }
        for item in evidence {
            let packages = item
                .location
                .path
                .ancestors()
                .find_map(|dir| crates.get(dir))
                .cloned()
                .unwrap_or_default();
            let location = format!(
                "{}:{}",
                item.location.display_slash_path(&context.root),
                item.location.line.unwrap_or(1)
            );
            facts.sites.entry(item.id).or_default().push(Place {
                scanner: item.scanner,
                harness: harness.get(&item.location).cloned(),
                packages,
                location,
            });
        }
        Ok(facts)
    }

    // Only consult a child spec tree for a reference absent from the parent.
    // The same ID on an unrelated check must still fail orphan validation.
    fn child_owns<'a>(
        &'a self,
        check: &str,
        id: &str,
        cache: &mut BTreeMap<&'a Path, BTreeSet<String>>,
    ) -> bool {
        let Some((name, _)) = check.split_once(':') else {
            return false;
        };
        let Some(root) = self.children.get(name) else {
            return false;
        };
        cache
            .entry(root.as_path())
            .or_insert_with(|| {
                let Ok(child) = bloomery_workspace::load(root) else {
                    return BTreeSet::new();
                };
                child
                    .requirements()
                    .filter(|(_, _, r)| !r.entry.manual && !r.entry.planned)
                    .map(|(_, _, r)| r.entry.id.clone())
                    .collect()
            })
            .contains(id)
    }

    pub fn assess<'a>(
        &self,
        system: &str,
        checks: impl Iterator<Item = (&'a str, &'a [String])>,
    ) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
        let mut ids = BTreeSet::new();
        let mut crates = BTreeSet::new();
        let mut child_ids = BTreeMap::new();
        for (name, references) in checks {
            for id in references {
                if self.declared.contains_key(id) || !self.child_owns(name, id, &mut child_ids) {
                    ids.insert(id.as_str());
                }
            }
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
        let cfg = system_cfg(system);
        let mut messages = Vec::new();
        for (id, sites) in &self.sites {
            if ids.contains(id.as_str()) {
                continue;
            }
            let mut places = Vec::new();
            let mut uncertain = false;
            for site in sites {
                let reason = site.reason(&crates, &cfg);
                let Some(why) = reason else { break };
                uncertain |= why == "may be ignored";
                places.push(format!("{} ({why})", site.location));
            }
            if places.len() < sites.len() {
                continue;
            }
            if uncertain {
                messages.push(Diagnostic::new(
                    "EvidenceUncertain",
                    format!("{id} may be ignored. {}", places.join(", ")),
                ));
                continue;
            }
            let message = format!("{id} not run. {}", places.join(", "));
            if deny {
                errors.push(Diagnostic::new("RequirementNotRun", &message));
            }
            messages.push(Diagnostic::new("RequirementNotRun", message));
        }
        (messages, errors)
    }
}

fn system_cfg(system: &str) -> RustCfg {
    let mut cfg = RustCfg::default();
    cfg.flags.insert("miri".into(), false);
    let os = match system.rsplit('-').next() {
        Some("darwin") => "macos",
        Some(os @ ("linux" | "windows" | "freebsd" | "netbsd" | "openbsd")) => os,
        _ => return cfg,
    };
    let windows = os == "windows";
    cfg.flags.insert("windows".into(), windows);
    cfg.flags.insert("unix".into(), !windows);
    cfg.values.insert("target_os".into(), [os.into()].into());
    let family = if windows { "windows" } else { "unix" };
    cfg.values
        .insert("target_family".into(), [family.into()].into());
    cfg
}

impl Place {
    fn reason(&self, crates: &BTreeSet<&str>, cfg: &RustCfg) -> Option<&'static str> {
        let active = self.packages.iter().any(|p| crates.contains(p.as_str()));
        match self.harness.as_ref().map(|expr| cfg.running_harness(expr)) {
            Some(ConditionState::Rejected) => {
                Some("ignored by the Rust harness. A service check running it must list this ID")
            }
            Some(ConditionState::Unresolved) if active => Some("may be ignored"),
            _ => ineligible(self.scanner, true, Some(active)),
        }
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
    #[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-026"))]
    fn conditional_ignore_requires_a_known_true_guard_to_deny() {
        use bloomery_evidence::CfgExpression::{Flag, List, Value};
        for (system, windows, os) in [
            ("x86_64-linux", false, "linux"),
            ("aarch64-darwin", false, "macos"),
            ("x86_64-windows", true, "windows"),
        ] {
            for (guard, applies) in [
                (Flag("windows".into()), Some(windows)),
                (Flag("unix".into()), Some(!windows)),
                (Flag("miri".into()), Some(false)),
                (Value("target_os".into(), os.into()), Some(true)),
                (Flag("unknown".into()), None),
            ] {
                for invert in [false, true] {
                    let predicate = if invert {
                        List("not".into(), vec![guard.clone()])
                    } else {
                        guard.clone()
                    };
                    let mut facts = RunningEvidence::default();
                    facts.deny_on.push(system.into());
                    facts.sites.insert(
                        "id".into(),
                        vec![Place {
                            scanner: "rust",
                            packages: vec!["demo".into()],
                            location: "site".into(),
                            harness: Some(List(
                                "cfg_attr".into(),
                                vec![predicate, Flag("ignore".into())],
                            )),
                        }],
                    );
                    let (notes, errors) =
                        facts.assess(system, [("demo:test", &[][..])].into_iter());
                    let expected = applies.map(|b| b ^ invert);
                    assert_eq!(!errors.is_empty(), expected == Some(true));
                    assert_eq!(notes.is_empty(), expected == Some(false));
                    if expected.is_none() {
                        assert_eq!(notes[0].code, "EvidenceUncertain");
                    }
                }
            }
        }
    }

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
                                harness: (bit == 2).then(|| {
                                    bloomery_evidence::CfgExpression::Flag("ignore".into())
                                }),
                                packages: vec!["example".into()],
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
                                messages[0].message.matches('(').count(),
                                mask.count_ones() as usize
                            );
                        }
                    }
                }
            }
        }
    }
}
