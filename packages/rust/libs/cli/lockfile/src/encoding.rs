//! The on-disk `bloomery.lock` format.
//!
//! The in-memory [`BloomeryLock`] holds every context record in full. The file
//! stores each resolution once:
//!
//! - edges omit `extern-name` when it equals the dependency's `lib-name` and
//!   omit `kind` when it is `normal`;
//! - the `dependencies` projection is derived from the edges;
//! - a context lists its packages and points only the packages whose
//!   resolution differs from the global record at a shared package variant.

use crate::{
    BloomeryContextPackage, BloomeryDependencyEdge, BloomeryLock, BloomeryPackage, LOCK_VERSION,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value};

const NORMAL_KIND: &str = "normal";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileLock {
    version: u32,
    #[serde(rename = "cargo-lock-hash")]
    cargo_lock_hash: String,
    #[serde(rename = "manifest-hashes", default)]
    manifest_hashes: BTreeMap<String, String>,
    #[serde(default)]
    packages: BTreeMap<String, FilePackage>,
    #[serde(default)]
    contexts: BTreeMap<String, FileContext>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePackage {
    #[serde(rename = "git-subdir")]
    git_subdir: Option<String>,
    #[serde(rename = "lib-path")]
    lib_path: Option<String>,
    #[serde(default, rename = "crate-types")]
    crate_types: Vec<String>,
    #[serde(rename = "build-script")]
    build_script: Option<String>,
    links: Option<String>,
    #[serde(rename = "lib-name")]
    lib_name: Option<String>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default, rename = "dependency-edges")]
    dependency_edges: Vec<FileEdge>,
    #[serde(rename = "proc-macro")]
    proc_macro: bool,
    edition: String,
    license: Option<String>,
    yanked: Option<bool>,
    published: Option<String>,
    #[serde(rename = "license-file")]
    license_file: Option<String>,
    #[serde(default)]
    variants: Vec<FileResolution>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileResolution {
    #[serde(default)]
    features: Vec<String>,
    #[serde(default, rename = "dependency-edges")]
    dependency_edges: Vec<FileEdge>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileEdge {
    package: String,
    #[serde(rename = "extern-name")]
    extern_name: Option<String>,
    kind: Option<String>,
    target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileContext {
    packages: Vec<String>,
    #[serde(default)]
    variants: BTreeMap<String, usize>,
}

/// A context resolution as stored in the file: features plus edges.
type Resolution<'a> = (&'a [String], &'a [BloomeryDependencyEdge]);

/// Render a lock as canonical TOML (without the generated-file header).
pub(crate) fn encode(lock: &BloomeryLock) -> String {
    let variants = package_variants(lock);
    let mut document = DocumentMut::new();
    document.insert("version", Item::Value(Value::from(i64::from(lock.version))));
    document.insert(
        "cargo-lock-hash",
        Item::Value(Value::from(lock.cargo_lock_hash.as_str())),
    );

    let mut hashes = Table::new();
    for (name, hash) in &lock.manifest_hashes {
        hashes.insert(name, Item::Value(Value::from(hash.as_str())));
    }
    document.insert("manifest-hashes", Item::Table(hashes));

    let mut packages = implicit_table();
    for (key, package) in &lock.packages {
        let mut table = Table::new();
        if let Some(lib_name) = &package.lib_name {
            table.insert("lib-name", Item::Value(Value::from(lib_name.as_str())));
        }
        for (field, value) in [
            ("git-subdir", &package.git_subdir),
            ("lib-path", &package.lib_path),
            ("build-script", &package.build_script),
            ("links", &package.links),
        ] {
            if let Some(value) = value {
                table.insert(field, Item::Value(Value::from(value.as_str())));
            }
        }
        if !package.crate_types.is_empty() {
            table.insert(
                "crate-types",
                Item::Value(Value::Array(string_array(&package.crate_types))),
            );
        }
        insert_resolution(
            &mut table,
            &package.features,
            &package.dependency_edges,
            lock,
        );
        table.insert("proc-macro", Item::Value(Value::from(package.proc_macro)));
        table.insert(
            "edition",
            Item::Value(Value::from(package.edition.as_str())),
        );
        if let Some(yanked) = package.yanked {
            table.insert("yanked", Item::Value(Value::from(yanked)));
        }
        if let Some(published) = &package.published {
            table.insert("published", Item::Value(Value::from(published.as_str())));
        }
        if let Some(license) = &package.license {
            table.insert("license", Item::Value(Value::from(license.as_str())));
        }
        if let Some(license_file) = &package.license_file {
            table.insert(
                "license-file",
                Item::Value(Value::from(license_file.as_str())),
            );
        }
        if let Some(package_variants) = variants.get(key.as_str()) {
            let mut tables = ArrayOfTables::new();
            for (features, edges) in package_variants {
                let mut variant = Table::new();
                insert_resolution(&mut variant, features, edges, lock);
                tables.push(variant);
            }
            table.insert("variants", Item::ArrayOfTables(tables));
        }
        packages.insert(key, Item::Table(table));
    }
    document.insert("packages", Item::Table(packages));

    let mut contexts = implicit_table();
    for (member, context) in &lock.contexts {
        let mut table = Table::new();
        table.insert(
            "packages",
            Item::Value(Value::Array(string_array(context.keys()))),
        );
        let mut selected = Table::new();
        for (key, record) in context {
            if let Some(index) = variant_index(lock, &variants, key, record) {
                let index = i64::try_from(index).expect("variant count fits in i64");
                selected.insert(key, Item::Value(Value::from(index)));
            }
        }
        if !selected.is_empty() {
            table.insert("variants", Item::Table(selected));
        }
        contexts.insert(member, Item::Table(table));
    }
    if !contexts.is_empty() {
        document.insert("contexts", Item::Table(contexts));
    }

    document.to_string()
}

/// Parse lock TOML (with or without the header) into the expanded model.
pub fn decode(text: &str) -> Result<BloomeryLock, String> {
    let file: FileLock =
        toml::from_str(text).map_err(|error| format!("invalid bloomery.lock TOML: {error}"))?;
    if !matches!(file.version, 5 | LOCK_VERSION) {
        return Err(format!(
            "unsupported Bloomery lock version {}; expected version 5 or {LOCK_VERSION}; run bloomery sync",
            file.version
        ));
    }
    let lib_names: BTreeMap<&str, Option<&str>> = file
        .packages
        .iter()
        .map(|(key, package)| (key.as_str(), package.lib_name.as_deref()))
        .collect();

    let mut packages = BTreeMap::new();
    let mut package_variants = BTreeMap::new();
    for (key, package) in &file.packages {
        let dependency_edges = expand_edges(key, &package.dependency_edges, &lib_names)?;
        let variants = package
            .variants
            .iter()
            .map(|variant| {
                let dependency_edges = expand_edges(key, &variant.dependency_edges, &lib_names)?;
                Ok(BloomeryContextPackage {
                    features: variant.features.clone(),
                    dependencies: projection(&dependency_edges),
                    dependency_edges,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        package_variants.insert(key.as_str(), variants);
        packages.insert(
            key.clone(),
            BloomeryPackage {
                git_subdir: package.git_subdir.clone(),
                lib_path: package.lib_path.clone(),
                crate_types: package.crate_types.clone(),
                build_script: package.build_script.clone(),
                links: package.links.clone(),
                lib_name: package.lib_name.clone(),
                features: package.features.clone(),
                dependencies: projection(&dependency_edges),
                dependency_edges,
                proc_macro: package.proc_macro,
                edition: package.edition.clone(),
                license: package.license.clone(),
                yanked: package.yanked,
                published: package.published.clone(),
                license_file: package.license_file.clone(),
            },
        );
    }

    let mut contexts = BTreeMap::new();
    for (member, context) in &file.contexts {
        let mut records = BTreeMap::new();
        for key in &context.packages {
            let Some(global) = packages.get(key) else {
                return Err(format!(
                    "context '{member}' references unknown package '{key}'"
                ));
            };
            let record = match context.variants.get(key) {
                Some(&index) => package_variants[key.as_str()]
                    .get(index)
                    .cloned()
                    .ok_or_else(|| {
                        format!("context '{member}' selects missing variant {index} of '{key}'")
                    })?,
                None => BloomeryContextPackage {
                    features: global.features.clone(),
                    dependencies: global.dependencies.clone(),
                    dependency_edges: global.dependency_edges.clone(),
                },
            };
            if records.insert(key.clone(), record).is_some() {
                return Err(format!("context '{member}' lists '{key}' more than once"));
            }
        }
        if let Some(key) = context
            .variants
            .keys()
            .find(|key| !records.contains_key(*key))
        {
            return Err(format!(
                "context '{member}' selects a variant of '{key}' outside its packages"
            ));
        }
        contexts.insert(member.clone(), records);
    }

    Ok(BloomeryLock {
        version: file.version,
        cargo_lock_hash: file.cargo_lock_hash,
        manifest_hashes: file.manifest_hashes,
        packages,
        contexts,
    })
}

/// Distinct non-global context resolutions per package, in canonical order.
fn package_variants(lock: &BloomeryLock) -> BTreeMap<&str, Vec<Resolution<'_>>> {
    let mut variants: BTreeMap<&str, BTreeSet<Resolution<'_>>> = BTreeMap::new();
    for context in lock.contexts.values() {
        for (key, record) in context {
            if !matches_global(lock, key, record) {
                variants
                    .entry(key.as_str())
                    .or_default()
                    .insert((&record.features, &record.dependency_edges));
            }
        }
    }
    variants
        .into_iter()
        .map(|(key, set)| (key, set.into_iter().collect()))
        .collect()
}

fn variant_index(
    lock: &BloomeryLock,
    variants: &BTreeMap<&str, Vec<Resolution<'_>>>,
    key: &str,
    record: &BloomeryContextPackage,
) -> Option<usize> {
    if matches_global(lock, key, record) {
        return None;
    }
    let resolution: Resolution<'_> = (&record.features, &record.dependency_edges);
    variants[key]
        .iter()
        .position(|candidate| *candidate == resolution)
}

fn matches_global(lock: &BloomeryLock, key: &str, record: &BloomeryContextPackage) -> bool {
    lock.packages.get(key).is_some_and(|global| {
        global.features == record.features && global.dependency_edges == record.dependency_edges
    })
}

fn insert_resolution(
    table: &mut Table,
    features: &[String],
    edges: &[BloomeryDependencyEdge],
    lock: &BloomeryLock,
) {
    if !features.is_empty() {
        table.insert(
            "features",
            Item::Value(Value::Array(string_array(features))),
        );
    }
    if !edges.is_empty() {
        let values = edges
            .iter()
            .map(|edge| Value::InlineTable(edge_table(edge, lock)));
        table.insert(
            "dependency-edges",
            Item::Value(Value::Array(multiline(values))),
        );
    }
}

fn edge_table(edge: &BloomeryDependencyEdge, lock: &BloomeryLock) -> InlineTable {
    let mut table = InlineTable::new();
    table.insert("package", Value::from(edge.package.as_str()));
    let default_name = lock
        .packages
        .get(&edge.package)
        .and_then(|package| package.lib_name.as_deref());
    if default_name != Some(edge.extern_name.as_str()) {
        table.insert("extern-name", Value::from(edge.extern_name.as_str()));
    }
    if edge.kind != NORMAL_KIND {
        table.insert("kind", Value::from(edge.kind.as_str()));
    }
    if let Some(target) = &edge.target {
        table.insert("target", Value::from(target.as_str()));
    }
    table
}

fn expand_edges(
    key: &str,
    edges: &[FileEdge],
    lib_names: &BTreeMap<&str, Option<&str>>,
) -> Result<Vec<BloomeryDependencyEdge>, String> {
    edges
        .iter()
        .map(|edge| {
            let extern_name = match &edge.extern_name {
                Some(name) => name.clone(),
                None => lib_names
                    .get(edge.package.as_str())
                    .copied()
                    .flatten()
                    .ok_or_else(|| {
                        format!(
                            "package '{key}' has an edge to '{}' without an extern-name or library name",
                            edge.package
                        )
                    })?
                    .to_owned(),
            };
            Ok(BloomeryDependencyEdge {
                package: edge.package.clone(),
                extern_name,
                kind: edge.kind.clone().unwrap_or_else(|| NORMAL_KIND.to_owned()),
                target: edge.target.clone(),
            })
        })
        .collect()
}

fn projection(edges: &[BloomeryDependencyEdge]) -> Vec<String> {
    edges
        .iter()
        .map(|edge| edge.package.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn implicit_table() -> Table {
    let mut table = Table::new();
    table.set_implicit(true);
    table
}

/// One string per line, or inline when there is at most one.
fn string_array<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Array {
    multiline(values.into_iter().map(|value| Value::from(value.as_ref())))
}

fn multiline(values: impl IntoIterator<Item = Value>) -> Array {
    let mut array: Array = values.into_iter().collect();
    if array.len() > 1 {
        for value in array.iter_mut() {
            value.decor_mut().set_prefix("\n    ");
        }
        array.set_trailing("\n");
        array.set_trailing_comma(true);
    }
    array
}
