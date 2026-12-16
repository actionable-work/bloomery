use serde_json::Value;
use std::{collections::BTreeMap, ffi::OsString};

/// Inspect even dependencies hidden below a declared content boundary.
pub fn require_sandbox(graph: &Value) -> Result<(), String> {
    for (name, node) in graph.as_object().ok_or("missing derivation graph")? {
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
pub fn output_hashes(
    graph: &Value,
    inputs: &[String],
    run: impl FnOnce(Vec<OsString>) -> Result<Vec<u8>, String>,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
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
    let info: Value = serde_json::from_slice(&run(args)?).map_err(|e| e.to_string())?;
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
            assert!(require_sandbox(&graph).unwrap_err().contains(flag));
            graph["library"][field][flag] = json!(false);
            assert!(require_sandbox(&graph).is_ok());
        }
    }
    graph["library"]["outputs"]["out"]["impure"] = json!(true);
    assert!(require_sandbox(&graph).is_err());
}
