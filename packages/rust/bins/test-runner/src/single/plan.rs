use crate::integration_name;
use proc_macro2::TokenStream;
mod bindings;
mod inspect;
mod plain;
use bindings::Args;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use syn::visit::Visit;
use syn::{Item, ItemMod};

// Reject test-bearing helpers before compiling. Macro-generated tests
// that cannot be seen here are caught by the executable's listing.
#[derive(Default)]
struct Structure {
    tests: bool,
    nested_file: bool,
    modules: BTreeSet<usize>,
    args: Args,
}

impl<'ast> Visit<'ast> for Structure {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if let Some(last) = attr.path().segments.last() {
            self.tests |= last.ident == "test" || last.ident == "bench";
        }
    }

    fn visit_item_mod(&mut self, module: &'ast ItemMod) {
        if let Some((brace, _)) = &module.content {
            let pos = brace.span.open().byte_range().start;
            self.modules.insert(pos);
        } else {
            self.nested_file = true;
        }
        syn::visit::visit_item_mod(self, module);
    }
}

#[derive(Clone)]
struct Helper {
    path: PathBuf,
    allow_dead_code: bool,
    public: bool,
}

type Helpers = BTreeMap<String, Helper>;
type Reason = &'static str;

pub(super) struct File {
    pub path: String,
    pub expected: Vec<String>,
    source: String,
    helpers: Helpers,
}

#[derive(Default)]
pub(super) struct Plan {
    pub files: BTreeMap<String, File>,
    helpers: Helpers,
}

fn parse(source: &str, deps: &mut Dependencies, depth: usize) -> Result<syn::File, Reason> {
    let tokens: TokenStream = source.parse().map_err(|_| "cannot parse source")?;
    let file = syn::parse2::<syn::File>(tokens.clone()).map_err(|_| "cannot parse source")?;
    let mut structure = Structure::default();
    structure.args.visit_file(&file);
    for item in &file.items {
        if !matches!(item, Item::Mod(m) if m.content.is_none()) {
            structure.visit_item(item);
            if structure.nested_file {
                return Err("nested external module");
            }
        }
    }
    deps.glob |= structure.args.glob;
    deps.bare_args |= structure.args.bare;
    inspect::tokens(tokens, deps, depth, &structure)?;
    deps.check_args()?;
    for item in &file.items {
        match item {
            Item::Macro(m) if m.mac.path.is_ident("macro_rules") => {
                return Err("defines a root macro");
            }
            Item::Fn(f) if f.sig.ident == "main" => return Err("defines main"),
            _ => {}
        }
    }
    if depth > 0 && structure.tests {
        return Err("shared helper contains tests");
    }
    Ok(file)
}

fn literal(attr: &syn::Attribute, name: &str) -> Option<String> {
    if attr.path().is_ident(name)
        && let syn::Meta::NameValue(pair) = &attr.meta
        && let syn::Expr::Lit(expr) = &pair.value
        && let syn::Lit::Str(value) = &expr.lit
        && value.suffix().is_empty()
    {
        return Some(value.value());
    }
    None
}

// Collapse relative aliases without following links. Moving a symlinked
// source to its canonical path could select different sibling modules.
fn relative_helper(path: &Path) -> Result<PathBuf, Reason> {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if resolved.pop() => {}
            Component::Normal(part) => {
                resolved.push(part);
                if resolved.is_symlink() {
                    return Err("unstable helper path");
                }
            }
            _ => return Err("unstable helper path"),
        }
    }
    Ok(resolved)
}

fn has_path(m: &ItemMod) -> bool {
    m.attrs.iter().any(|attr| attr.path().is_ident("path"))
}

// A path attribute resolves relative to the declaring source, even in a
// non-mod.rs file whose implicit children live in a separate directory.
fn child(source: &Path, dir: &Path, m: &ItemMod) -> Result<Helper, Reason> {
    let public = matches!(m.vis, syn::Visibility::Public(_));
    if let [attr] = &m.attrs[..]
        && let Some(relative) = literal(attr, "path")
        && Path::new(&relative).is_relative()
    {
        let path = source.parent().unwrap().join(relative);
        if path.is_file() {
            return Ok(Helper {
                path: relative_helper(&path)?,
                allow_dead_code: false,
                public,
            });
        }
    }
    let allow_dead_code = match &m.attrs[..] {
        [] => false,
        [attr]
            if attr.path().is_ident("allow")
                && attr
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|lint| lint == "dead_code") =>
        {
            true
        }
        _ => return Err("attributed helper declaration"),
    };
    let name = m.ident.to_string();
    let leaf = dir.join(format!("{name}.rs"));
    let tree = dir.join(name).join("mod.rs");
    let path = match (leaf.is_file(), tree.is_file()) {
        (true, false) => leaf,
        (false, true) => tree,
        _ => return Err("missing or ambiguous helper"),
    };
    Ok(Helper {
        path,
        allow_dead_code,
        public,
    })
}

// Merge facts across the target and all its helpers, including cached ones.
// A glob in one source invalidates local explanations in every other source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Dependencies {
    roots: BTreeSet<String>,
    glob: bool,
    bare_args: bool,
}

impl Dependencies {
    fn extend(&mut self, other: Self) {
        self.roots.extend(other.roots);
        self.glob |= other.glob;
        self.bare_args |= other.bare_args;
    }

    fn check_args(&self) -> Result<(), Reason> {
        if self.glob && self.bare_args {
            return Err("uses process arguments");
        }
        Ok(())
    }
}

#[derive(Default)]
struct Cache(BTreeMap<(PathBuf, Resolution, usize), Dependencies>);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Resolution {
    Sibling,
    Subdirectory,
    MovingLeaf,
}

fn resolution(path: &Path, explicit: bool, depth: usize) -> Resolution {
    if explicit || path.ends_with("mod.rs") {
        Resolution::Sibling
    } else if depth == 0 {
        Resolution::MovingLeaf
    } else {
        Resolution::Subdirectory
    }
}

impl Cache {
    fn visit(&mut self, path: &Path, explicit: bool, depth: usize) -> Result<Dependencies, Reason> {
        // A leaf reached implicitly at the root would change its child
        // directory when hoisted. Never reuse a nested visit for that case.
        let mode = resolution(path, explicit, depth);
        let key = (path.to_owned(), mode, depth);
        if let Some(deps) = self.0.get(&key) {
            return Ok(deps.clone());
        }
        if depth > 64 {
            return Err("helper nesting too deep");
        }
        let mut deps = Dependencies::default();
        let source = fs::read_to_string(path).map_err(|_| "cannot read source")?;
        let file = parse(&source, &mut deps, depth + 1)?;
        let dir = if mode == Resolution::Sibling {
            path.parent().unwrap().to_owned()
        } else {
            path.with_extension("")
        };
        for item in file.items {
            if let Item::Mod(m) = item
                && m.content.is_none()
            {
                if mode == Resolution::MovingLeaf {
                    return Err("moving helper changes child resolution");
                }
                let helper = child(path, &dir, &m)?;
                deps.extend(self.visit(&helper.path, has_path(&m), depth + 1)?);
            }
        }
        self.0.insert(key, deps.clone());
        Ok(deps)
    }
}

impl File {
    fn read(path: &str, cache: &mut Cache) -> Result<Self, Reason> {
        let name = integration_name(path);
        if syn::parse_str::<syn::Ident>(name).is_err()
            || ["test", "std", "core", "alloc"].contains(&name)
        {
            return Err("invalid module name");
        }
        let mut source = fs::read_to_string(path).map_err(|_| "cannot read source")?;
        let mut deps = Dependencies::default();
        let file = parse(&source, &mut deps, 0)?;
        if file.attrs.iter().any(|attr| literal(attr, "doc").is_none()) {
            return Err("inner attribute");
        }
        let mut expected = Vec::new();
        plain::collect(&file.items, name, &mut expected);
        let mut helpers = Helpers::new();
        // Replace declarations from right to left, preserving original span offsets.
        for item in file.items.into_iter().rev() {
            let Item::Mod(m) = item else { continue };
            if m.content.is_some() {
                continue;
            }
            let source_path = Path::new(path);
            let helper = child(source_path, source_path.parent().unwrap(), &m)?;
            deps.extend(cache.visit(&helper.path, has_path(&m), 0)?);
            let start = m.mod_token.span.byte_range().start;
            let end = m.ident.span().byte_range().end;
            source.replace_range(start..end, &format!("use crate::{}", m.ident));
            if let [attr] = &m.attrs[..] {
                let range = attr.pound_token.span.byte_range().start
                    ..attr.bracket_token.span.close().byte_range().end;
                source.replace_range(range, "");
            }
            helpers.insert(m.ident.to_string(), helper);
        }
        // An unrelated file must never satisfy this target's crate:: paths.
        deps.check_args()?;
        if deps.roots.iter().any(|d| !helpers.contains_key(d)) {
            return Err("uses crate:: outside shared helpers");
        }
        Ok(Self {
            path: path.to_owned(),
            expected,
            source,
            helpers,
        })
    }
}

impl Plan {
    pub fn new(files: &[String], out: &mut impl Write) -> io::Result<Self> {
        let mut plan = Self::default();
        let mut cache = Cache::default();
        let names: BTreeSet<_> = files.iter().map(|f| integration_name(f)).collect();
        for path in files {
            let file = match File::read(path, &mut cache) {
                Ok(file) => file,
                Err(reason) => {
                    writeln!(out, "Own test program for {path}: {reason}")?;
                    continue;
                }
            };
            if file.helpers.iter().any(|(name, helper)| {
                names.contains(name.as_str())
                    || plan
                        .helpers
                        .get(name)
                        .is_some_and(|existing| existing.path != helper.path)
            }) {
                writeln!(out, "Own test program for {path}: helper name collision")?;
                continue;
            }
            for (name, helper) in &file.helpers {
                plan.helpers
                    .entry(name.clone())
                    .and_modify(|shared| {
                        shared.allow_dead_code &= helper.allow_dead_code;
                        shared.public |= helper.public;
                    })
                    .or_insert_with(|| helper.clone());
            }
            plan.files.insert(integration_name(path).to_owned(), file);
        }
        Ok(plan)
    }

    pub fn write(&self, compiler: &mut std::process::Command) -> io::Result<Generated> {
        let mut generated = Generated(Vec::new());
        let mut root = String::new();
        for (name, helper) in &self.helpers {
            if helper.allow_dead_code {
                root.push_str("#[allow(dead_code)]\n");
            }
            let path = &helper.path;
            let visibility = if helper.public { "pub " } else { "" };
            root.push_str(&format!("#[path = {path:?}] {visibility}mod {name};\n"));
        }
        for (name, file) in &self.files {
            let mut path = PathBuf::from(&file.path);
            if !file.helpers.is_empty() {
                path.set_file_name(format!(".bloomery_{name}.rs"));
                generated.write(&path, &file.source)?;
                // Expansion of file! in a dependency macro must still find
                // the caller's saved property-test regressions.
                compiler.arg(format!(
                    "--remap-path-prefix={}={}",
                    path.display(),
                    file.path
                ));
            }
            root.push_str(&format!("#[path = {path:?}] mod {name};\n"));
        }
        generated.write(Path::new("_bloomery_shared.rs"), &root)?;
        Ok(generated)
    }
}

// Never overwrite originals. A failed combined compile must leave exactly
// the original input for the normal rustc invocations.
pub(super) struct Generated(Vec<PathBuf>);

impl Generated {
    fn write(&mut self, path: &Path, source: &str) -> io::Result<()> {
        let mut file = fs::File::create_new(path)?;
        self.0.push(path.into());
        file.write_all(source.as_bytes())
    }
}

impl Drop for Generated {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-082"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-090"))]
    fn glob_decisions_are_independent_of_helper_order() {
        let dir = PathBuf::from(format!("imports_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("imports.rs"), "pub use std::env::*;").unwrap();
        fs::write(dir.join("local.rs"), "fn f(args: X) { check!(args); }").unwrap();
        let path = dir.join("case.rs");
        let mut cache = Cache::default();
        for imports in ["", "mod imports;", "use std::{env::*};"] {
            for local in ["", "mod local;", "fn f(args: X) { args(); }"] {
                let eligible = imports.is_empty() || local.is_empty();
                for source in [format!("{imports} {local}"), format!("{local} {imports}")] {
                    fs::write(&path, &source).unwrap();
                    assert_eq!(
                        File::read(path.to_str().unwrap(), &mut cache).is_ok(),
                        eligible,
                        "{source}"
                    );
                }
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-081"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-082"))]
    fn globs_and_macro_parents_require_separate_programs() {
        let dir = PathBuf::from(format!("globs_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("glob.rs"), "pub use std::env::*;").unwrap();
        fs::write(dir.join("parent_path.rs"), "pub fn limit() -> u32 { macro_rules! p { ($a:tt $b:tt) => { $a::$b::LIMIT } } p!(super config) }").unwrap();
        let mut cache = Cache::default();
        let mut missed = Vec::new();
        for (name, source) in [
            (
                "shadow_fn",
                "fn args() -> u8 { 0 } fn me() -> String { use std::env::*; args().next().unwrap() }",
            ),
            (
                "shadow_param",
                "fn me(args: &[u8]) { { use std::env::*; args().next() } }",
            ),
            (
                "shadow_helper",
                "mod glob; fn args() {} fn me() { use glob::*; args(); }",
            ),
            (
                "shadow_macro",
                "fn args() {} fn me() { id!({ use std::env::*; args() }); }",
            ),
            (
                "parent_macro",
                "mod parent_path; mod config { pub const LIMIT: u32 = 99; }",
            ),
            (
                "macro_import",
                "fn me(args: X) { id!({ use x::y; args() }); }",
            ),
            ("helper_only", "mod glob; fn me(args: X) { args(); }"),
            (
                "glob_only",
                "fn me(args: X) { args(); } fn other() { use x::{y, z::*}; }",
            ),
            (
                "macro_only",
                "fn me(args: X) { args(); id!({ use x::*; }); }",
            ),
        ] {
            let path = dir.join(format!("{name}.rs"));
            fs::write(&path, source).unwrap();
            if File::read(path.to_str().unwrap(), &mut cache).is_ok() {
                missed.push(name);
            }
        }
        fs::remove_dir_all(dir).unwrap();
        assert!(missed.is_empty(), "{missed:?}");
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-077"))]
    fn explicit_helpers_share_across_target_layouts() {
        let root = format!("planner_{}", std::process::id());
        let dir = Path::new(&root);
        fs::create_dir(dir).unwrap();
        fs::create_dir_all(dir.join("tests/nested")).unwrap();
        fs::create_dir_all(dir.join("x")).unwrap();
        fs::write(dir.join("x/mod.rs"), "mod child;").unwrap();
        fs::write(dir.join("x/child.rs"), "pub fn f() {}").unwrap();
        let paths = [
            format!("{root}/tests/a.rs"),
            format!("{root}/tests/nested/main.rs"),
        ];
        for (path, prefix) in paths.iter().zip(["..", "../.."]) {
            fs::write(
                path,
                format!("#[path = \"{prefix}/x/mod.rs\"] pub(crate) mod x;"),
            )
            .unwrap();
        }
        let mut log = Vec::new();
        let plan = Plan::new(&paths, &mut log).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(plan.files.len(), 2, "{}", String::from_utf8_lossy(&log));
        assert_eq!(plan.helpers.len(), 1);
        assert!(
            plan.files
                .values()
                .all(|file| file.source.trim() == "pub(crate) use crate::x;")
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-077"))]
    fn cached_helper_resolution_is_independent_of_visit_order() {
        let dir = PathBuf::from(format!("resolution_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("leaf")).unwrap();
        let leaf = dir.join("leaf.rs");
        fs::write(&leaf, "mod child;").unwrap();
        fs::write(dir.join("child.rs"), "").unwrap();
        fs::write(dir.join("leaf/child.rs"), "#[test] fn nested() {}").unwrap();

        // The explicit leaf uses its sibling. A nested implicit leaf finds
        // a test, and hoisting an implicit leaf changes where it looks.
        let cases = [
            (true, 0, Ok(Dependencies::default())),
            (false, 1, Err("shared helper contains tests")),
            (false, 0, Err("moving helper changes child resolution")),
        ];
        for first in &cases {
            for second in &cases {
                let mut cache = Cache::default();
                for (explicit, depth, expected) in [first, second] {
                    assert_eq!(&cache.visit(&leaf, *explicit, *depth), expected);
                }
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-080"))]
    fn cached_parent_paths_depend_on_depth() {
        let path = PathBuf::from(format!("parent_{}.rs", std::process::id()));
        fs::write(&path, "pub fn f() { super::config::f(); }").unwrap();
        for order in [[0, 1], [1, 0]] {
            let mut cache = Cache::default();
            for depth in order {
                let deps = cache.visit(&path, true, depth).unwrap();
                assert_eq!(deps.roots.contains("config"), depth == 0);
            }
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-079"))]
    fn dead_code_allowance_requires_every_declaration() {
        let dir = format!("lint_{}", std::process::id());
        fs::create_dir(&dir).unwrap();
        fs::write(format!("{dir}/helper.rs"), "fn unused() {}").unwrap();
        let paths = [format!("{dir}/a.rs"), format!("{dir}/b.rs")];
        for mask in 0..4 {
            for (index, path) in paths.iter().enumerate() {
                let attr = if mask & (1 << index) != 0 {
                    "#[allow(dead_code)]"
                } else {
                    ""
                };
                fs::write(path, format!("{attr} mod helper;")).unwrap();
            }
            let plan = Plan::new(&paths, &mut Vec::new()).unwrap();
            assert_eq!(plan.files.len(), 2);
            let _generated = plan
                .write(&mut std::process::Command::new("rustc"))
                .unwrap();
            let root = fs::read_to_string("_bloomery_shared.rs").unwrap();
            assert_eq!(root.contains("#[allow(dead_code)]"), mask == 3);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-078"))]
    fn only_literal_inner_docs_are_safe() {
        for (source, expected) in [
            ("//! module notes\n", true),
            ("#![doc = include_str!(\"notes\")]", false),
            ("#![allow(unused)]", false),
        ] {
            let path = format!("docs_{}.rs", std::process::id());
            fs::write(&path, source).unwrap();
            let planned = File::read(&path, &mut Cache::default()).is_ok();
            fs::remove_file(path).unwrap();
            assert_eq!(planned, expected);
        }
    }
}
