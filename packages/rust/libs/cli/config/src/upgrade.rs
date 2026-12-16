use bloomery_check_storage::{
    decisions::{
        EVALUATION_SUMMARY, ValidatedHealthBaseline, duration, encode, evaluation, fields, parse,
    },
    store::{atomic_replace, validate_destination},
};
use serde_json::Value;
use std::path::Path;

use crate::document;
use crate::error::ConfigError;
use crate::{DiffRecord, DiffStatus};
use bloomery_model::catalog;
use bloomery_model::config::CURRENT_CONFIG_VERSION;
use toml_edit::{DocumentMut, Item, Table};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VersionMigration {
    pub(crate) source_version: u32,
    pub(crate) target_version: u32,
}

/// Select any format migrations needed before recommendation changes.
pub(crate) fn migration(
    raw: Option<&toml::Value>,
) -> Result<Option<VersionMigration>, ConfigError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Some(version) = raw.as_table().and_then(|table| table.get("version")) else {
        return Err(ConfigError::failure(format!(
            "config.toml has no top-level version; set version = {CURRENT_CONFIG_VERSION}"
        )));
    };
    let Some(version) = version.as_integer() else {
        return Err(ConfigError::failure(format!(
            "config.toml version must be integer {CURRENT_CONFIG_VERSION}"
        )));
    };

    match version {
        1..=3 => Ok(Some(VersionMigration {
            source_version: version as u32,
            target_version: CURRENT_CONFIG_VERSION,
        })),
        version if version == i64::from(CURRENT_CONFIG_VERSION) => Ok(None),
        version => Err(ConfigError::failure(format!(
            "unsupported config format version {version}; supported version is {CURRENT_CONFIG_VERSION}"
        ))),
    }
}

fn ensure_table<'a>(table: &'a mut Table, key: &str) -> Result<&'a mut Table, ConfigError> {
    if !table.contains_key(key) {
        table.insert(key, Item::Table(Table::new()));
    }
    table
        .get_mut(key)
        .and_then(Item::as_table_mut)
        .ok_or_else(|| ConfigError::failure(format!("{key} is not a configuration table")))
}

fn move_root_table(
    document: &mut DocumentMut,
    source: &str,
    destination: &str,
) -> Result<(), ConfigError> {
    let Some(item) = document.as_table_mut().remove(source) else {
        return Ok(());
    };
    let build = ensure_table(document.as_table_mut(), "build")?;
    if build.contains_key(destination) {
        return Err(ConfigError::failure(format!(
            "cannot migrate [build.{destination}]: the destination already exists"
        )));
    }
    build.insert(destination, item);
    Ok(())
}

fn move_check_value(
    document: &mut DocumentMut,
    source: &str,
    destination: &str,
) -> Result<(), ConfigError> {
    let Some(checks) = document
        .as_table_mut()
        .get_mut("checks")
        .and_then(Item::as_table_mut)
    else {
        return Ok(());
    };
    let Some(value) = checks.remove(source) else {
        return Ok(());
    };
    let nested = ensure_table(checks, destination)?;
    if nested.contains_key("enable") {
        return Err(ConfigError::failure(format!(
            "cannot migrate checks.{source}: checks.{destination}.enable already exists"
        )));
    }
    nested.insert("enable", value);
    Ok(())
}

fn migrate_v1_layout(document: &mut DocumentMut) -> Result<(), ConfigError> {
    move_root_table(document, "toolchain", "toolchain")?;
    move_root_table(document, "profile", "profile")?;
    move_root_table(document, "flags", "flags")?;
    for (source, destination) in [
        ("crateCheck", "crates"),
        ("includePackageChecks", "packages"),
        ("throwOnOutOfDate", "lockFreshness"),
        ("workspaceDependencies", "workspaceDependencies"),
        ("noDefaultFeatures", "noDefaultFeatures"),
    ] {
        move_check_value(document, source, destination)?;
    }
    Ok(())
}

/// A codegen setting that format 3 keeps in a profile instead of a flag list.
#[derive(Debug, Clone, PartialEq)]
struct ProfileSetting {
    field: &'static str,
    value: toml::Value,
}

fn integer_or_string(value: &str) -> toml::Value {
    value.parse::<i64>().map_or_else(
        |_| toml::Value::String(value.to_owned()),
        toml::Value::Integer,
    )
}

/// Parse one rustc codegen option such as `opt-level=3`, `-O`, or `-g`.
fn profile_setting(option: &str) -> Option<ProfileSetting> {
    let setting = |field, value| Some(ProfileSetting { field, value });
    match option {
        "-O" => return setting("optLevel", toml::Value::Integer(2)),
        "-g" => return setting("debuginfo", toml::Value::Integer(2)),
        _ => {}
    }
    let (key, value) = option.split_once('=')?;
    match key {
        "opt-level" => setting("optLevel", integer_or_string(value)),
        "codegen-units" => setting("codegenUnits", integer_or_string(value)),
        "debuginfo" => setting("debuginfo", integer_or_string(value)),
        "overflow-checks" => match value {
            "y" | "yes" | "on" | "true" => setting("overflowChecks", toml::Value::Boolean(true)),
            "n" | "no" | "off" | "false" => setting("overflowChecks", toml::Value::Boolean(false)),
            _ => None,
        },
        _ => None,
    }
}

/// Remove profile-owned codegen flags from `build.flags.<list>`, returning the
/// settings they carried in order.
fn take_profile_settings(document: &mut DocumentMut, list: &str) -> Vec<ProfileSetting> {
    // TableLike lookups never insert placeholder entries for absent keys.
    let Some(array) = document
        .get_mut("build")
        .and_then(Item::as_table_like_mut)
        .and_then(|build| build.get_mut("flags"))
        .and_then(Item::as_table_like_mut)
        .and_then(|flags| flags.get_mut(list))
        .and_then(Item::as_array_mut)
    else {
        return Vec::new();
    };
    let flags = array
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>();
    let Some(flags) = flags else {
        return Vec::new();
    };

    let mut settings = Vec::new();
    let mut removed = Vec::new();
    let mut index = 0;
    while index < flags.len() {
        let flag = flags[index].as_str();
        let (option, width) = match flag {
            "-C" => match flags.get(index + 1) {
                Some(next) => (next.as_str(), 2),
                None => (flag, 1),
            },
            _ => (
                flag.strip_prefix("-C")
                    .map_or(flag, |rest| rest.trim_start()),
                1,
            ),
        };
        if let Some(setting) = profile_setting(option) {
            settings.push(setting);
            removed.extend(index..index + width);
        }
        index += width;
    }
    for index in removed.into_iter().rev() {
        array.remove(index);
    }
    settings
}

fn profile_has(document: &DocumentMut, profile: &str, field: &str) -> bool {
    document
        .get("build")
        .and_then(|build| build.get("profile"))
        .and_then(|profiles| profiles.get(profile))
        .and_then(|table| table.get(field))
        .is_some()
}

/// Set a profile field unless the configuration already sets it explicitly.
fn set_profile_default(
    document: &mut DocumentMut,
    profile: &str,
    setting: &ProfileSetting,
) -> Result<(), ConfigError> {
    if profile_has(document, profile, setting.field) {
        return Ok(());
    }
    let path = ["build", "profile", profile, setting.field].map(str::to_owned);
    document::set_value(document, &path, &setting.value)?;
    Ok(())
}

/// Format 3 moves codegen settings out of flag lists and into profiles.
/// `build.flags.rustc` fed release crates and binaries; its non-opt-level
/// settings also fed the dev profile. `build.flags.test` fed unit-test
/// harnesses, now compiled with the test profile. Clippy emits no code, so its
/// codegen flags are dropped.
fn migrate_v2_profile_flags(document: &mut DocumentMut) -> Result<(), ConfigError> {
    for setting in take_profile_settings(document, "rustc") {
        let default_opt_level =
            setting.field == "optLevel" && setting.value == toml::Value::Integer(3);
        if !default_opt_level {
            set_profile_default(document, "release", &setting)?;
        }
        if setting.field != "optLevel" {
            set_profile_default(document, "dev", &setting)?;
        }
    }
    for setting in take_profile_settings(document, "test") {
        set_profile_default(document, "test", &setting)?;
    }
    take_profile_settings(document, "clippy");
    Ok(())
}

fn migrate_summary_paths(document: &mut DocumentMut) {
    for key in ["codeHealth", "testDuration"] {
        let Some(path) = document
            .get("checks")
            .and_then(|checks| checks.get(key))
            .and_then(|table| table.get("baseline"))
            .and_then(Item::as_str)
        else {
            continue;
        };
        if let Some(stem) = path.strip_suffix(".json") {
            let updated = toml_edit::value(format!("{stem}.toml"));
            document["checks"][key]["baseline"] = updated;
        }
    }
}

/// Rewrite older table layouts in place, one format step at a time,
/// preserving each configured value and its meaning.
pub(crate) fn apply_migration(
    document: &mut DocumentMut,
    migration: Option<VersionMigration>,
) -> Result<(), ConfigError> {
    let Some(migration) = migration else {
        return Ok(());
    };
    for version in migration.source_version..migration.target_version {
        match version {
            1 => migrate_v1_layout(document)?,
            2 => migrate_v2_profile_flags(document)?,
            3 => migrate_summary_paths(document),
            source_version => {
                return Err(ConfigError::failure(format!(
                    "no configuration migration is available from version {source_version}"
                )));
            }
        }
    }
    document::set_value(
        document,
        &["version".to_owned()],
        &toml::Value::Integer(i64::from(migration.target_version)),
    )?;
    Ok(())
}

/// Recommended catalog entries absent from the raw configuration.
pub(crate) fn missing_entries(raw: Option<&toml::Value>) -> Vec<&'static catalog::CatalogEntry> {
    catalog::recommended_entries()
        .filter(|entry| raw.is_none_or(|raw| catalog::raw_at(raw, entry.path).is_none()))
        .collect()
}

/// Add every absent recommended entry, returning the sorted added key paths.
pub(crate) fn apply(
    document: &mut DocumentMut,
    raw: Option<&toml::Value>,
) -> Result<Vec<String>, ConfigError> {
    let mut added = Vec::new();
    for entry in missing_entries(raw) {
        let value = document::recommended_toml(entry).expect("recommended entries have defaults");
        let path = entry
            .path
            .iter()
            .map(|segment| (*segment).to_owned())
            .collect::<Vec<_>>();
        document::set_value(document, &path, &value)?;
        added.push(entry.path.join("."));
    }
    added.sort();
    Ok(added)
}

/// Compare every catalogued key's recommendation with the current configuration.
pub(crate) fn diff(raw: Option<&toml::Value>) -> Vec<DiffRecord> {
    let mut records = catalog::CATALOG
        .iter()
        .map(|entry| {
            let recommended = document::recommended_toml(entry);
            let current = raw
                .and_then(|raw| catalog::raw_at(raw, entry.path))
                .cloned();
            let status = match (&recommended, &current) {
                (None, _) => DiffStatus::Unset,
                (Some(_), None) => DiffStatus::Absent,
                (Some(recommended), Some(current)) if recommended == current => DiffStatus::Equal,
                (Some(_), Some(_)) => DiffStatus::Differing,
            };
            DiffRecord {
                key: entry.path.join("."),
                recommended,
                current,
                status,
            }
        })
        .collect::<Vec<_>>();
    records.sort_by(|left, right| left.key.cmp(&right.key));
    records
}

use std::collections::BTreeMap;
fn health(value: &Value) -> Result<Value, String> {
    if value["schema_version"] != 4 {
        return bloomery_check_storage::decisions::health(value);
    }
    let scores = validate_legacy_health(value)?;
    bloomery_check_storage::decisions::health(&serde_json::json!({
        "schema_version":5,"algorithm_version":value["algorithm_version"],"policy":value["policy"],
        "crates":scores.crates,"workspace":scores.workspace_score_hundredths
    }))
}

fn validate_legacy_health(baseline: &Value) -> Result<ValidatedHealthBaseline, String> {
    fields(
        baseline,
        &[
            "schema_version",
            "algorithm_version",
            "policy",
            "crates",
            "workspace",
            "input_digest",
        ],
    )?;
    let digest = baseline
        .get("input_digest")
        .and_then(Value::as_str)
        .unwrap_or("");
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("baseline has an invalid input digest".to_owned());
    }
    let crate_records = baseline
        .get("crates")
        .and_then(Value::as_array)
        .ok_or_else(|| "baseline has no crate array".to_owned())?;
    let mut scores = BTreeMap::new();
    let mut total_sloc = 0_u128;
    let mut weighted_score = 0_u128;
    for crate_record in crate_records {
        let manifest = crate_record
            .get("manifest_path")
            .and_then(Value::as_str)
            .filter(|manifest| !manifest.is_empty())
            .ok_or_else(|| "baseline crate is missing manifest_path".to_owned())?;
        let sloc = crate_record
            .get("sloc")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("baseline crate '{manifest}' has no valid SLOC"))?;
        let raw_score = crate_record
            .get("overall_score")
            .ok_or_else(|| format!("baseline crate '{manifest}' has no overall score"))?;
        let score = parse_baseline_score(raw_score)
            .ok_or_else(|| format!("baseline crate '{manifest}' has an invalid overall score"))?;
        if (sloc == 0) != score.is_none() {
            return Err(format!(
                "baseline crate '{manifest}' has inconsistent score applicability"
            ));
        }
        total_sloc += u128::from(sloc);
        if let Some(score) = score {
            weighted_score += u128::from(score) * u128::from(sloc);
        }
        if scores.insert(manifest.to_owned(), score).is_some() {
            return Err(format!(
                "baseline has duplicate crate identity '{manifest}'"
            ));
        }
    }
    let derived_workspace_score = (weighted_score + total_sloc / 2)
        .checked_div(total_sloc)
        .map(|score| score as u16);
    let workspace = baseline
        .get("workspace")
        .ok_or_else(|| "baseline has no workspace summary".to_owned())?;
    if workspace.get("sloc").and_then(Value::as_u64) != u64::try_from(total_sloc).ok() {
        return Err("baseline workspace SLOC is inconsistent with crate rows".to_owned());
    }
    let workspace_score = parse_baseline_score(
        workspace
            .get("overall_score")
            .ok_or_else(|| "baseline workspace has no overall score".to_owned())?,
    )
    .ok_or_else(|| "baseline workspace score is invalid".to_owned())?;
    if workspace_score != derived_workspace_score {
        return Err("baseline workspace score is inconsistent with crate rows".to_owned());
    }
    Ok(ValidatedHealthBaseline {
        crates: scores,
        workspace_score_hundredths: workspace_score,
    })
}

fn parse_baseline_score(value: &Value) -> Option<Option<u16>> {
    if value.is_null() {
        return Some(None);
    }
    let score = value.as_f64()?;
    let hundredths = (score * 100.0).round();
    if !score.is_finite()
        || !(0.0..=100.0).contains(&score)
        || (score * 100.0 - hundredths).abs() > 1e-7
    {
        return None;
    }
    Some(Some(hundredths as u16))
}

#[cfg(test)]
mod health_baseline_tests {
    use super::validate_legacy_health;
    use serde_json::{Value, json};

    fn valid_snapshot() -> Value {
        json!({
            "schema_version": 4,
            "algorithm_version": 2,
            "input_digest": "a".repeat(64),
            "policy": {
                "scoring": {
                    "cyclomaticLimit": 10,
                    "crateSlocLimit": 1500,
                    "weights": {
                        "complexity": 25,
                        "size": 20,
                        "nesting": 10,
                        "duplication": 15,
                        "crateSize": 30
                    }
                },
                "selection": {"include": "production"}
            },
            "crates": [{
                "manifest_path": "crates/demo/Cargo.toml",
                "sloc": 10,
                "overall_score": 100.0
            }],
            "workspace": {
                "sloc": 10,
                "overall_score": 100.0
            }
        })
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-008"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-HEALTH-047"))]
    fn baseline_validation_rejects_duplicate_and_inconsistent_records() {
        let valid = valid_snapshot();
        let baseline = validate_legacy_health(&valid).expect("valid baseline");
        assert_eq!(
            baseline.crates,
            [("crates/demo/Cargo.toml".into(), Some(10000))].into()
        );
        assert_eq!(baseline.workspace_score_hundredths, Some(10_000));

        let mut duplicate = valid.clone();
        let original = duplicate["crates"][0].clone();
        duplicate["crates"]
            .as_array_mut()
            .expect("crate array")
            .push(original);
        assert_eq!(
            validate_legacy_health(&duplicate).expect_err("duplicate identity"),
            "baseline has duplicate crate identity 'crates/demo/Cargo.toml'"
        );

        let mut invalid_score = valid.clone();
        invalid_score["crates"][0]["overall_score"] = json!(100.01);
        assert_eq!(
            validate_legacy_health(&invalid_score).expect_err("out-of-range score"),
            "baseline crate 'crates/demo/Cargo.toml' has an invalid overall score"
        );

        let mut inconsistent_crate = valid.clone();
        inconsistent_crate["crates"][0]["sloc"] = json!(0);
        assert_eq!(
            validate_legacy_health(&inconsistent_crate)
                .expect_err("inconsistent score applicability"),
            "baseline crate 'crates/demo/Cargo.toml' has inconsistent score applicability"
        );

        let mut inconsistent_workspace = valid.clone();
        inconsistent_workspace["workspace"]["overall_score"] = json!(99.99);
        assert_eq!(
            validate_legacy_health(&inconsistent_workspace)
                .expect_err("inconsistent workspace score"),
            "baseline workspace score is inconsistent with crate rows"
        );
    }
}

// serde_json::Value alone silently accepts duplicate object keys.
fn parse_json(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    use serde::{
        Deserialize,
        de::{Error, MapAccess, SeqAccess, Visitor},
    };
    struct Unique(Value);
    struct Reader;
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(Reader)
        }
    }
    impl<'de> Visitor<'de> for Reader {
        type Value = Unique;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("JSON without duplicate keys")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique, A::Error> {
            let mut obj = serde_json::Map::new();
            while let Some(key) = map.next_key::<String>()? {
                if obj.contains_key(&key) {
                    return Err(A::Error::custom(format!("duplicate key {key}")));
                }
                obj.insert(key, map.next_value::<Unique>()?.0);
            }
            Ok(Unique(Value::Object(obj)))
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Unique, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element::<Unique>()? {
                items.push(item.0)
            }
            Ok(Unique(Value::Array(items)))
        }
        fn visit_unit<E>(self) -> Result<Unique, E> {
            Ok(Unique(Value::Null))
        }
        fn visit_str<E>(self, v: &str) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_bool<E>(self, v: bool) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_f64<E>(self, v: f64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
    }
    serde_json::from_slice::<Unique>(bytes).map(|v| v.0)
}

#[derive(Default, Debug)]
pub(crate) struct MigrationReport {
    pub files: Vec<String>,
    pub needs_sync: bool,
}

pub(crate) fn summaries(
    root: &Path,
    timing: &str,
    floors: &str,
    write: bool,
) -> Result<MigrationReport, String> {
    let mut report = MigrationReport::default();
    let mut changes = Vec::new();
    let mut destinations = std::collections::BTreeSet::new();

    for (name, project) in [
        (timing, duration as fn(&Value) -> Result<Value, String>),
        (EVALUATION_SUMMARY, evaluation),
        (floors, health),
    ] {
        let target = name
            .strip_suffix(".json")
            .map(|stem| format!("{stem}.toml"))
            .unwrap_or_else(|| name.to_owned());
        let path = validate_destination(root, &target, &Value::Null, &Value::Null)?;
        if !destinations.insert(path.clone()) {
            return Err("decision paths must be distinct".into());
        }
        let old = super::legacy_summary(Path::new(&target));
        let legacy = validate_destination(root, old.to_str().unwrap(), &Value::Null, &Value::Null)?;
        let read = |file: &Path| match std::fs::read(file) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", file.display())),
        };
        let current = read(&path)?;
        let previous = if legacy == path { None } else { read(&legacy)? };
        let convert = |input: Result<Value, String>, file: &str| {
            input
                .and_then(|v| project(&v))
                .and_then(|v| encode(&v))
                .map_err(|e| format!("{file}: {e}"))
        };
        let mut output = current
            .as_deref()
            .map(|bytes| {
                let value = if bytes.trim_ascii_start().starts_with(b"{") {
                    parse_json(bytes).map_err(|e| e.to_string())
                } else {
                    parse(bytes)
                };
                convert(value, &target)
            })
            .transpose()?;
        if let Some(bytes) = &previous {
            let migrated = convert(
                parse_json(bytes).map_err(|e| e.to_string()),
                old.to_str().unwrap(),
            )?;
            if output.as_ref().is_some_and(|v| *v != migrated) {
                return Err(format!("{} and {target} disagree", old.display()));
            }
            output = Some(migrated);
        }
        if previous.is_some() || current != output {
            changes.push((
                target,
                path,
                output.filter(|bytes| Some(bytes) != current.as_ref()),
                previous.map(|_| legacy),
            ));
        }
    }
    let lock = validate_destination(root, "bloomery.lock", &Value::Null, &Value::Null)?;
    if !destinations.insert(lock.clone()) {
        return Err("decision paths must not overlap bloomery.lock".into());
    }
    if lock.is_file() {
        let input = std::fs::read(&lock).map_err(|e| e.to_string())?;
        match std::str::from_utf8(&input).ok().and_then(|text| {
            bloomery_lockfile::compact_lock(
                text,
                &std::fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default(),
            )
            .ok()
        }) {
            Some(output) if input != output => {
                changes.push(("bloomery.lock".into(), lock, Some(output), None))
            }
            Some(_) => (),
            None => report.needs_sync = true,
        }
    }
    if write {
        for (_, path, bytes, _) in &changes {
            if let Some(bytes) = bytes {
                atomic_replace(path, bytes)?;
            }
        }
        for (_, _, _, old) in &changes {
            if let Some(path) = old {
                std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
    }
    report.files = changes.into_iter().map(|(name, ..)| name).collect();
    Ok(report)
}

#[cfg(test)]
mod decision_tests {
    use super::*;
    use bloomery_check_storage::{decisions::write, store};
    use serde_json::json;
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-001"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-006"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-005"))]
    fn duration_projection_keeps_other_systems() {
        let value = json!({"schema_version":1,"accepted_ms":{"nix:other:demo derivation":12,"nix:other:demo unit x test a":10},"measured_checks":["demo"]});
        assert_eq!(
            duration(&value).unwrap(),
            json!({"schema_version":1,"accepted_ms":{"nix:other:demo unit x test a":10}})
        );
        assert_eq!(
            parse_json(br#"{"accepted_ms":{"x":1,"x":2}}"#)
                .unwrap_err()
                .to_string(),
            "duplicate key x at line 1 column 25"
        );
        assert_eq!(
            duration(&json!({"schema_version":2})),
            Err("unsupported duration summary".into())
        );
    }
    #[cfg(test)]
    struct Cleanup(std::path::PathBuf);
    #[cfg(test)]
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-003"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-004"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-009"))]
    fn custom_path_upgrade_is_canonical_and_idempotent() {
        let root = std::env::temp_dir().join(format!("decision-upgrade-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _cleanup = Cleanup(root.clone());
        let path = root.join("old.json");
        let initial = r#"{"schema_version":1,"measured_checks":[],"accepted_ms":{}}"#;
        std::fs::write(&path, initial).unwrap();
        let run = |write| {
            summaries(&root, "old.json", "health.json", write)
                .unwrap()
                .files
        };
        assert_eq!(run(false), ["old.toml"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), initial);
        assert_eq!(run(true), ["old.toml"]);
        assert!(!path.exists());
        let path = path.with_extension("toml");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "schema_version = 1\n\n[ms]\n\n# end\n"
        );
        let time = path.metadata().unwrap().modified().unwrap();
        assert_eq!(run(true), Vec::<String>::new());
        assert_eq!(time, path.metadata().unwrap().modified().unwrap());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-009"))]
    fn custom_suffix_migrates_in_place() {
        let root = std::env::temp_dir().join(format!("custom-suffix-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _cleanup = Cleanup(root.clone());
        let sibling = root.join("times.json");
        std::fs::write(&sibling, "unrelated").unwrap();
        for name in ["times.data", "times"] {
            let path = root.join(name);
            std::fs::write(&path, r#"{"schema_version":1,"accepted_ms":{}}"#).unwrap();
            assert_eq!(
                summaries(&root, name, "health.toml", true).unwrap().files,
                [name]
            );
            assert_eq!(
                store::read_summary(&path).unwrap(),
                Some(json!({"schema_version":1,"accepted_ms":{}}))
            );
            assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "unrelated");
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-013"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-020"))]
    fn current_schema_layout_upgrades_once() {
        let root = std::env::temp_dir().join(format!("decision-layout-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _cleanup = Cleanup(root.clone());
        let path = root.join("duration.json");
        let value = json!({"schema_version":1,"accepted_ms":{"nix:s:a test":10,"nix:s:b test":20}});
        std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let run = |write| {
            summaries(&root, "duration.json", "health.json", write)
                .unwrap()
                .files
        };
        assert_eq!(run(false), ["duration.toml"]);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(run(true), ["duration.toml"]);
        assert!(!path.exists());
        assert_eq!(
            store::read_summary(&path.with_extension("toml")).unwrap(),
            Some(value)
        );
        assert!(run(true).is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-004"))]
    fn summary_round_trip_and_timings() {
        use std::{fs, hint::black_box, time::Instant};
        let bench = std::env::var_os("BLOOMERY_BENCH_SUMMARIES").is_some();
        let root = std::env::temp_dir().join(format!("decision-bench-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let _cleanup = Cleanup(root.clone());
        let elapsed = |run: &mut dyn FnMut()| {
            let mut times = Vec::new();
            for _ in 0..if bench { 11 } else { 1 } {
                let start = Instant::now();
                run();
                times.push(start.elapsed().as_secs_f64() * 1000.);
            }
            times.sort_by(f64::total_cmp);
            times[times.len() / 2]
        };
        for &n in if bench { &[300, 5000][..] } else { &[3][..] } {
            let mut docs = [
                json!({"schema_version":5,"algorithm_version":2,"workspace":9444,"policy":{"scoring":{"ratio":0.02,"weight":20.0},"selection":{"members":null}},"crates":{}}),
                json!({"schema_version":2,"checks":{}}),
                json!({"schema_version":1,"accepted_ms":{}}),
            ];
            for i in 0..n {
                docs[0]["crates"][format!("packages/rust/libs/crate-{i:05}/Cargo.toml")] =
                    json!(9000 + i % 1001);
                docs[1]["checks"][format!("nix:x86_64-linux:crate-{i:05}:test")] =
                    json!({"accepted":{"allocated_bytes":400000000+i,"thunks":3000000+i}});
                docs[2]["accepted_ms"]
                    [format!("nix:x86_64-linux:crate-{i:05} unit \"lib\" test case")] =
                    json!(60000 + i);
            }
            for legacy in [true, false] {
                let serialize = |doc: &Value| {
                    if legacy {
                        let text = serde_json::to_string_pretty(doc)
                            .unwrap()
                            .replace(",\n    \"", ",\n\n    \"");
                        (text + "\n").into_bytes()
                    } else {
                        encode(doc).unwrap()
                    }
                };
                let deserialize = |bytes: &[u8]| {
                    if legacy {
                        parse_json(bytes).unwrap()
                    } else {
                        parse(bytes).unwrap()
                    }
                };
                let paths = ["health", "eval", "duration"].map(|key| {
                    root.join(key)
                        .with_extension(if legacy { "json" } else { "toml" })
                });
                for (doc, path) in docs.iter().zip(&paths) {
                    let bytes = serialize(doc);
                    assert_eq!(deserialize(&bytes), *doc);
                    atomic_replace(path, &bytes).unwrap();
                    let read = elapsed(&mut || {
                        black_box(deserialize(&bytes));
                    });
                    let write = elapsed(&mut || {
                        black_box(serialize(doc));
                    });
                    eprintln!(
                        "{n} {} read {read:.3} write {write:.3} ms",
                        path.file_name().unwrap().to_string_lossy()
                    );
                }
                for publish in [false, true] {
                    let phase = elapsed(&mut || {
                        for (index, path) in paths.iter().enumerate() {
                            let value = if legacy {
                                deserialize(&fs::read(path).unwrap())
                            } else {
                                store::read_summary(path).unwrap().unwrap()
                            };
                            let projected = match index {
                                0 => health(&value),
                                1 => evaluation(&value),
                                _ => duration(&value),
                            }
                            .unwrap();
                            if publish {
                                let mut updated = projected;
                                let field = match index {
                                    0 => &mut updated["workspace"],
                                    1 => {
                                        &mut updated["checks"]["nix:x86_64-linux:crate-00000:test"]
                                            ["accepted"]["thunks"]
                                    }
                                    _ => {
                                        &mut updated["accepted_ms"][r#"nix:x86_64-linux:crate-00000 unit "lib" test case"#]
                                    }
                                };
                                *field = json!(field.as_u64().unwrap() + 1);
                                atomic_replace(path, &serialize(&updated)).unwrap();
                            } else {
                                assert_eq!(projected, docs[index]);
                            }
                        }
                    });
                    eprintln!("{n} legacy={legacy} publish={publish} check phase {phase:.3} ms");
                }
                for path in paths {
                    fs::remove_file(path).unwrap();
                }
            }
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-014"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-016"))]
    fn conflicting_legacy_file_blocks_reads_and_upgrade() {
        let root = std::env::temp_dir().join(format!("decision-conflict-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _cleanup = Cleanup(root.clone());
        let path = root.join("duration.toml");
        let original = json!({"schema_version":1,"accepted_ms":{}});
        write(&path, &original).unwrap();
        let old = path.with_extension("json");
        std::fs::write(
            &old,
            r#"{"schema_version":1,"accepted_ms":{"nix:s:id test":9}}"#,
        )
        .unwrap();
        assert_eq!(
            store::read_summary(&path).unwrap_err(),
            format!(
                "legacy summary {} found. Run bloomery config upgrade",
                old.display()
            )
        );
        assert_eq!(
            summaries(&root, "duration.toml", "health.toml", true).unwrap_err(),
            "duration.json and duration.toml disagree"
        );
        assert!(old.exists());
        assert_eq!(parse(&std::fs::read(path).unwrap()).unwrap(), original);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-007"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-008"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-013"))]
    fn migrate_legacy_health_and_evaluation_together() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("legacy-decisions-{}", std::process::id()));
        fs::create_dir_all(root.join(".bloomery")).unwrap();
        let _cleanup = Cleanup(root.clone());
        let health_path = root.join("scores.toml");
        let eval_path = root.join(EVALUATION_SUMMARY);
        let baseline = json!({"schema_version":4,"algorithm_version":2,"input_digest":"a".repeat(64),
        "policy":{"selection":{"members":null},"scoring":{"ratio":0.02}},
        "workspace":{"sloc":5,"overall_score":97.5},"crates":[
            {"manifest_path":"x/Cargo.toml","sloc":5,"overall_score":97.5},
            {"manifest_path":"y/Cargo.toml","sloc":0,"overall_score":null}
        ]});
        let costs = json!({"schema_version":1,"plans":{},"checks":{
            "nix:s:a":{"accepted":{"thunks":44},"cpu_ms":90},
            "nix:s:b":{"accepted":{}}
        }});
        fs::write(
            health_path.with_extension("json"),
            serde_json::to_string_pretty(&baseline).unwrap(),
        )
        .unwrap();
        fs::write(eval_path.with_extension("json"), costs.to_string()).unwrap();
        let run = || {
            summaries(&root, "duration.toml", "scores.toml", true)
                .unwrap()
                .files
        };
        assert_eq!(run(), [EVALUATION_SUMMARY, "scores.toml"]);
        assert!(run().is_empty());
        for path in [&health_path, &eval_path] {
            assert!(!path.with_extension("json").exists());
        }
        let floors = store::read_summary(&health_path).unwrap().unwrap();
        assert_eq!(
            floors["crates"],
            json!({"x/Cargo.toml":9750,"y/Cargo.toml":null})
        );
        assert_eq!(floors["policy"], baseline["policy"]);
        assert_eq!(
            store::read_summary(&eval_path).unwrap().unwrap()["checks"],
            json!({"nix:s:a":{"accepted":{"thunks":44}}})
        );
    }
}
