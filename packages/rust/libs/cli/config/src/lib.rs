mod document;
mod error;
mod upgrade;
use bloomery_summary::legacy_summary;

pub use error::{ConfigError, ConfigErrorKind};

use bloomery_cli_types::ConfigOperation;
use bloomery_config_model::catalog::{self, KeySpec};
use bloomery_config_model::config::parse_contents;
use serde::Serialize;
use std::fs;
use std::path::Path;
use toml_edit::DocumentMut;

/// Repository-relative location of the configuration file.
pub const CONFIG_RELATIVE_PATH: &str = ".bloomery/config.toml";

/// One catalogued key with its effective value and origin.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeyRecord {
    pub key: String,
    pub value: Option<toml::Value>,
    pub configured: bool,
    pub recommended: bool,
}

/// Relationship between a recommended default and the current value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Equal,
    Differing,
    Absent,
    Unset,
}

/// One recommendation comparison for `upgrade --diff`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiffRecord {
    pub key: String,
    pub recommended: Option<toml::Value>,
    pub current: Option<toml::Value>,
    pub status: DiffStatus,
}

/// Advisory condition reported alongside a successful result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigWarning {
    Decisions(String),
    MissingFlake,
    MissingConfig { path: String },
    CreatedConfig { path: String },
}

/// Command-specific result.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum ConfigOutcome {
    Get {
        key: KeyRecord,
    },
    List {
        keys: Vec<KeyRecord>,
    },
    Set {
        key: String,
        value: toml::Value,
        changed: bool,
    },
    Unset {
        key: String,
        removed: bool,
        changed: bool,
    },
    Upgrade {
        #[serde(skip_serializing_if = "Option::is_none")]
        source_version: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target_version: Option<u32>,
        added: Vec<String>,
        upgraded_files: Vec<String>,
        needs_sync: bool,
        written: bool,
        differences: Vec<DiffRecord>,
    },
    Document {
        documented: Vec<String>,
        written: bool,
    },
}

/// Successful result plus any warnings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConfigReport {
    pub warnings: Vec<ConfigWarning>,
    pub outcome: ConfigOutcome,
}

impl ConfigReport {
    /// Prepend warnings gathered at the CLI boundary.
    pub fn prepend_warnings(&mut self, mut warnings: Vec<ConfigWarning>) {
        warnings.append(&mut self.warnings);
        self.warnings = warnings;
    }
}

enum Resolved {
    Get(KeySpec),
    Set(KeySpec, toml::Value),
    Unset(KeySpec),
    List(Option<String>),
    Upgrade { dry_run: bool, diff: bool },
    Document,
}

impl Resolved {
    fn is_mutating(&self) -> bool {
        match self {
            Self::Set(..) | Self::Unset(..) | Self::Document => true,
            Self::Upgrade { dry_run, diff } => !dry_run && !diff,
            Self::Get(_) | Self::List(_) => false,
        }
    }
}

fn entry_path(entry: &KeySpec) -> Vec<String> {
    entry.path.clone()
}

fn path_refs(path: &[String]) -> Vec<&str> {
    path.iter().map(String::as_str).collect()
}

fn resolve(operation: &ConfigOperation) -> Result<Resolved, ConfigError> {
    Ok(match operation {
        ConfigOperation::Get { key } => {
            let parts = document::parse_key(key)?;
            Resolved::Get(document::lookup_entry(&parts)?)
        }
        ConfigOperation::Set { key, value } => {
            let parts = document::parse_key(key)?;
            let entry = document::lookup_entry(&parts)?;
            let parsed = document::parse_value(&entry, value)?;
            Resolved::Set(entry, parsed)
        }
        ConfigOperation::Unset { key } => {
            let parts = document::parse_key(key)?;
            Resolved::Unset(document::lookup_entry(&parts)?)
        }
        ConfigOperation::List { prefix } => Resolved::List(prefix.clone()),
        ConfigOperation::Upgrade { dry_run, diff } => {
            if *dry_run && *diff {
                return Err(ConfigError::usage(
                    "--dry-run and --diff are mutually exclusive",
                ));
            }
            Resolved::Upgrade {
                dry_run: *dry_run,
                diff: *diff,
            }
        }
        ConfigOperation::Document => Resolved::Document,
    })
}

fn record(entry: &KeySpec, raw: Option<&toml::Value>) -> KeyRecord {
    let path = path_refs(&entry.path);
    KeyRecord {
        key: document::display_key(&entry.path),
        value: catalog::effective_value(raw, &path),
        configured: raw.and_then(|raw| catalog::raw_at(raw, &path)).is_some(),
        recommended: entry.recommended.is_some(),
    }
}

fn publish_checked(config_path: &Path, document: &DocumentMut) -> Result<(), ConfigError> {
    let candidate = document.to_string();
    parse_contents(&candidate, config_path).map_err(ConfigError::from_diagnostic)?;
    document::publish(config_path, &candidate)
}

fn editable_document(contents: Option<&str>) -> Result<DocumentMut, ConfigError> {
    match contents {
        Some(contents) => document::parse_document(contents),
        None => Ok(document::new_config_document()),
    }
}

fn config_upgrade_outcome(
    config_path: &Path,
    contents: Option<&str>,
    raw: Option<&toml::Value>,
    exists: bool,
    dry_run: bool,
    diff: bool,
) -> Result<ConfigOutcome, ConfigError> {
    let migration = upgrade::migration(raw)?;
    let mut document = match contents {
        Some(contents) => document::parse_document(contents)?,
        None => document::new_config_document(),
    };
    upgrade::apply_migration(&mut document, migration)?;
    let migrated_contents = document.to_string();
    let migrated_raw = if exists {
        Some(
            toml::from_str::<toml::Value>(&migrated_contents).map_err(|error| {
                ConfigError::failure(format!("Unable to parse migrated configuration: {error}"))
            })?,
        )
    } else {
        None
    };

    // Validate the migrated layout before reporting or publishing it.
    parse_contents(&migrated_contents, config_path).map_err(ConfigError::from_diagnostic)?;

    if diff {
        return Ok(ConfigOutcome::Upgrade {
            source_version: migration.map(|migration| migration.source_version),
            target_version: migration.map(|migration| migration.target_version),
            added: Vec::new(),
            upgraded_files: Vec::new(),
            needs_sync: false,
            written: false,
            differences: upgrade::diff(migrated_raw.as_ref()),
        });
    }

    let mut added = upgrade::missing_entries(migrated_raw.as_ref())
        .into_iter()
        .map(|entry| entry.path.join("."))
        .collect::<Vec<_>>();
    added.sort();
    let created = !exists;
    let written = if !dry_run && (!added.is_empty() || created || migration.is_some()) {
        upgrade::apply(&mut document, migrated_raw.as_ref())?;
        publish_checked(config_path, &document)?;
        true
    } else {
        upgrade::apply(&mut document, migrated_raw.as_ref())?;
        parse_contents(&document.to_string(), config_path).map_err(ConfigError::from_diagnostic)?;
        false
    };

    Ok(ConfigOutcome::Upgrade {
        source_version: migration.map(|migration| migration.source_version),
        target_version: migration.map(|migration| migration.target_version),
        added,
        upgraded_files: Vec::new(),
        needs_sync: false,
        written,
        differences: Vec::new(),
    })
}

fn upgrade_decisions(
    root: &Path,
    raw: Option<&toml::Value>,
    write: bool,
) -> Result<upgrade::MigrationReport, ConfigError> {
    if !root.exists() {
        return Ok(Default::default());
    }
    let path = |key| {
        catalog::effective_value(raw, &["checks", key, "baseline"])
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or_else(|| ConfigError::failure("invalid decision path"))
    };
    let timing = path("testDuration")?;
    let floors = path("codeHealth")?;

    upgrade::summaries(root, &timing, &floors, write)
        .map_err(|error| ConfigError::failure(format!("{error}. Repair the decision file or restore it from version control, then rerun bloomery config upgrade.")))
}

fn upgrade_workspace(
    root: &Path,
    contents: Option<&str>,
    raw: Option<&toml::Value>,
    exists: bool,
    dry_run: bool,
    diff: bool,
    warnings: &mut Vec<ConfigWarning>,
) -> Result<ConfigOutcome, ConfigError> {
    let migrate = |write| upgrade_decisions(root, raw, write);
    let preview = migrate(false)?;
    if preview.needs_sync {
        warnings.push(ConfigWarning::Decisions(
            "Left bloomery.lock unchanged. After upgrading, run bloomery sync to regenerate it."
                .into(),
        ));
    }
    let mut result = config_upgrade_outcome(
        &root.join(CONFIG_RELATIVE_PATH),
        contents,
        raw,
        exists,
        dry_run,
        diff,
    )?;
    if let ConfigOutcome::Upgrade {
        written,
        upgraded_files,
        needs_sync,
        ..
    } = &mut result
    {
        if !preview.files.is_empty() && !dry_run && !diff {
            migrate(true)?;
            *written = true;
        }
        *upgraded_files = preview.files;
        *needs_sync = preview.needs_sync;
    }
    if matches!(result, ConfigOutcome::Upgrade { written: true, .. }) {
        warnings.push(ConfigWarning::Decisions("Wall multiplier defaults to 3, binary CPU base is 4 × binaryMs, checkMs warns, and static exceptions include recorded keys. First measurements enforce limits immediately. After upgrading, run bloomery check --init-durations and bloomery check --init-eval-costs for enabled budgets. Review the version control diff.".into()));
    }
    Ok(result)
}

/// Execute one config command against the repository rooted at `root`.
pub fn run(root: &Path, operation: &ConfigOperation) -> Result<ConfigReport, ConfigError> {
    let resolved = resolve(operation)?;
    let config_path = root.join(CONFIG_RELATIVE_PATH);
    let mut warnings = Vec::new();

    let exists = config_path.is_file();
    let contents = if exists {
        Some(fs::read_to_string(&config_path).map_err(|error| {
            ConfigError::failure(format!("Unable to read configuration: {error}"))
        })?)
    } else {
        None
    };
    let raw = match (&contents, &resolved) {
        (Some(contents), Resolved::Upgrade { .. }) => {
            Some(toml::from_str::<toml::Value>(contents).map_err(|error| {
                ConfigError::failure(format!("Unable to parse configuration: {error}"))
            })?)
        }
        (Some(contents), _) => Some(
            parse_contents(contents, &config_path)
                .map_err(ConfigError::from_diagnostic)?
                .raw
                .expect("a parsed file retains its raw configuration"),
        ),
        (None, _) => None,
    };

    if !exists {
        if resolved.is_mutating() {
            warnings.push(ConfigWarning::CreatedConfig {
                path: CONFIG_RELATIVE_PATH.to_owned(),
            });
        } else {
            warnings.push(ConfigWarning::MissingConfig {
                path: CONFIG_RELATIVE_PATH.to_owned(),
            });
        }
    }

    let outcome = match &resolved {
        Resolved::Get(entry) => ConfigOutcome::Get {
            key: record(entry, raw.as_ref()),
        },
        Resolved::List(prefix) => {
            let mut keys = document::entries(raw.as_ref())
                .iter()
                .filter(|entry| {
                    prefix
                        .as_deref()
                        .is_none_or(|prefix| document::display_key(&entry.path).starts_with(prefix))
                })
                .map(|entry| record(entry, raw.as_ref()))
                .collect::<Vec<_>>();
            keys.sort_by(|left, right| left.key.cmp(&right.key));
            ConfigOutcome::List { keys }
        }
        Resolved::Set(entry, value) => {
            let mut document = editable_document(contents.as_deref())?;
            let changed = document::set_value(&mut document, &entry_path(entry), value)?;
            let created = !exists;
            if changed || created {
                publish_checked(&config_path, &document)?;
            }
            ConfigOutcome::Set {
                key: document::display_key(&entry.path),
                value: value.clone(),
                changed: changed || created,
            }
        }
        Resolved::Unset(entry) => {
            let mut document = editable_document(contents.as_deref())?;
            let removed = document::unset_value(&mut document, &entry_path(entry))?;
            let created = !exists;
            if removed || created {
                publish_checked(&config_path, &document)?;
            }
            ConfigOutcome::Unset {
                key: document::display_key(&entry.path),
                removed,
                changed: removed || created,
            }
        }
        Resolved::Upgrade { dry_run, diff } => upgrade_workspace(
            root,
            contents.as_deref(),
            raw.as_ref(),
            exists,
            *dry_run,
            *diff,
            &mut warnings,
        )?,
        Resolved::Document => {
            let mut document = editable_document(contents.as_deref())?;
            let documented = match raw.as_ref() {
                Some(raw) => document::document_values(&mut document, raw)?,
                None => Vec::new(),
            };
            let created = !exists;
            let changed = !documented.is_empty();
            if changed || created {
                publish_checked(&config_path, &document)?;
            }
            ConfigOutcome::Document {
                documented,
                written: changed || created,
            }
        }
    };

    Ok(ConfigReport { warnings, outcome })
}

#[cfg(test)]
mod tests {
    use super::{
        CONFIG_RELATIVE_PATH, ConfigErrorKind, ConfigOutcome, ConfigWarning, DiffStatus, run,
    };
    use bloomery_cli_types::ConfigOperation;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root() -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("bloomery-config-command-{suffix}"))
    }

    fn seed(root: &Path, contents: &str) {
        seed_raw(root, &format!("version = 4\n{contents}"));
    }

    fn seed_raw(root: &Path, contents: &str) {
        let path = root.join(CONFIG_RELATIVE_PATH);
        fs::create_dir_all(path.parent().expect("config parent")).expect("config dir");
        fs::write(&path, contents).expect("config contents");
    }

    fn contents(root: &Path) -> String {
        fs::read_to_string(root.join(CONFIG_RELATIVE_PATH)).expect("config read")
    }

    fn operation(operation: ConfigOperation) -> ConfigOperation {
        operation
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-COMMANDS-007"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-COMMANDS-012"))]
    fn mutating_command_creates_missing_configuration_with_warning() {
        let root = temp_root();
        let report = run(
            &root,
            &operation(ConfigOperation::Set {
                key: "checks.enable".to_owned(),
                value: "false".to_owned(),
            }),
        )
        .expect("set creates configuration");
        assert!(report.warnings.contains(&ConfigWarning::CreatedConfig {
            path: CONFIG_RELATIVE_PATH.to_owned()
        }));
        assert!(contents(&root).contains("version = 4"));
        assert!(contents(&root).contains("enable = false"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-COMMANDS-007"))]
    fn unset_and_document_create_versioned_configurations() {
        for operation in [
            ConfigOperation::Unset {
                key: "checks.enable".to_owned(),
            },
            ConfigOperation::Document,
        ] {
            let root = temp_root();
            run(&root, &operation).expect("mutator creates configuration");
            assert_eq!(contents(&root), "version = 4\n", "{operation:?}");
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-COMMANDS-007"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-018"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-007"))]
    fn mutations_reject_missing_or_unsupported_versions_without_writing() {
        let operations = [
            ConfigOperation::Set {
                key: "checks.enable".to_owned(),
                value: "false".to_owned(),
            },
            ConfigOperation::Unset {
                key: "checks.enable".to_owned(),
            },
            ConfigOperation::Document,
            ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            },
        ];

        for (index, operation) in operations.into_iter().enumerate() {
            let root = temp_root().join(index.to_string());
            let original = "checks.enable = true\n";
            seed_raw(&root, original);
            let error = run(&root, &operation).expect_err("missing version is rejected");
            assert!(error.message().contains("version = 4"), "{error}");
            assert_eq!(contents(&root), original);
            let _ = fs::remove_dir_all(root);
        }

        let root = temp_root();
        let original = "version = 0\nchecks.enable = true\n";
        seed_raw(&root, original);
        let error = run(
            &root,
            &ConfigOperation::Set {
                key: "checks.enable".to_owned(),
                value: "false".to_owned(),
            },
        )
        .expect_err("unsupported version is rejected");
        assert!(
            error
                .message()
                .contains("unsupported config format version")
        );
        assert_eq!(contents(&root), original);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-020"))]
    fn version_is_metadata_and_survives_config_edits() {
        let root = temp_root();
        seed_raw(
            &root,
            "version = 4 # preserve format comment\nchecks.enable = true\n",
        );

        let error = run(
            &root,
            &ConfigOperation::Get {
                key: "version".to_owned(),
            },
        )
        .expect_err("version is not an editable schema key");
        assert_eq!(error.kind(), ConfigErrorKind::Usage);

        run(
            &root,
            &ConfigOperation::Set {
                key: "checks.enable".to_owned(),
                value: "false".to_owned(),
            },
        )
        .expect("set");
        run(&root, &ConfigOperation::Document).expect("document");
        let after_edit = contents(&root);
        assert!(after_edit.contains("version = 4"), "{after_edit}");
        assert!(
            after_edit.contains("# preserve format comment"),
            "{after_edit}"
        );
        assert!(after_edit.contains("checks.enable = false"), "{after_edit}");

        run(
            &root,
            &ConfigOperation::Unset {
                key: "checks.enable".to_owned(),
            },
        )
        .expect("unset");
        let after_unset = contents(&root);
        assert!(after_unset.contains("version = 4"), "{after_unset}");
        assert!(
            after_unset.contains("# preserve format comment"),
            "{after_unset}"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-COMMANDS-008"))]
    fn config_operates_without_a_spec_tree() {
        let root = temp_root();
        let report = run(&root, &operation(ConfigOperation::List { prefix: None }))
            .expect("list without specs");
        assert!(matches!(report.outcome, ConfigOutcome::List { .. }));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-COMMANDS-013"))]
    fn read_only_command_does_not_create_configuration() {
        let root = temp_root();
        let report = run(
            &root,
            &operation(ConfigOperation::Get {
                key: "checks.enable".to_owned(),
            }),
        )
        .expect("get against defaults");
        assert!(report.warnings.contains(&ConfigWarning::MissingConfig {
            path: CONFIG_RELATIVE_PATH.to_owned()
        }));
        assert!(!root.join(CONFIG_RELATIVE_PATH).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-001"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-012"))]
    fn keys_resolve_against_the_schema_including_build_tables() {
        let root = temp_root();
        for key in [
            "checks.enable",
            "build.profile.release.optLevel",
            "build.toolchain.rustc",
            "flakes.tests-basic.path",
            "flakes.tests-basic.packages",
            "flakes.tests-basic.apps",
            "flakes.tests-basic.checks",
        ] {
            run(
                &root,
                &operation(ConfigOperation::Get {
                    key: key.to_owned(),
                }),
            )
            .unwrap_or_else(|error| panic!("{key}: {error}"));
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-002"))]
    fn unknown_keys_are_usage_errors() {
        let root = temp_root();
        let error = run(
            &root,
            &operation(ConfigOperation::Get {
                key: "checks.bogus".to_owned(),
            }),
        )
        .expect_err("unknown key");
        assert_eq!(error.kind(), ConfigErrorKind::Usage);
        assert!(!root.join(CONFIG_RELATIVE_PATH).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-003"))]
    fn values_are_parsed_by_schema_type() {
        let root = temp_root();
        run(
            &root,
            &operation(ConfigOperation::Set {
                key: "scanners.rust.paths".to_owned(),
                value: "[\"a/**/*.rs\", \"b/**/*.rs\"]".to_owned(),
            }),
        )
        .expect("list value");
        let report = run(
            &root,
            &operation(ConfigOperation::Get {
                key: "scanners.rust.paths".to_owned(),
            }),
        )
        .expect("get");
        match report.outcome {
            ConfigOutcome::Get { key } => {
                assert_eq!(
                    key.value,
                    Some(toml::Value::Array(vec![
                        toml::Value::String("a/**/*.rs".to_owned()),
                        toml::Value::String("b/**/*.rs".to_owned()),
                    ]))
                );
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-004"))]
    fn type_mismatches_are_usage_errors() {
        let root = temp_root();
        for (key, value) in [
            ("checks.enable", "yes"),
            ("scanners.rust.paths", "not-a-list"),
            ("build.profile.release.codegenUnits", "0"),
        ] {
            let error = run(
                &root,
                &operation(ConfigOperation::Set {
                    key: key.to_owned(),
                    value: value.to_owned(),
                }),
            )
            .expect_err("type mismatch");
            assert_eq!(error.kind(), ConfigErrorKind::Usage, "{key}");
        }
        assert!(!root.join(CONFIG_RELATIVE_PATH).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-005"))]
    fn get_reports_effective_value_and_origin() {
        let root = temp_root();
        seed(&root, "checks.enable = false\n");
        let report = run(
            &root,
            &operation(ConfigOperation::Get {
                key: "checks.enable".to_owned(),
            }),
        )
        .expect("get");
        match report.outcome {
            ConfigOutcome::Get { key } => {
                assert!(key.configured);
                assert_eq!(key.value, Some(toml::Value::Boolean(false)));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-006"))]
    fn get_uses_default_for_absent_keys() {
        let root = temp_root();
        seed(&root, "");
        let report = run(
            &root,
            &operation(ConfigOperation::Get {
                key: "checks.enable".to_owned(),
            }),
        )
        .expect("get");
        match report.outcome {
            ConfigOutcome::Get { key } => {
                assert!(!key.configured);
                assert!(key.recommended);
                assert_eq!(key.value, Some(toml::Value::Boolean(false)));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-007"))]
    fn list_enumerates_the_schema() {
        let root = temp_root();
        seed(&root, "checks.enable = false\n");
        let report = run(&root, &operation(ConfigOperation::List { prefix: None })).expect("list");
        match report.outcome {
            ConfigOutcome::List { keys } => {
                assert!(keys.iter().any(|key| key.key == "specs.dir"));
                assert!(keys.iter().any(|key| key.key == "build.unify"));
                let enable = keys
                    .iter()
                    .find(|key| key.key == "specs.enable")
                    .expect("specs.enable is listed");
                assert!(!enable.configured);
                assert!(!enable.recommended);
                assert!(
                    keys.iter()
                        .all(|key| key.configured == (key.key == "checks.enable"))
                );
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-008"))]
    fn list_filters_by_prefix() {
        let root = temp_root();
        seed(&root, "");
        let report = run(
            &root,
            &operation(ConfigOperation::List {
                prefix: Some("scanners.rust".to_owned()),
            }),
        )
        .expect("list");
        match report.outcome {
            ConfigOutcome::List { keys } => {
                assert!(!keys.is_empty());
                assert!(keys.iter().all(|key| key.key.starts_with("scanners.rust")));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let empty = run(
            &root,
            &operation(ConfigOperation::List {
                prefix: Some("does.not.exist".to_owned()),
            }),
        )
        .expect("list");
        assert_eq!(empty.outcome, ConfigOutcome::List { keys: Vec::new() });
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-009"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-010"))]
    fn set_upserts_leaves_and_creates_parents() {
        let root = temp_root();
        seed(&root, "");
        run(
            &root,
            &operation(ConfigOperation::Set {
                key: "checks.enable".to_owned(),
                value: "false".to_owned(),
            }),
        )
        .expect("first set");
        run(
            &root,
            &operation(ConfigOperation::Set {
                key: "checks.enable".to_owned(),
                value: "true".to_owned(),
            }),
        )
        .expect("upsert");
        assert!(contents(&root).contains("enable = true"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-011"))]
    fn mutations_preserve_comments_and_unrelated_formatting() {
        let root = temp_root();
        seed(
            &root,
            "# keep me\n\n[checks]\nenable = true   # trailing\n\n[checks.lockFreshness]\nenable = false\n",
        );
        run(
            &root,
            &operation(ConfigOperation::Set {
                key: "checks.packages.enable".to_owned(),
                value: "false".to_owned(),
            }),
        )
        .expect("set");
        let after = contents(&root);
        assert!(after.contains("# keep me"));
        assert!(after.contains("# trailing"));
        assert!(after.contains("enable = false"));
        assert!(after.contains("[checks.packages]\nenable = false"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-013"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-014"))]
    fn unset_removes_leaves_and_prunes_empty_tables() {
        let root = temp_root();
        seed(&root, "[scanners.rust]\nenabled = false\npaths = [\"a\"]\n");
        run(
            &root,
            &operation(ConfigOperation::Unset {
                key: "scanners.rust.paths".to_owned(),
            }),
        )
        .expect("unset paths");
        run(
            &root,
            &operation(ConfigOperation::Unset {
                key: "scanners.rust.enabled".to_owned(),
            }),
        )
        .expect("unset enabled");
        let after = contents(&root);
        assert!(
            !after.contains("scanners"),
            "emptied table should be pruned: {after}"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-015"))]
    fn unset_of_an_absent_key_is_a_no_op() {
        let root = temp_root();
        seed(&root, "checks.enable = true\n");
        let before = contents(&root);
        let report = run(
            &root,
            &operation(ConfigOperation::Unset {
                key: "checks.packages.enable".to_owned(),
            }),
        )
        .expect("unset absent");
        match report.outcome {
            ConfigOutcome::Unset {
                removed, changed, ..
            } => {
                assert!(!removed);
                assert!(!changed);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(contents(&root), before);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-016"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-018"))]
    fn invalid_candidates_are_rejected_without_writing() {
        let root = temp_root();
        seed(&root, "checks.enable = true\n");
        let before = contents(&root);
        let error = run(
            &root,
            &operation(ConfigOperation::Set {
                key: "scanners.playwright.tag_prefix".to_owned(),
                value: String::new(),
            }),
        )
        .expect_err("an empty Playwright tag prefix is invalid");
        assert_eq!(error.kind(), ConfigErrorKind::Failure);
        assert_eq!(contents(&root), before);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-017"))]
    fn mutations_publish_atomically_without_leftover_temps() {
        let root = temp_root();
        seed(&root, "checks.enable = true\n");
        run(
            &root,
            &operation(ConfigOperation::Set {
                key: "checks.lockFreshness.enable".to_owned(),
                value: "true".to_owned(),
            }),
        )
        .expect("set");
        let bloomery_dir = root.join(".bloomery");
        let leftovers = fs::read_dir(&bloomery_dir)
            .expect("bloomery dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        assert!(contents(&root).contains("[checks.lockFreshness]\nenable = true"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-EDITING-019"))]
    fn commands_read_the_current_file_each_invocation() {
        let root = temp_root();
        seed(&root, "checks.enable = true\n");
        let first = run(
            &root,
            &operation(ConfigOperation::Get {
                key: "checks.enable".to_owned(),
            }),
        )
        .expect("first get");
        assert!(matches!(
            first.outcome,
            ConfigOutcome::Get { ref key } if key.value == Some(toml::Value::Boolean(true))
        ));
        seed(&root, "checks.enable = false\n");
        let second = run(
            &root,
            &operation(ConfigOperation::Get {
                key: "checks.enable".to_owned(),
            }),
        )
        .expect("second get");
        assert!(matches!(
            second.outcome,
            ConfigOutcome::Get { ref key } if key.value == Some(toml::Value::Boolean(false))
        ));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-001"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-003"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-004"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-009"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-010"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-021"))]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-CATALOG-029"))]
    fn upgrade_adds_absent_recommended_keys_in_sorted_order() {
        let root = temp_root();
        seed(&root, "");
        let report = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("upgrade");
        match report.outcome {
            ConfigOutcome::Upgrade {
                source_version,
                target_version,
                added,
                written,
                ..
            } => {
                assert_eq!(source_version, None);
                assert_eq!(target_version, None);
                assert!(written);
                assert!(!added.is_empty());
                let mut sorted = added.clone();
                sorted.sort();
                assert_eq!(added, sorted);
                assert!(added.contains(&"checks.enable".to_owned()));
                assert!(added.contains(&"checks.crates.enable".to_owned()));
                assert!(added.contains(&"checks.specifications.enable".to_owned()));
                assert!(added.contains(&"checks.clippySuppressions.enable".to_owned()));
                assert!(added.contains(&"checks.bans.enable".to_owned()));
                assert!(added.contains(&"checks.licenses.enable".to_owned()));
                assert!(!added.contains(&"checks.vulnerabilities.enable".to_owned()));
                assert!(added.contains(&"build.toolchain.rustc".to_owned()));
                assert!(!added.contains(&"build.toolchain.linker".to_owned()));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let after = contents(&root);
        assert!(after.contains("version = 4"));
        assert!(after.contains("enable = true"));
        assert!(after.contains("[checks.crates]\nenable = true"));
        assert!(after.contains("[checks.specifications]\nenable = true"));
        assert!(
            after.contains("[checks.clippySuppressions]\nallow = []\nenable = true")
                || (after.contains("[checks.clippySuppressions]")
                    && after.contains("enable = true")
                    && after.contains("allow = []"))
        );
        assert!(after.contains("[checks.lockFreshness]\nenable = true"));
        let config = toml::from_str::<toml::Value>(&after).expect("upgraded TOML");
        assert!(
            config
                .get("checks")
                .and_then(|checks| checks.get("vulnerabilities"))
                .and_then(|vulnerabilities| vulnerabilities.get("enable"))
                .is_none()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-002"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-022"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-005"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-007"))]
    fn upgrade_preserves_present_values_and_complete_files() {
        let root = temp_root();
        seed(
            &root,
            "checks.enable = false\n[checks.clippySuppressions]\nenable = false\nallow = []\n# note\n",
        );
        let report = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("upgrade");
        match report.outcome {
            ConfigOutcome::Upgrade { added, .. } => {
                assert!(!added.contains(&"checks.enable".to_owned()));
                assert!(!added.contains(&"checks.clippySuppressions.enable".to_owned()));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let after = contents(&root);
        assert!(after.contains("checks.enable = false"));
        assert!(after.contains("enable = false"));
        assert!(after.contains("# note"));

        let before_second = contents(&root);
        let second = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("second upgrade");
        match second.outcome {
            ConfigOutcome::Upgrade { added, written, .. } => {
                assert!(added.is_empty());
                assert!(!written);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(contents(&root), before_second);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-GRANULARITY-005"))]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-QUALITY-003"))]
    fn upgrade_preserves_specification_thresholds_and_exception_tables() {
        let root = temp_root();
        seed(
            &root,
            "[checks.specifications]\nmaxTestsPerRequirement = 8\nuntiedTests = 'deny'\nmaxUntiedTests = 2\n[checks.specifications.requirementExceptions.'DEMO-TESTS-RULE-001']\nmaxTests = 12\nreason = 'Boundary cases'\n",
        );
        run(
            &root,
            &ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            },
        )
        .expect("upgrade");
        run(
            &root,
            &ConfigOperation::Set {
                key: "checks.specifications.requirementExceptions.\"DEMO-TESTS-RULE-001\".maxTests"
                    .into(),
                value: "13".into(),
            },
        )
        .expect("edit existing exception");
        run(&root, &ConfigOperation::Document).expect("document policy");
        let listed = run(
            &root,
            &ConfigOperation::List {
                prefix: Some("checks.specifications.requirementExceptions".into()),
            },
        )
        .expect("list exception leaves");
        match listed.outcome {
            ConfigOutcome::List { keys } => {
                assert_eq!(keys.len(), 2);
                assert!(keys.iter().all(|key| key.configured));
                for key in keys {
                    run(&root, &ConfigOperation::Get { key: key.key })
                        .expect("listed paths are addressable");
                }
            }
            other => panic!("unexpected outcome {other:?}"),
        }
        assert!(
            contents(&root)
                .contains("Reason for this specification policy exception or ownership.")
        );
        let document: toml::Value = toml::from_str(&contents(&root)).unwrap();
        assert_eq!(
            document["checks"]["specifications"]["maxTestsPerRequirement"].as_integer(),
            Some(8)
        );
        assert_eq!(
            document["checks"]["specifications"]["untiedTests"].as_str(),
            Some("deny")
        );
        assert_eq!(document["checks"]["specifications"]["requirementExceptions"]["DEMO-TESTS-RULE-001"]["maxTests"].as_integer(), Some(13));
        assert_eq!(document["checks"]["specifications"]["requirementExceptions"]["DEMO-TESTS-RULE-001"]["reason"].as_str(), Some("Boundary cases"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-BREADTH-003"))]
    fn test_breadth_limits_and_named_exceptions_survive_config_commands() {
        let root = temp_root();
        seed(
            &root,
            "[checks.specifications]\nmaxRequirementsPerTest = 8\n[checks.specifications.testExceptions.protocol]\npath = 'tests/protocol.rs'\nname = 'roundtrip'\nmaxRequirements = 9\nreason = 'Integrated protocol contract'\n",
        );
        run(
            &root,
            &ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            },
        )
        .expect("upgrade");
        run(
            &root,
            &ConfigOperation::Set {
                key: "checks.specifications.testExceptions.protocol.maxRequirements".into(),
                value: "10".into(),
            },
        )
        .expect("edit limit");
        run(&root, &ConfigOperation::Document).expect("document exception");
        let parsed: toml::Value = toml::from_str(&contents(&root)).unwrap();
        assert_eq!(
            parsed["checks"]["specifications"]["maxRequirementsPerTest"].as_integer(),
            Some(8)
        );
        let exception = &parsed["checks"]["specifications"]["testExceptions"]["protocol"];
        assert_eq!(exception["maxRequirements"].as_integer(), Some(10));
        assert_eq!(exception["name"].as_str(), Some("roundtrip"));
        assert!(contents(&root).contains("Requirement ID limit for matching validating sites."));
        run(
            &root,
            &ConfigOperation::Unset {
                key: "checks.specifications.maxRequirementsPerTest".into(),
            },
        )
        .expect("restore default");
        let policy = bloomery_config_model::specifications::from_config(
            &bloomery_config_model::config::load(&root).unwrap(),
        )
        .unwrap();
        assert_eq!(policy.max_requirements_per_test, 5);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-006"))]
    fn upgrade_is_idempotent() {
        let root = temp_root();
        seed(&root, "");
        run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("first upgrade");
        let after_first = contents(&root);
        run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("second upgrade");
        assert_eq!(contents(&root), after_first);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-008"))]
    fn upgrade_validates_the_upgraded_configuration() {
        let root = temp_root();
        seed(&root, "");
        run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("upgrade");
        // The upgraded candidate must itself be a valid configuration.
        let parsed = bloomery_config_model::config::load(&root).expect("upgraded config validates");
        assert_eq!(parsed.specs.dir, "specs");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-023"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-024"))]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VERSION-006"))]
    fn upgrade_migrates_v1_tables_and_preserves_values() {
        let root = temp_root();
        seed_raw(
            &root,
            "version = 1\n\
             [build]\ncargoToml = \"workspace/Cargo.toml\"\n\
             [toolchain]\nrustc = \"llvmPackages.rustc\"\nlinker = \"mold\"\n\
             [profile.release]\noptLevel = 2\n\
             [profile.dev]\noptLevel = 1\n\
             [flags]\nrustc = [\"-Cdebuginfo=0\"]\n\
             [checks]\nenable = false\ncrateCheck = false\nincludePackageChecks = true\n\
             throwOnOutOfDate = false\nworkspaceDependencies = true\nnoDefaultFeatures = false\n\
             [checks.codeHealth]\nenable = false\n",
        );

        let report = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("v1 upgrade");
        match report.outcome {
            ConfigOutcome::Upgrade {
                source_version,
                target_version,
                written,
                ..
            } => {
                assert_eq!(source_version, Some(1));
                assert_eq!(target_version, Some(4));
                assert!(written);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        let after = contents(&root);
        let parsed = toml::from_str::<toml::Value>(&after).expect("migrated TOML");
        assert_eq!(parsed["version"].as_integer(), Some(4));
        assert_eq!(
            parsed["build"]["cargoToml"].as_str(),
            Some("workspace/Cargo.toml")
        );
        assert_eq!(
            parsed["build"]["toolchain"]["rustc"].as_str(),
            Some("llvmPackages.rustc")
        );
        assert_eq!(
            parsed["build"]["toolchain"]["linker"].as_str(),
            Some("mold")
        );
        assert_eq!(
            parsed["build"]["profile"]["release"]["optLevel"].as_integer(),
            Some(2)
        );
        assert_eq!(
            parsed["build"]["profile"]["dev"]["optLevel"].as_integer(),
            Some(1)
        );
        assert_eq!(
            parsed["build"]["flags"]["rustc"].as_array().map(Vec::len),
            Some(0)
        );
        assert_eq!(
            parsed["build"]["profile"]["release"]["debuginfo"].as_integer(),
            Some(0)
        );
        assert_eq!(
            parsed["build"]["profile"]["dev"]["debuginfo"].as_integer(),
            Some(0)
        );
        assert_eq!(parsed["checks"]["enable"].as_bool(), Some(false));
        assert_eq!(parsed["checks"]["crates"]["enable"].as_bool(), Some(false));
        assert_eq!(parsed["checks"]["packages"]["enable"].as_bool(), Some(true));
        assert_eq!(
            parsed["checks"]["lockFreshness"]["enable"].as_bool(),
            Some(false)
        );
        assert_eq!(
            parsed["checks"]["workspaceDependencies"]["enable"].as_bool(),
            Some(true)
        );
        assert_eq!(
            parsed["checks"]["noDefaultFeatures"]["enable"].as_bool(),
            Some(false)
        );
        assert_eq!(
            parsed["checks"]["codeHealth"]["enable"].as_bool(),
            Some(false)
        );
        assert!(!after.contains("[toolchain]"));
        assert!(!after.contains("[profile.release]"));
        assert!(!after.contains("[flags]"));
        assert!(!after.contains("crateCheck ="));

        let second = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("second v3 upgrade");
        match second.outcome {
            ConfigOutcome::Upgrade { written, added, .. } => {
                assert!(!written);
                assert!(added.is_empty());
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(contents(&root), after);
        let _ = fs::remove_dir_all(root);
    }

    fn upgrade_v2(root: &Path) -> (Option<u32>, Option<u32>, toml::Value) {
        let report = run(
            root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("v2 upgrade");
        let ConfigOutcome::Upgrade {
            source_version,
            target_version,
            ..
        } = report.outcome
        else {
            panic!("unexpected outcome: {:?}", report.outcome);
        };
        let parsed = toml::from_str::<toml::Value>(&contents(root)).expect("migrated TOML");
        (source_version, target_version, parsed)
    }

    fn strings(value: &toml::Value) -> Vec<&str> {
        value
            .as_array()
            .expect("flag list")
            .iter()
            .map(|flag| flag.as_str().expect("flag string"))
            .collect()
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-029"))]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VERSION-007"))]
    fn upgrade_moves_v2_rustc_codegen_flags_into_profiles() {
        let root = temp_root();
        seed_raw(
            &root,
            "version = 2\n\
             [build.profile.release]\ndebuginfo = 1\n\
             [build.flags]\nrustc = [\"-Copt-level=3\", \"--cfg\", \"x\", \"-C\", \"codegen-units=4\", \"-g\"]\n",
        );

        let (source, target, parsed) = upgrade_v2(&root);
        assert_eq!((source, target), (Some(2), Some(4)));
        assert_eq!(parsed["version"].as_integer(), Some(4));
        let build = &parsed["build"];
        assert_eq!(strings(&build["flags"]["rustc"]), ["--cfg", "x"]);
        let release = &build["profile"]["release"];
        assert!(
            release.get("optLevel").is_none(),
            "opt-level 3 is the default"
        );
        assert_eq!(release["codegenUnits"].as_integer(), Some(4));
        assert_eq!(release["debuginfo"].as_integer(), Some(1));
        let dev = &build["profile"]["dev"];
        assert!(
            dev.get("optLevel").is_none(),
            "dev never used flags.rustc opt-level"
        );
        assert_eq!(dev["codegenUnits"].as_integer(), Some(4));
        assert_eq!(dev["debuginfo"].as_integer(), Some(2));
        bloomery_config_model::config::load(&root).expect("migrated config validates");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-030"))]
    fn upgrade_keeps_non_default_v2_release_opt_level() {
        let root = temp_root();
        seed_raw(
            &root,
            "version = 2\n[build.flags]\nrustc = [\"-C opt-level=s\"]\n",
        );

        let (_, _, parsed) = upgrade_v2(&root);
        let profile = &parsed["build"]["profile"];
        assert_eq!(profile["release"]["optLevel"].as_str(), Some("s"));
        assert!(profile.get("dev").is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-031"))]
    fn upgrade_moves_v2_test_codegen_flags_into_the_test_profile() {
        let root = temp_root();
        seed_raw(
            &root,
            "version = 2\n[build.flags]\ntest = [\"-Copt-level=1\", \"-Coverflow-checks=off\"]\n",
        );

        let (_, _, parsed) = upgrade_v2(&root);
        let build = &parsed["build"];
        assert!(strings(&build["flags"]["test"]).is_empty());
        let test = &build["profile"]["test"];
        assert_eq!(test["optLevel"].as_integer(), Some(1));
        assert_eq!(test["overflowChecks"].as_bool(), Some(false));
        assert!(build["profile"].get("release").is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-032"))]
    fn upgrade_drops_v2_clippy_codegen_flags() {
        let root = temp_root();
        seed_raw(
            &root,
            "version = 2\n[build.flags]\nclippy = [\"-Dwarnings\", \"-Copt-level=0\"]\n",
        );

        let (_, _, parsed) = upgrade_v2(&root);
        let build = &parsed["build"];
        assert_eq!(strings(&build["flags"]["clippy"]), ["-Dwarnings"]);
        assert!(build.get("profile").is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-025"))]
    fn v1_dry_run_reports_migration_without_writing() {
        let root = temp_root();
        let original =
            "version = 1\n[toolchain]\nrustc = \"rustc\"\n[checks]\ncrateCheck = false\n";
        seed_raw(&root, original);

        let report = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: true,
                diff: false,
            }),
        )
        .expect("v1 dry-run");
        match report.outcome {
            ConfigOutcome::Upgrade {
                source_version,
                target_version,
                added,
                written,
                ..
            } => {
                assert_eq!(source_version, Some(1));
                assert_eq!(target_version, Some(4));
                assert!(added.contains(&"checks.enable".to_owned()));
                assert!(!written);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(contents(&root), original);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-026"))]
    fn v1_diff_reports_migrated_paths_without_writing() {
        let root = temp_root();
        let original = "version = 1\n[checks]\ncrateCheck = false\n";
        seed_raw(&root, original);

        let report = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: true,
            }),
        )
        .expect("v1 diff");
        match report.outcome {
            ConfigOutcome::Upgrade {
                source_version,
                target_version,
                differences,
                written,
                ..
            } => {
                assert_eq!(source_version, Some(1));
                assert_eq!(target_version, Some(4));
                assert!(!written);
                assert!(differences.iter().any(|record| {
                    record.key == "checks.crates.enable"
                        && record.current == Some(toml::Value::Boolean(false))
                        && record.status == DiffStatus::Differing
                }));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(contents(&root), original);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-011"))]
    fn dry_run_reports_without_writing() {
        let root = temp_root();
        seed(&root, "checks.enable = true\n");
        let before = contents(&root);
        let report = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: true,
                diff: false,
            }),
        )
        .expect("dry run");
        match report.outcome {
            ConfigOutcome::Upgrade { added, written, .. } => {
                assert!(!added.is_empty());
                assert!(!written);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(contents(&root), before);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-012"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-013"))]
    fn upgrade_materializes_build_keys_but_not_optional_keys() {
        let root = temp_root();
        seed(&root, "");
        run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("upgrade");
        let after = contents(&root);
        assert!(after.contains("rustc = \"rustc\""));
        assert!(after.contains("profileName = \"release\""));
        assert!(!after.contains("linker ="));
        assert!(!after.contains("bloomeryLock"));
        assert!(!after.contains("members ="));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-014"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-015"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-016"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-017"))]
    fn diff_compares_recommendations_without_writing() {
        let root = temp_root();
        seed(&root, "checks.enable = false\n");
        let before = contents(&root);
        let report = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: true,
            }),
        )
        .expect("diff");
        match report.outcome {
            ConfigOutcome::Upgrade {
                differences,
                written,
                added,
                ..
            } => {
                assert!(!written);
                assert!(added.is_empty());
                let enable = differences
                    .iter()
                    .find(|record| record.key == "checks.enable")
                    .expect("checks.enable diff");
                assert_eq!(enable.status, DiffStatus::Differing);
                assert_eq!(enable.current, Some(toml::Value::Boolean(false)));
                assert_eq!(enable.recommended, Some(toml::Value::Boolean(true)));
                let absent = differences
                    .iter()
                    .find(|record| record.key == "build.unify")
                    .expect("build.unify diff");
                assert_eq!(absent.status, DiffStatus::Absent);
                let optional = differences
                    .iter()
                    .find(|record| record.key == "build.toolchain.linker")
                    .expect("linker diff");
                assert_eq!(optional.status, DiffStatus::Unset);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(contents(&root), before);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-018"))]
    fn diff_and_dry_run_are_mutually_exclusive() {
        let root = temp_root();
        let error = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: true,
                diff: true,
            }),
        )
        .expect_err("ambiguous flags");
        assert_eq!(error.kind(), ConfigErrorKind::Usage);
        assert!(!root.join(CONFIG_RELATIVE_PATH).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-UPGRADE-020"))]
    fn upgrade_materializes_a_missing_configuration() {
        let root = temp_root();
        let report = run(
            &root,
            &operation(ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            }),
        )
        .expect("upgrade");
        assert!(report.warnings.contains(&ConfigWarning::CreatedConfig {
            path: CONFIG_RELATIVE_PATH.to_owned()
        }));
        assert!(contents(&root).contains("version = 4"));
        assert!(contents(&root).contains("enable = true"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-001"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-002"))]
    fn document_writes_catalog_documentation_inline() {
        let root = temp_root();
        seed(&root, "[checks]\nenable = true\n");
        let report = run(&root, &operation(ConfigOperation::Document)).expect("document");
        match report.outcome {
            ConfigOutcome::Document {
                documented,
                written,
            } => {
                assert!(written);
                assert_eq!(documented, vec!["checks.enable".to_owned()]);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let after = contents(&root);
        assert!(
            after.contains("enable = true # Generate workspace checks."),
            "{after}"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-003"))]
    fn document_leaves_absent_keys_absent() {
        let root = temp_root();
        seed(&root, "[checks]\nenable = true\n");
        run(&root, &operation(ConfigOperation::Document)).expect("document");
        let after = contents(&root);
        assert!(!after.contains("includePackageChecks"));
        assert!(!after.contains("throwOnOutOfDate"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-004"))]
    fn document_preserves_configured_values() {
        let root = temp_root();
        seed(&root, "[checks]\nenable = false\n");
        run(&root, &operation(ConfigOperation::Document)).expect("document");
        assert!(contents(&root).contains("enable = false"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-005"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-012"))]
    fn document_preserves_trailing_comments_with_fallback() {
        let root = temp_root();
        seed(&root, "# keep me\n[checks]\nenable = true # my note\n");
        run(&root, &operation(ConfigOperation::Document)).expect("document");
        let after = contents(&root);
        assert!(after.contains("# keep me"), "{after}");
        assert!(after.contains("enable = true # my note"), "{after}");
        assert!(
            after.contains("# Generate workspace checks.\nenable = true"),
            "{after}"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-006"))]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-011"))]
    fn document_is_idempotent() {
        let root = temp_root();
        seed(&root, "[checks]\nenable = true\n");
        run(&root, &operation(ConfigOperation::Document)).expect("first document");
        let after_first = contents(&root);
        let report = run(&root, &operation(ConfigOperation::Document)).expect("second document");
        match report.outcome {
            ConfigOutcome::Document {
                documented,
                written,
            } => {
                assert!(documented.is_empty());
                assert!(!written);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(contents(&root), after_first);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-007"))]
    fn document_creates_missing_configuration() {
        let root = temp_root();
        let report = run(&root, &operation(ConfigOperation::Document)).expect("document");
        assert!(report.warnings.contains(&ConfigWarning::CreatedConfig {
            path: CONFIG_RELATIVE_PATH.to_owned()
        }));
        match report.outcome {
            ConfigOutcome::Document {
                documented,
                written,
            } => {
                assert!(documented.is_empty());
                assert!(written);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert!(root.join(CONFIG_RELATIVE_PATH).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-008"))]
    fn document_rejects_invalid_configuration() {
        let root = temp_root();
        seed(&root, "[checks]\nenable = \"yes\"\n");
        let before = contents(&root);
        let error = run(&root, &operation(ConfigOperation::Document)).expect_err("invalid config");
        assert_eq!(error.kind(), ConfigErrorKind::Failure);
        assert_eq!(contents(&root), before);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-009"))]
    fn document_publishes_atomically() {
        let root = temp_root();
        seed(&root, "[checks]\nenable = true\n");
        run(&root, &operation(ConfigOperation::Document)).expect("document");
        let bloomery_dir = root.join(".bloomery");
        let leftovers = fs::read_dir(&bloomery_dir)
            .expect("bloomery dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-010"))]
    fn document_reports_sorted_paths() {
        let root = temp_root();
        seed(
            &root,
            "[checks]\nenable = true\n[checks.lockFreshness]\nenable = false\n",
        );
        let report = run(&root, &operation(ConfigOperation::Document)).expect("document");
        match report.outcome {
            ConfigOutcome::Document { documented, .. } => {
                let mut sorted = documented.clone();
                sorted.sort();
                assert_eq!(documented, sorted);
                assert!(documented.contains(&"checks.enable".to_owned()));
                assert!(documented.contains(&"checks.lockFreshness.enable".to_owned()));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CONFIG-DOCUMENT-001"))]
    fn document_covers_extra_formatter_names() {
        let root = temp_root();
        seed(&root, "[formatters.prettier]\nenable = true\n");
        let report = run(&root, &operation(ConfigOperation::Document)).expect("document");
        match report.outcome {
            ConfigOutcome::Document { documented, .. } => {
                assert!(documented.contains(&"formatters.prettier.enable".to_owned()));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let after = contents(&root);
        assert!(
            after.contains("Enable or disable this formatter."),
            "{after}"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-010"))]
    fn upgrade_explains_budget_initialization() {
        let root = temp_root();
        seed(&root, "");
        let report = run(
            &root,
            &ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            },
        )
        .unwrap();
        assert_eq!(report.warnings, [ConfigWarning::Decisions("Wall multiplier defaults to 3, binary CPU base is 4 × binaryMs, checkMs warns, and static exceptions include recorded keys. First measurements enforce limits immediately. After upgrading, run bloomery check --init-durations and bloomery check --init-eval-costs for enabled budgets. Review the version control diff.".into())]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-011"))]
    fn invalid_decision_explains_recovery_before_config_changes() {
        let root = temp_root();
        seed(&root, "");
        let original = contents(&root);
        fs::write(root.join(".bloomery/test-duration-summary.json"), "{}").unwrap();
        let error = run(
            &root,
            &ConfigOperation::Upgrade {
                dry_run: false,
                diff: false,
            },
        )
        .unwrap_err();
        assert_eq!(
            error.message(),
            ".bloomery/test-duration-summary.json: unsupported duration summary. Repair the decision file or restore it from version control, then rerun bloomery config upgrade."
        );
        assert_eq!(contents(&root), original);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VERSION-008"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-009"))]
    fn upgrade_migrates_custom_summary_paths() {
        let root = temp_root();
        seed_raw(
            &root,
            "version = 3\nchecks.testDuration.baseline = 'time.json'\nchecks.codeHealth.baseline = 'health.json'\n",
        );
        fs::write(
            root.join("time.json"),
            r#"{"schema_version":1,"accepted_ms":{"nix:s:id test":42}}"#,
        )
        .unwrap();
        let upgrade = |dry_run| {
            run(
                &root,
                &ConfigOperation::Upgrade {
                    dry_run,
                    diff: false,
                },
            )
            .unwrap()
        };
        upgrade(true);
        assert!(root.join("time.json").exists());
        assert!(!root.join("time.toml").exists());
        upgrade(false);
        assert!(!root.join("time.json").exists());
        let config: toml::Value = toml::from_str(&contents(&root)).unwrap();
        assert_eq!(config["version"].as_integer(), Some(4));
        for (key, path) in [("testDuration", "time.toml"), ("codeHealth", "health.toml")] {
            assert_eq!(config["checks"][key]["baseline"].as_str(), Some(path));
        }
        assert_eq!(
            bloomery_summary::read_duration_baseline(&root.join("time.toml"))
                .unwrap()
                .accepted["nix:s:id test"],
            42
        );
        assert!(upgrade(false).warnings.is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
