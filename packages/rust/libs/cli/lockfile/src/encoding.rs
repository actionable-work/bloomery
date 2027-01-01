//! The on-disk `bloomery.lock` format.
//!
//! The in-memory [`BloomeryLock`] holds every context record in full. The file
//! stores each resolution once:
//!
//! - edges omit `extern-name` when it equals the dependency's `lib-name` and
//!   omit `kind` when it is `normal`;
//! - the `dependencies` projection is derived from the edges;
//! - a context selects shared variants for packages differing from the global
//!   resolution. Traversing the selected edges recovers the package set.

use crate::{
    BloomeryContextPackage, BloomeryDependencyEdge, BloomeryLock, BloomeryPackage, LOCK_VERSION,
    ResolvedLock, SharedLock,
};
use serde::Deserialize;
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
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
    proc_macro: Option<bool>,
    edition: Option<String>,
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

#[derive(Debug)]
enum FileEdge {
    Simple(String),
    Detailed(EdgeFields),
}

impl<'de> Deserialize<'de> for FileEdge {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
        struct EdgeVisitor;
        impl<'de> Visitor<'de> for EdgeVisitor {
            type Value = FileEdge;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a package key or dependency edge table")
            }
            fn visit_str<E>(self, key: &str) -> Result<FileEdge, E> {
                Ok(FileEdge::Simple(key.into()))
            }
            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<FileEdge, M::Error> {
                EdgeFields::deserialize(MapAccessDeserializer::new(map)).map(FileEdge::Detailed)
            }
        }
        d.deserialize_any(EdgeVisitor)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EdgeFields {
    package: String,
    #[serde(rename = "extern-name")]
    extern_name: Option<String>,
    kind: Option<String>,
    target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileContext {
    selections: Option<String>,
    packages: Option<Vec<String>>,
    #[serde(default)]
    variants: BTreeMap<String, usize>,
}

/// A context resolution as stored in the file: features plus edges.
type Resolution<'a> = (&'a [String], &'a [BloomeryDependencyEdge]);

fn is_closure(
    member: &str,
    context: &BTreeMap<String, impl Borrow<BloomeryContextPackage>>,
) -> bool {
    let mut seen = BTreeSet::new();
    let mut pending = vec![member];
    while let Some(key) = pending.pop() {
        if seen.insert(key) {
            let Some(record) = context.get(key) else {
                return false;
            };
            pending.extend(record.borrow().dependencies.iter().map(String::as_str));
        }
    }
    seen.len() == context.len()
}

// Cargo package names cannot contain dots. The first dot starts the minor version.
fn default_library(key: &str) -> Option<String> {
    let (name, major) = key.split_once('.')?.0.rsplit_once('-')?;
    major.parse::<u64>().ok()?;
    Some(name.replace('-', "_"))
}

/// Render a lock as canonical TOML (without the generated-file header).
pub(crate) fn encode(lock: &ResolvedLock<impl Borrow<BloomeryContextPackage>>) -> String {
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
        let default = package
            .published
            .as_ref()
            .and_then(|_| default_library(key));
        if package.lib_name != default {
            table.insert(
                "lib-name",
                Item::Value(Value::from(package.lib_name.as_deref().unwrap_or_default())),
            );
        }
        let implicit_path = package.published.is_some() && package.lib_name.is_some();
        match (implicit_path, package.lib_path.as_deref()) {
            (true, Some("src/lib.rs")) | (false, None) => (),
            (_, path) => {
                table.insert(
                    "lib-path",
                    Item::Value(Value::from(path.unwrap_or_default())),
                );
            }
        }
        for (field, value) in [
            ("git-subdir", &package.git_subdir),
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
        if package.proc_macro {
            table.insert("proc-macro", Item::Value(Value::from(true)));
        }
        if package.edition != "2021" {
            table.insert(
                "edition",
                Item::Value(Value::from(package.edition.as_str())),
            );
        }
        if let Some(yanked) = package.yanked
            && (yanked || package.published.is_none())
        {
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

    let contexts = encode_contexts(lock, &variants);
    if !contexts.is_empty() {
        document.insert("contexts", Item::Table(contexts));
    }

    document.to_string()
}

fn encode_contexts(
    lock: &ResolvedLock<impl Borrow<BloomeryContextPackage>>,
    variants: &BTreeMap<&str, Vec<Resolution<'_>>>,
) -> Table {
    let mut contexts = implicit_table();
    let mut shared = BTreeMap::new();
    for (member, context) in &lock.contexts {
        let mut table = Table::new();
        if !is_closure(member, context) {
            table.insert(
                "packages",
                Item::Value(Value::Array(string_array(context.keys()))),
            );
        }
        let mut selected = Table::new();
        for (key, record) in context {
            if let Some(index) = variant_index(lock, variants, key, record.borrow()) {
                let index = i64::try_from(index).expect("variant count fits in i64");
                selected.insert(key, Item::Value(Value::from(index)));
            }
        }
        if !selected.is_empty() {
            let source = shared.entry(selected.to_string()).or_insert(member);
            if *source != member && selected.len() > 1 {
                table.insert("selections", Item::Value(Value::from(source.as_str())));
            } else {
                table.set_implicit(table.is_empty());
                table.insert("variants", Item::Table(selected));
            }
        }
        contexts.insert(member, Item::Table(table));
    }
    contexts
}

fn validate_legacy_package(key: &str, package: &FilePackage) -> Result<(), String> {
    if package.proc_macro.is_none() {
        return Err(format!("missing proc-macro for {key}"));
    }
    let mut edges = package
        .dependency_edges
        .iter()
        .chain(package.variants.iter().flat_map(|v| &v.dependency_edges));
    if package.lib_name.as_deref() == Some("")
        || package.lib_path.as_deref() == Some("")
        || edges.any(|edge| matches!(edge, FileEdge::Simple(_)))
    {
        return Err(format!("version 7 shorthand in legacy package {key}"));
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    pub(super) static DECODE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn parse_file(text: &str) -> Result<FileLock, String> {
    #[cfg(test)]
    DECODE_COUNT.set(DECODE_COUNT.get() + 1);
    let mut file: FileLock =
        toml::from_str(text).map_err(|error| format!("invalid bloomery.lock TOML: {error}"))?;
    if !matches!(file.version, 5 | 6 | LOCK_VERSION) {
        return Err(format!(
            "unsupported Bloomery lock version {}; expected version 5, 6 or {LOCK_VERSION}; run bloomery sync",
            file.version
        ));
    }
    if file.version == 7 {
        for (key, package) in &mut file.packages {
            if package.lib_name.as_deref() == Some("") {
                package.lib_name = None
            } else if package.published.is_some() && package.lib_name.is_none() {
                package.lib_name = default_library(key);
            }
        }
    }
    Ok(file)
}

/// Parse lock TOML (with or without the header) into the expanded model.
pub fn decode(text: &str) -> Result<BloomeryLock, String> {
    decode_with(text, |record| record.as_ref().clone())
}

/// Decode the same model for checks without cloning the edges of a package
/// for every member that reaches it.
pub fn decode_shared(text: &str) -> Result<SharedLock, String> {
    decode_with(text, Arc::clone)
}

fn decode_with<R>(
    text: &str,
    retain: impl Fn(&Arc<BloomeryContextPackage>) -> R,
) -> Result<ResolvedLock<R>, String> {
    let file = parse_file(text)?;
    let lib_names: BTreeMap<&str, Option<&str>> = file
        .packages
        .iter()
        .map(|(key, package)| (key.as_str(), package.lib_name.as_deref()))
        .collect();

    let mut packages = BTreeMap::new();
    let mut package_variants = BTreeMap::new();
    for (key, package) in &file.packages {
        if file.version < 7 {
            validate_legacy_package(key, package)?;
        }
        let dependency_edges = expand_edges(key, &package.dependency_edges, &lib_names)?;
        let variants = package
            .variants
            .iter()
            .map(|variant| {
                let dependency_edges = expand_edges(key, &variant.dependency_edges, &lib_names)?;
                Ok(Arc::new(BloomeryContextPackage {
                    features: variant.features.clone(),
                    dependencies: projection(&dependency_edges),
                    dependency_edges,
                }))
            })
            .collect::<Result<Vec<_>, String>>()?;
        package_variants.insert(key.as_str(), variants);
        packages.insert(
            key.clone(),
            BloomeryPackage {
                git_subdir: package.git_subdir.clone(),
                lib_path: match package.lib_path.as_deref() {
                    Some("") if file.version == 7 => None,
                    None if file.version == 7
                        && package.published.is_some()
                        && package.lib_name.is_some() =>
                    {
                        Some("src/lib.rs".into())
                    }
                    _ => package.lib_path.clone(),
                },
                crate_types: package.crate_types.clone(),
                build_script: package.build_script.clone(),
                links: package.links.clone(),
                lib_name: package.lib_name.clone(),
                features: package.features.clone(),
                dependencies: projection(&dependency_edges),
                dependency_edges,
                proc_macro: package.proc_macro.unwrap_or_default(),
                edition: match &package.edition {
                    Some(value) => value.clone(),
                    None if file.version == 7 => "2021".into(),
                    None => return Err(format!("missing edition for {key}")),
                },
                license: package.license.clone(),
                yanked: package.yanked.or_else(|| {
                    (file.version == 7 && package.published.is_some()).then_some(false)
                }),
                published: package.published.clone(),
                license_file: package.license_file.clone(),
            },
        );
    }

    let mut contexts = BTreeMap::new();
    let mut globals = BTreeMap::new();
    for (member, context) in &file.contexts {
        let selected = match &context.selections {
            Some(source) if file.version == 7 && context.variants.is_empty() => {
                &file
                    .contexts
                    .get(source)
                    .filter(|other| other.selections.is_none())
                    .ok_or_else(|| format!("invalid selections reference {source}"))?
                    .variants
            }
            Some(_) => return Err(format!("invalid selections for {member}")),
            None => &context.variants,
        };
        let mut records = BTreeMap::new();
        let derive = context.packages.is_none();
        if derive && file.version < 7 {
            return Err(format!("missing packages in context {member}"));
        }
        let mut pending: Vec<&str> = match &context.packages {
            Some(keys) => keys.iter().map(String::as_str).collect(),
            None => vec![member.as_str()],
        };
        while let Some(key) = pending.pop() {
            if derive && records.contains_key(key) {
                continue;
            }
            let Some(global) = packages.get(key) else {
                return Err(format!(
                    "context '{member}' references unknown package '{key}'"
                ));
            };
            let (record, dependencies) = match selected.get(key) {
                Some(&index) => {
                    let variant = package_variants[key].get(index).ok_or_else(|| {
                        format!("context '{member}' selects missing variant {index} of '{key}'")
                    })?;
                    (retain(variant), &variant.dependencies)
                }
                None => {
                    let record = globals.entry(key).or_insert_with(|| {
                        Arc::new(BloomeryContextPackage {
                            features: global.features.clone(),
                            dependencies: global.dependencies.clone(),
                            dependency_edges: global.dependency_edges.clone(),
                        })
                    });
                    (retain(record), &global.dependencies)
                }
            };
            if derive {
                pending.extend(dependencies.iter().map(String::as_str));
            }
            if records.insert(key.to_owned(), record).is_some() {
                return Err(format!("context '{member}' lists '{key}' more than once"));
            }
        }
        if let Some(key) = selected.keys().find(|key| !records.contains_key(*key)) {
            return Err(format!(
                "context '{member}' selects a variant of '{key}' outside its packages"
            ));
        }
        contexts.insert(member.clone(), records);
    }

    Ok(ResolvedLock {
        version: file.version,
        cargo_lock_hash: file.cargo_lock_hash,
        manifest_hashes: file.manifest_hashes,
        packages,
        contexts,
    })
}

/// Distinct non-global context resolutions per package, in canonical order.
pub fn package_variants(
    lock: &ResolvedLock<impl Borrow<BloomeryContextPackage>>,
) -> BTreeMap<&str, Vec<Resolution<'_>>> {
    let mut variants: BTreeMap<&str, BTreeSet<Resolution<'_>>> = BTreeMap::new();
    for context in lock.contexts.values() {
        for (key, record) in context {
            let record = record.borrow();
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

/// Count stored indexes once per distinct selection. The member budget
/// covers references to shared selections and repeated single indexes.
pub fn distinct_selection_indexes(
    lock: &ResolvedLock<impl Borrow<BloomeryContextPackage>>,
    variants: &BTreeMap<&str, Vec<Resolution<'_>>>,
) -> usize {
    let selections: BTreeSet<Vec<_>> = lock
        .contexts
        .values()
        .map(|context| {
            context
                .iter()
                .filter_map(|(key, record)| {
                    variant_index(lock, variants, key, record.borrow()).map(|index| (key, index))
                })
                .collect()
        })
        .collect();
    selections.iter().map(Vec::len).sum()
}

fn variant_index(
    lock: &ResolvedLock<impl Borrow<BloomeryContextPackage>>,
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

fn matches_global(
    lock: &ResolvedLock<impl Borrow<BloomeryContextPackage>>,
    key: &str,
    record: &BloomeryContextPackage,
) -> bool {
    lock.packages.get(key).is_some_and(|global| {
        global.features == record.features && global.dependency_edges == record.dependency_edges
    })
}

fn insert_resolution(
    table: &mut Table,
    features: &[String],
    edges: &[BloomeryDependencyEdge],
    lock: &ResolvedLock<impl Borrow<BloomeryContextPackage>>,
) {
    if !features.is_empty() {
        table.insert(
            "features",
            Item::Value(Value::Array(string_array(features))),
        );
    }
    if !edges.is_empty() {
        let values = edges.iter().map(|edge| {
            let fields = edge_table(edge, lock);
            if fields.len() == 1 {
                Value::from(edge.package.as_str())
            } else {
                Value::InlineTable(fields)
            }
        });
        table.insert(
            "dependency-edges",
            Item::Value(Value::Array(values.collect())),
        );
    }
}

fn edge_table(
    edge: &BloomeryDependencyEdge,
    lock: &ResolvedLock<impl Borrow<BloomeryContextPackage>>,
) -> InlineTable {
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
            let simple;
            let edge = match edge {
                FileEdge::Detailed(fields) => fields,
                FileEdge::Simple(package) => {
                    simple = EdgeFields { package:package.clone(), extern_name:None, kind:None, target:None };
                    &simple
                }
            };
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

fn string_array<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Array {
    values
        .into_iter()
        .map(|value| Value::from(value.as_ref()))
        .collect()
}
