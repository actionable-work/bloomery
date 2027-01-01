use crate::DerivationMetadata;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    path::Path,
    process::Command,
};

type Outputs = BTreeMap<String, BTreeMap<String, String>>;
type Check<'a> = (&'a str, &'a [String]);

/// Ask configured substituters for concrete outputs only. Passing a
/// derivation here could start a build outside ordinary admission.
pub fn substitute(store: &OsStr, paths: &[String], canceled: impl Fn() -> bool) {
    let outputs = paths
        .iter()
        .filter(|path| {
            crate::is_store_path(path) && !path.ends_with(".drv") && !path.contains(['!', '^'])
        })
        .collect::<Vec<_>>();
    for batch in crate::store_path_batches(&outputs, |path| path.as_str()) {
        if canceled() {
            break;
        }
        // Mixed hits and misses return nonzero. The caller always checks
        // local validity after substitution, even on success.
        let _ = crate::cancellable_output(
            Command::new(store)
                .args(["--realise", "--keep-going"])
                .args(batch),
            &canceled,
        );
    }
}

pub struct Resolver<'a> {
    pub root: &'a Path,
    pub links: &'a Path,
    pub nix: &'a OsStr,
    pub store: &'a OsStr,
    pub canceled: &'a (dyn Fn() -> bool + Sync),
}

impl Resolver<'_> {
    fn run(&self, mut args: Vec<OsString>) -> Result<Vec<u8>, String> {
        let input = crate::installable_input(&mut args)?;
        let output = crate::cancellable_input_output(
            Command::new(self.nix).current_dir(self.root).args(args),
            input,
            self.canceled,
        )
        .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "Nix cutoff query failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(output.stdout)
    }

    pub fn show(&self, checks: &[Check<'_>]) -> Result<Value, String> {
        let roots = checks
            .iter()
            .map(|&(root, _)| root)
            .filter(|root| crate::valid_derivation_path(root))
            .collect::<BTreeSet<_>>();
        if roots.is_empty() {
            return Err("missing check path".into());
        }
        let mut args = vec!["derivation".into(), "show".into(), "--recursive".into()];
        args.extend(roots.into_iter().map(OsString::from));
        serde_json::from_slice(&self.run(args)?).map_err(|e| e.to_string())
    }

    pub fn resolve(
        &self,
        data: &Value,
        checks: &[Check<'_>],
        build: impl FnOnce(&[String], Option<usize>) -> Result<(), String>,
    ) -> Result<Vec<Result<Outputs, String>>, String> {
        let graph = &data["derivations"];
        let declarations: Vec<Result<&[String], String>> = checks
            .iter()
            .map(|&(drv, inputs)| {
                if inputs.is_empty()
                    || inputs
                        .iter()
                        .any(|d| !crate::valid_derivation_path(d) || d == drv)
                {
                    return Err("expected a nonempty list of cutoff package derivations".into());
                }
                require_sandbox(graph, drv.trim_start_matches("/nix/store/"), inputs)?;
                Ok(inputs)
            })
            .collect::<Vec<_>>();
        let mut inputs = declarations
            .iter()
            .flatten()
            .flat_map(|ds| ds.iter())
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let metadata = crate::plan_metadata(data)?;
        let missing = self.pin_cached(&inputs, &metadata)?;
        if !missing.is_empty() {
            let unbuilt =
                crate::unbuilt_closure(missing.iter(), &metadata.dependencies, &metadata.outputs);
            build(&missing, unbuilt)?;
        }
        inputs.retain(|drv| !metadata.outputs[drv].is_empty());
        let hashes = output_hashes(graph, &inputs, |args| self.run(args))?;
        // A sibling may declare a boundary reachable from this check.
        // Only declared inputs may replace identities in this check's key.
        Ok(declarations
            .into_iter()
            .map(|inputs| {
                let mut selected = Outputs::new();
                for input in inputs? {
                    let name = input.trim_start_matches("/nix/store/");
                    selected.insert(
                        name.to_owned(),
                        hashes.get(name).ok_or("missing cutoff hash")?.clone(),
                    );
                }
                Ok(selected)
            })
            .collect())
    }

    pub fn build(
        &self,
        missing: &[String],
        link: &str,
        limits: Option<(u32, usize)>,
    ) -> Result<(), String> {
        self.run(crate::batch_build_args(
            missing,
            false,
            Some(&self.links.join(link)),
            limits,
        ))
        .map(|_| ())
    }

    fn pin_cached(
        &self,
        inputs: &[String],
        metadata: &DerivationMetadata,
    ) -> Result<Vec<String>, String> {
        let outputs = |input: &String| metadata.outputs[input].as_slice();
        let paths = inputs.iter().flat_map(outputs).cloned().collect::<Vec<_>>();
        let valid = crate::valid_paths(self.store, self.root, &paths, 1, self.canceled)?;
        let (cached, missing): (Vec<_>, Vec<_>) = inputs.iter().cloned().partition(|drv| {
            let paths = outputs(drv);
            !paths.is_empty()
                && paths
                    .iter()
                    .all(|p| valid.contains(p) && !p.ends_with(".drv"))
        });
        // Root only concrete, valid output paths. Disable substitution so a
        // concurrent collection fails closed without unleased build work.
        let paths = cached
            .iter()
            .flat_map(outputs)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        for (index, chunk) in paths.chunks(256).enumerate() {
            let result = crate::cancellable_output(
                Command::new(self.store)
                    .current_dir(self.root)
                    .args(["--realise", "--add-root"])
                    .arg(self.links.join(format!("cached-{index}")))
                    .args(["--option", "substitute", "false"])
                    .args(chunk),
                self.canceled,
            )
            .map_err(|e| e.to_string())?;
            if !result.status.success() {
                return Err(format!(
                    "Cannot root cutoff outputs ({}): {}",
                    result.status,
                    String::from_utf8_lossy(&result.stderr).trim()
                ));
            }
        }
        Ok(missing)
    }
}

/// Inspect even dependencies hidden below a declared content boundary.
fn require_sandbox(graph: &Value, root: &str, inputs: &[String]) -> Result<(), String> {
    let mut pending = vec![root];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name) {
            continue;
        }
        let node = &graph[name];
        if let Some(edges) = node["inputs"]["drvs"].as_object() {
            pending.extend(edges.keys().map(String::as_str));
        }
        for attrs in [node, &node["env"], &node["structuredAttrs"]] {
            if let Some(flag) = unsafe_flag(attrs) {
                return Err(format!("{name} declares {flag}"));
            }
        }
        let outputs = node["outputs"]
            .as_object()
            .ok_or("missing derivation outputs")?;
        if outputs.values().any(|output| output["impure"] == true) {
            return Err(format!("{name} has an impure output"));
        }
    }
    if inputs
        .iter()
        .any(|d| !seen.contains(d.trim_start_matches("/nix/store/")))
    {
        return Err("cutoff input missing from check closure".into());
    }
    Ok(())
}

fn unsafe_flag(attrs: &Value) -> Option<&'static str> {
    ["__impure", "__noChroot"].into_iter().find(|flag| {
        attrs
            .get(*flag)
            .is_some_and(|value| value != false && value != "" && value != "0")
    })
}

/// Resolve every output of each realized package in one path-info query.
fn output_hashes(
    graph: &Value,
    inputs: &[String],
    run: impl FnOnce(Vec<OsString>) -> Result<Vec<u8>, String>,
) -> Result<Outputs, String> {
    let mut paths = BTreeMap::<String, BTreeMap<String, String>>::new();
    let mut args = vec!["path-info".into(), "--json".into(), "--offline".into()];
    for input in inputs {
        let name = input.trim_start_matches("/nix/store/");
        let outputs = graph[name]["outputs"]
            .as_object()
            .ok_or("cutoff input missing from graph")?;
        for (output, info) in outputs {
            let path = format!(
                "/nix/store/{}",
                info["path"].as_str().ok_or("unknown cutoff output")?
            );
            args.push(OsString::from(&path));
            paths
                .entry(name.to_owned())
                .or_default()
                .insert(output.clone(), path);
        }
    }
    if paths.is_empty() {
        return Ok(paths);
    }
    let info: Value = serde_json::from_slice(&run(args)?).map_err(|e| e.to_string())?;
    paths.retain(|_, outputs| {
        outputs
            .values()
            .all(|p| info[p]["narHash"].as_str().is_some_and(|h| !h.is_empty()))
    });
    for outputs in paths.values_mut() {
        for path in outputs.values_mut() {
            *path = info[&*path]["narHash"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("missing NAR hash")?
                .to_owned();
        }
    }
    Ok(paths)
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-016"))]
fn refuses_unsafe_nodes_even_below_boundaries() {
    use serde_json::json;
    let mut graph = json!({
        "check":{"inputs":{"drvs":{"server":{}}},"outputs":{}},
        "server":{"inputs":{"drvs":{"library":{}}},"outputs":{}},
        "library":{"outputs":{"out":{}}}
    });
    for flag in ["__impure", "__noChroot"] {
        for (field, enabled) in [("env", json!("1")), ("structuredAttrs", json!(true))] {
            graph["library"][field][flag] = enabled;
            assert!(
                require_sandbox(&graph, "check", &[])
                    .unwrap_err()
                    .contains(flag)
            );
            graph["library"][field][flag] = json!(false);
            assert!(require_sandbox(&graph, "check", &[]).is_ok());
        }
    }
    graph["library"]["outputs"]["out"]["impure"] = json!(true);
    assert!(require_sandbox(&graph, "check", &[]).is_err());
    graph["independent"] = json!({"outputs":{}});
    assert!(require_sandbox(&graph, "independent", &[]).is_ok());
    assert!(require_sandbox(&graph, "independent", &["server".into()]).is_err());
}
