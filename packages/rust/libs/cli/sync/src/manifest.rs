//! Canonical lock inputs. Keep in sync with lib/workspace/manifest-hash.nix.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) fn read(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn select(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|&key| Some((key.to_owned(), value.get(key)?.clone())))
            .collect(),
    )
}

fn inherit(fields: &mut Value, defaults: &Value) {
    if let Some(fields) = fields.as_object_mut() {
        for (key, value) in fields {
            if value["workspace"] == true {
                *value = serde_json::json!([value, defaults[key.as_str()]]);
            }
        }
    }
}

fn dependencies(table: &mut Value, workspace: &Value) {
    for key in [
        "dependencies",
        "dev-dependencies",
        "build-dependencies",
        "dev_dependencies",
        "build_dependencies",
    ] {
        if let Some(deps) = table.get_mut(key) {
            inherit(deps, &workspace["dependencies"]);
        }
    }
}

pub(super) fn hash(root: &Value, manifest: &Value) -> String {
    let workspace = &root["workspace"];
    let mut input = select(
        manifest,
        &[
            "features",
            "lib",
            "bin",
            "dependencies",
            "dev-dependencies",
            "build-dependencies",
            "dev_dependencies",
            "build_dependencies",
            "target",
        ],
    );
    input["package"] = select(
        &manifest["package"],
        &[
            "name",
            "version",
            "edition",
            "license",
            "license-file",
            "links",
            "build",
            "autobins",
            "autolib",
            "resolver",
        ],
    );
    inherit(&mut input["package"], &workspace["package"]);
    dependencies(&mut input, workspace);
    if let Some(targets) = input.get_mut("target").and_then(Value::as_object_mut) {
        for target in targets.values_mut() {
            dependencies(target, workspace);
        }
    }
    format!("{:x}", Sha256::digest(input.to_string().as_bytes()))
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SYNC-LOCKS-054"))]
fn fingerprint_tracks_inherited_and_local_resolution_inputs() {
    let root =
        serde_json::json!({"workspace":{"dependencies":{"dep":"1"},"package":{"edition":"2021"}}});
    let member = serde_json::json!({"package":{"name":"app","edition":{"workspace":true}},"dependencies":{"dep":{"workspace":true}}});
    let base = hash(&root, &member);
    for field in ["/workspace/dependencies/dep", "/workspace/package/edition"] {
        let mut changed = root.clone();
        *changed.pointer_mut(field).unwrap() = "2".into();
        assert_ne!(hash(&changed, &member), base);
    }
    for (key, value) in [
        ("optional", true.into()),
        ("default-features", false.into()),
        ("features", serde_json::json!(["extra"])),
    ] {
        let mut changed = member.clone();
        changed["dependencies"]["dep"][key] = value;
        assert_ne!(hash(&root, &changed), base);
    }
    let mut unrelated = member.clone();
    unrelated["profile"] = serde_json::json!({"release":{"debug":true}});
    assert_eq!(hash(&root, &unrelated), base);
}
