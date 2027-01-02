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
    /// Workspace crates, prefixed by child flake, and whether each has an
    /// ignored test.
    crates: BTreeMap<String, bool>,
    deny_on: Vec<String>,
}

/// What one evaluated check contributes to running evidence.
#[derive(Clone, Copy)]
pub struct PlannedCheck<'a> {
    pub name: &'a str,
    /// IDs from `passthru.bloomery`.
    pub references: &'a [String],
    /// Crates from `bloomeryRunsIgnored`, as `(flake path, crate, declaring
    /// check)`. The root flake is "".
    pub runs_ignored: &'a [(String, String, String)],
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
            // Nix and sync accept "./kid" for "kid".
            let relative: PathBuf = Path::new(path)
                .components()
                .filter(|c| *c != std::path::Component::CurDir)
                .collect();
            let safe = !relative.as_os_str().is_empty()
                && relative
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)));
            safe.then(|| (name.clone(), root.join(relative)))
        })
        .collect()
}

fn collect_crates(
    root: &Path,
    config: &bloomery_model::Config,
    prefix: &str,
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
        let child_config = bloomery_model::config::load(&child).unwrap_or_default();
        // A child workspace's file outside its own crates belongs to no parent
        // crate. A child without a manifest holds no crate of its own.
        if child_config.has_root_manifest(&child).unwrap_or(true) {
            crates.entry(child.clone()).or_default();
        }
        collect_crates(&child, &child_config, &format!("{prefix}{name}:"), crates);
    }
}

fn packages(crates: &BTreeMap<PathBuf, Vec<String>>, path: &Path) -> Vec<String> {
    path.ancestors()
        .find_map(|dir| crates.get(dir))
        .cloned()
        .unwrap_or_default()
}

const IGNORED: &str = "ignored by the Rust harness";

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
        let mut crates = BTreeMap::new();
        collect_crates(&context.root, &context.config, "", &mut crates);
        facts.crates = crates
            .values()
            .flatten()
            .map(|name| (name.clone(), false))
            .collect();
        // The scan keeps conditions for tests with an ignore attribute only.
        let mut harness = BTreeMap::new();
        for condition in conditions {
            for name in packages(&crates, &condition.test.path) {
                facts.crates.insert(name, true);
            }
            for reference in condition.references {
                harness.insert(reference, condition.harness.clone());
            }
            harness.insert(condition.test, condition.harness);
        }
        let evidence = discovery.evidence;
        for item in evidence {
            let packages = packages(&crates, &item.location.path);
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

    fn run_ignored<'a>(
        &self,
        checks: impl Iterator<Item = PlannedCheck<'a>>,
    ) -> (BTreeSet<String>, Vec<Diagnostic>) {
        let mut covered = BTreeSet::new();
        let mut errors = Vec::new();
        for check in checks {
            for (flake, declared, declaring) in check.runs_ignored {
                // Exactly the declaring flake. A separator in the name would
                // reach into another one.
                let package = match flake.as_str() {
                    "" => declared.clone(),
                    flake => format!("{flake}:{declared}"),
                };
                let found = (!declared.contains(':'))
                    .then(|| self.crates.get(&package))
                    .flatten();
                let (code, problem) = match found {
                    Some(true) => {
                        covered.insert(package);
                        continue;
                    }
                    Some(false) => (
                        "NoIgnoredTests",
                        "has no ignored test in the paths of scanners.rust",
                    ),
                    None => ("UnknownIgnoredTestCrate", "is not a crate of its flake"),
                };
                errors.push(Diagnostic::new(
                    code,
                    format!(
                        "Check {declaring} declares bloomeryRunsIgnored for '{declared}', which {problem}"
                    ),
                ));
            }
        }
        (covered, errors)
    }

    pub fn assess<'a>(
        &self,
        system: &str,
        checks: impl Iterator<Item = PlannedCheck<'a>> + Clone,
    ) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
        let (covered, declaration_errors) = self.run_ignored(checks.clone());
        let mut ids = BTreeSet::new();
        let mut crates = BTreeSet::new();
        let mut child_ids = BTreeMap::new();
        for PlannedCheck {
            name, references, ..
        } in checks
        {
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
            .chain(declaration_errors)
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
                let reason = site.reason(&crates, &covered, &cfg);
                let Some(why) = reason else { break };
                uncertain |= why == "may be ignored";
                places.push(format!("{} ({})", site.location, site.explain(why)));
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
    fn reason(
        &self,
        crates: &BTreeSet<&str>,
        covered: &BTreeSet<String>,
        cfg: &RustCfg,
    ) -> Option<&'static str> {
        let active = self.packages.iter().any(|p| crates.contains(p.as_str()));
        let runs_ignored = self.packages.iter().any(|p| covered.contains(p));
        match self.harness.as_ref().map(|expr| cfg.running_harness(expr)) {
            Some(ConditionState::Rejected) if runs_ignored => None,
            // Whether ignored or not, one of the two runs includes it.
            Some(ConditionState::Unresolved) if runs_ignored && active => None,
            Some(ConditionState::Rejected) => Some(IGNORED),
            Some(ConditionState::Unresolved) if active => Some("may be ignored"),
            _ => ineligible(self.scanner, true, Some(active)),
        }
    }

    fn explain(&self, why: &str) -> String {
        match self.packages.first() {
            Some(package) if why == IGNORED => {
                let declared = package.rsplit(':').next().unwrap_or(package);
                format!(
                    "{why}. A service check running it must set \
                     passthru.bloomeryRunsIgnored = [\"{declared}\"] or list this ID"
                )
            }
            _ => why.into(),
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

    fn planned<'a>(name: &'a str, references: &'a [String]) -> PlannedCheck<'a> {
        PlannedCheck {
            name,
            references,
            runs_ignored: &[],
        }
    }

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
                        facts.assess(system, [planned("demo:test", &[])].into_iter());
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
                            facts.assess(system, [planned(name, references)].into_iter());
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

    fn declaration(flake: &str, package: &str, check: &str) -> (String, String, String) {
        (flake.into(), package.into(), check.into())
    }

    fn root_declares(package: &str) -> (String, String, String) {
        declaration("", package, "service")
    }

    // 300 crates with five ignored tests each, every tenth with none.
    fn large_workspace() -> (RunningEvidence, Vec<String>) {
        use bloomery_evidence::CfgExpression::Flag;
        let mut facts = RunningEvidence::default();
        facts.deny_on.push("ci".into());
        let mut crates = Vec::new();
        for c in 0..300 {
            let package = format!("crate-{c}");
            facts.crates.insert(package.clone(), c % 10 != 0);
            if c % 10 != 0 {
                for t in 0..5 {
                    let id = format!("id-{c}-{t}");
                    facts.declared.insert(id.clone(), None);
                    facts.sites.insert(
                        id,
                        vec![Place {
                            scanner: "rust",
                            harness: Some(Flag("ignore".into())),
                            packages: vec![package.clone()],
                            location: "site".into(),
                        }],
                    );
                }
                crates.push(package);
            }
        }
        (facts, crates)
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-028"))]
    fn child_paths_are_read_as_nix_reads_them() {
        let root = std::env::temp_dir().join(format!("child-paths-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".bloomery")).unwrap();
        std::fs::write(
            root.join(".bloomery/config.toml"),
            "version = 4\n[flakes.a]\npath='./kid'\n[flakes.b]\npath='kid/'\n\
             [flakes.c]\npath='./x/./kid'\n[flakes.d]\npath='../kid'\n\
             [flakes.e]\npath='/kid'\n[flakes.f]\npath='.'\n",
        )
        .unwrap();
        let config = bloomery_model::config::load(&root).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let found = child_flakes(Path::new("/repo"), &config);
        assert_eq!(
            found
                .iter()
                .map(|(n, p)| (n.as_str(), p.as_path()))
                .collect::<Vec<_>>(),
            [
                ("a", Path::new("/repo/kid")),
                ("b", Path::new("/repo/kid")),
                ("c", Path::new("/repo/x/kid")),
            ]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-029"))]
    fn a_declaring_check_proves_only_the_ignored_tests_of_its_crates() {
        let (facts, crates) = large_workspace();
        let all: Vec<_> = crates.iter().map(|c| root_declares(c)).collect();
        for declared in [0, 1, 200, crates.len()] {
            let runs_ignored = &all[..declared];
            let (messages, errors) = facts.assess(
                "ci",
                [PlannedCheck {
                    name: "service",
                    references: &[],
                    runs_ignored,
                }]
                .into_iter(),
            );
            assert_eq!(messages.len(), (crates.len() - declared) * 5);
            assert_eq!(errors.len(), messages.len());
        }
        // A test check of the crate does not run its ignored tests.
        let (messages, _) = facts.assess("ci", [planned("crate-1:test", &[])].into_iter());
        assert_eq!(messages.len(), crates.len() * 5);
        assert!(
            messages[0]
                .message
                .contains("passthru.bloomeryRunsIgnored = [\"crate-")
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-030"))]
    #[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-031"))]
    fn a_wrong_declaration_fails_even_without_deny() {
        let (mut facts, crates) = large_workspace();
        facts.deny_on.clear();
        // The same crate name in the root, a child and a nested child.
        for name in ["demo", "a:demo", "a:b:demo", "a:b:deep"] {
            facts.crates.insert(name.into(), true);
        }
        for (flake, declared, covers, code) in [
            ("", "demo", Some("demo"), None),
            ("a", "demo", Some("a:demo"), None),
            ("a:b", "demo", Some("a:b:demo"), None),
            ("a:b", "deep", Some("a:b:deep"), None),
            ("a", "deep", None, Some("UnknownIgnoredTestCrate")),
            ("", "a:demo", None, Some("UnknownIgnoredTestCrate")),
            ("a", "b:demo", None, Some("UnknownIgnoredTestCrate")),
            ("x", "demo", None, Some("UnknownIgnoredTestCrate")),
            ("", "crate1", None, Some("UnknownIgnoredTestCrate")),
            ("", "crate-10", None, Some("NoIgnoredTests")),
        ] {
            let runs_ignored = [declaration(flake, declared, "a:b:service")];
            let checks = PlannedCheck {
                name: "a:b:service",
                references: &[],
                runs_ignored: &runs_ignored,
            };
            let (covered, errors) = facts.run_ignored([checks].into_iter());
            assert_eq!(covered.iter().next().map(String::as_str), covers);
            assert_eq!(errors.first().map(|e| e.code.as_str()), code, "{declared}");
            if code.is_some() {
                assert!(errors[0].message.contains("a:b:service"));
                assert!(errors[0].message.contains("bloomeryRunsIgnored"));
                assert!(errors[0].message.contains(declared));
            }
        }
        assert_eq!(crates.len(), 270);
    }
}
