//! Content boundaries in a Nix derivation graph.
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Store-relative derivation name to output name to NAR hash.
pub type Boundaries = BTreeMap<String, BTreeMap<String, String>>;

fn digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string()))
}

fn object(value: &Value) -> Result<&Map<String, Value>, &'static str> {
    value.as_object().ok_or("incomplete derivation metadata")
}

/// Only ancestors of a boundary need new identities. Keep every unrelated
/// edge input-addressed, including dependencies shared with the package.
pub fn key(
    system: &str,
    id: &str,
    root: &str,
    graph: &Value,
    inputs: &Boundaries,
) -> Result<String, String> {
    if inputs.is_empty() || inputs.contains_key(root) {
        return Err("invalid cutoff boundary".into());
    }
    // Seed boundaries before walking the check so nested declarations also
    // contribute their content independently of store addresses.
    let mut hashes = BTreeMap::new();
    for (name, outputs) in inputs {
        if outputs.is_empty() || !object(&graph[name]["outputs"])?.keys().eq(outputs.keys()) {
            return Err("incomplete cutoff outputs".into());
        }
        hashes.insert(name.as_str(), digest(&json!(["nar", outputs])));
    }
    let mut packages: Vec<_> = hashes.values().cloned().collect();
    packages.sort();
    // Visit dependencies before their users, stopping at declared packages.
    // An explicit stack also handles deep closures without recursion.
    let mut visited: BTreeSet<_> = hashes.keys().copied().collect();
    let mut pending = vec![(root, false)];
    while let Some((name, done)) = pending.pop() {
        if done {
            if let Some(hash) = normalized_hash(graph, name, &hashes)? {
                hashes.insert(name, hash);
            }
        } else if visited.insert(name) {
            pending.push((name, true));
            let deps = object(&graph[name]["inputs"]["drvs"])?;
            pending.extend(deps.keys().map(|dep| (dep.as_str(), false)));
        }
    }
    let hash = hashes.get(root).ok_or("unresolved check graph")?;
    Ok(digest(&json!(["cutoff-v1", system, id, hash, packages])))
}

// Only graph-provided store basenames are unique enough to replace in arbitrary text.
fn output_basename(info: &Value) -> Result<&str, String> {
    let path = info["path"].as_str().ok_or("missing output path")?;
    let (hash, name) = path.split_once('-').ok_or("invalid output basename")?;
    const BASE32: &[u8] = b"0123456789abcdfghijklmnpqrsvwxyz";
    let valid = hash.len() == 32 && hash.bytes().all(|b| BASE32.contains(&b));
    if !valid || name.is_empty() || name.contains('/') {
        return Err("invalid output basename".into());
    }
    Ok(path)
}

fn normalized_hash(
    graph: &Value,
    name: &str,
    hashes: &BTreeMap<&str, String>,
) -> Result<Option<String>, String> {
    let edges = object(&graph[name]["inputs"]["drvs"])?;
    if !edges.keys().any(|d| hashes.contains_key(d.as_str())) {
        return Ok(None);
    }
    let mut references = BTreeMap::new();
    let mut normalized = Vec::new();
    for (drv, edge) in edges {
        if let Some(hash) = hashes.get(drv.as_str()) {
            normalized.push(json!(["normalized", hash, edge]).to_string());
            for (output, info) in object(&graph[drv]["outputs"])? {
                references.insert(output_basename(info)?, json!([hash, output]));
            }
        } else {
            normalized.push(json!(["original", drv, edge]).to_string());
        }
    }
    normalized.sort();
    let mut node = graph[name].clone();
    node["inputs"]["drvs"] = Value::Null;
    // The check's own output paths also change with its input addresses.
    for (output, info) in object(&graph[name]["outputs"])? {
        references.insert(output_basename(info)?, json!(["self", output]));
        node["outputs"][output]["path"] = Value::Null;
    }
    // Literal NUL cannot occur in serialized JSON. Delimit substitutions so
    // a script containing a literal hash cannot impersonate a store reference.
    let mut text = node.to_string();
    for (path, symbol) in references.iter().rev() {
        text = text.replace(path, &format!("\0{symbol}\0"));
    }
    Ok(Some(digest(&json!([normalized, text]))))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(edit: u32, nar: &str, script: &str, wrapped: bool, system: &str) -> String {
        let edit = format!("{edit:032}");
        let mut graph = json!({});
        let mut child = "".to_owned();
        for name in ["server", "wrapper", "check"] {
            if !wrapped && name == "wrapper" {
                continue;
            }
            let drv = format!("{edit}-{name}.drv");
            let mut inputs = json!({});
            if !child.is_empty() {
                inputs[&child] = json!({"outputs":["out"]});
            }
            let src = match name {
                "server" => &edit,
                "check" => script,
                _ => "wrapper",
            };
            graph[&drv] = json!({"inputs":{"drvs":inputs,"srcs":[src]},"outputs":{"out":{"path":format!("{edit}-{name}")}},
 "env":{"out":format!("/nix/store/{edit}-{name}"),"cmd":format!("run /nix/store/{}",child.trim_end_matches(".drv"))}});
            child = drv;
        }
        key(
            system,
            "runtime",
            &child,
            &graph,
            &BTreeMap::from([(
                format!("{edit}-server.drv"),
                BTreeMap::from([("out".into(), nar.into())]),
            )]),
        )
        .unwrap()
    }
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-002"))]
    fn cutoff_ignores_upstream_comments() {
        assert_eq!(
            fixture(1, "a", "test", false, "linux"),
            fixture(2, "a", "test", false, "linux")
        );
    }
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-003"))]
    fn cutoff_tracks_binary_bytes() {
        assert_ne!(
            fixture(1, "a", "test", false, "linux"),
            fixture(2, "b", "test", false, "linux")
        );
    }
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-004"))]
    fn cutoff_tracks_other_inputs() {
        assert_ne!(
            fixture(1, "a", "test", true, "linux"),
            fixture(1, "a", "new", true, "linux")
        );
    }
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-005"))]
    fn cutoff_normalizes_wrappers() {
        assert_eq!(
            fixture(1, "a", "test", true, "linux"),
            fixture(2, "a", "test", true, "linux")
        );
    }
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-006"))]
    fn cutoff_separates_systems() {
        assert_ne!(
            fixture(1, "a", "test", false, "linux"),
            fixture(1, "a", "test", false, "darwin")
        );
    }
}

#[cfg(test)]
mod closure_tests {
    use super::*;

    fn closure(sibling: &str, shared: &str) -> Value {
        let mut graph = json!({});
        for (name, dependencies) in [
            (shared, vec![]),
            (sibling, vec![]),
            ("server", vec![shared]),
            ("system", vec!["server", sibling, shared]),
            ("vm", vec!["system"]),
            ("check", vec!["vm"]),
        ] {
            let mut edges = json!({});
            for dep in dependencies {
                edges[dep] = json!({"outputs":["out"]});
            }
            graph[name] = json!({"inputs":{"drvs":edges},"outputs":{"out":{"path":format!("{:032}-{name}",0)}}});
        }
        graph
    }

    fn packages() -> Boundaries {
        serde_json::from_value(json!({"server":{"out":"binary"}})).unwrap()
    }

    fn compute(graph: &Value, packages: &Boundaries) -> Result<String, String> {
        key("linux", "vm-test", "check", graph, packages)
    }

    fn vm_key(edit: u32, sibling: u32, prefix: &str) -> String {
        let mut graph = closure("fixture", "library");
        let server = format!("{edit:032}-server");
        let system = format!("{edit:032}-system");
        let tool = format!("{sibling:032}-tool");
        graph["server"]["outputs"]["out"]["path"] = json!(server);
        graph["fixture"]["outputs"]["out"]["path"] = json!(tool);
        graph["system"]["outputs"]["out"]["path"] = json!(system);
        graph["system"]["env"]["cmd"] = json!(format!("{tool}/bin/run {server}/bin/server"));
        graph["vm"]["env"]["cmd"] = json!(format!("{prefix}{system}/init"));
        compute(&graph, &packages()).unwrap()
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-024"))]
    fn vm_references_follow_content_across_store_address_changes() {
        for prefix in ["/nix/.ro-store/", "/custom/", ""] {
            assert_eq!(vm_key(1, 2, prefix), vm_key(3, 2, prefix));
        }
        assert_ne!(vm_key(1, 2, "/nix/.ro-store/"), vm_key(1, 2, "/custom/"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-004"))]
    fn vm_references_keep_unrelated_dependency_addresses() {
        let prefix = "/nix/.ro-store/";
        assert_ne!(vm_key(1, 2, prefix), vm_key(1, 3, prefix));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-004"))]
    fn wrapped_sibling_and_shared_edges_remain_input_addressed() {
        let hash = |s, l| compute(&closure(s, l), &packages()).unwrap();
        let original = hash("fixture", "library");
        assert_ne!(original, hash("edited", "library"));
        assert_ne!(original, hash("fixture", "edited"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-022"))]
    fn nested_package_changes_are_visible_through_outer_boundary() {
        let graph = closure("fixture", "library");
        let mut inputs = packages();
        inputs.insert(
            "system".into(),
            BTreeMap::from([("out".into(), "same".into())]),
        );
        let original = compute(&graph, &inputs).unwrap();
        inputs
            .get_mut("server")
            .unwrap()
            .insert("out".into(), "different".into());
        assert_ne!(original, compute(&graph, &inputs).unwrap());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-023"))]
    fn secondary_output_changes_also_invalidate_reuse() {
        let mut graph = closure("fixture", "library");
        graph["server"]["outputs"]["dev"] =
            json!({"path":"00000000000000000000000000000000-headers"});
        let mut inputs = packages();
        assert!(compute(&graph, &inputs).is_err());
        let mut hash = |dev: &str| {
            inputs
                .get_mut("server")
                .unwrap()
                .insert("dev".into(), dev.into());
            compute(&graph, &inputs).unwrap()
        };
        assert_ne!(hash("first"), hash("second"));
    }
}
