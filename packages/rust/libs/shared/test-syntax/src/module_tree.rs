//! Rust source files reachable from a target root through `mod` declarations.

use crate::AnalysisSession;
use crate::analysis::ParsedRustFile;
use crate::{module_child_dir, module_paths};
use proc_macro2::TokenStream;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use syn::visit::{self, Visit};

/// A source file in a module tree that could not be read or parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSourceError {
    pub path: PathBuf,
    pub message: String,
}

/// Keep the non-Send tree with its owner. The caller controls traversal
/// order and deduplication, including the first scope of shared helpers.
pub fn project_modules<T: Send + 'static>(
    entry: &Path,
    session: &AnalysisSession,
    visited: &mut BTreeSet<PathBuf>,
    confines: fn(&TokenStream) -> bool,
    project: impl Fn(&ParsedRustFile, bool, &str) -> T + Clone + Send + 'static,
) -> Vec<Result<T, ModuleSourceError>> {
    prepare_modules(entry, session, confines, project)(visited)
}

type Module = (PathBuf, PathBuf, bool, String);

/// Start a target now. Resolve visits only when collecting its results, so
/// aliases keep the same first scope even if their projections finish early.
pub fn prepare_modules<'a, T: Send + 'static>(
    entry: &Path,
    session: &'a AnalysisSession,
    confines: fn(&TokenStream) -> bool,
    project: impl Fn(&ParsedRustFile, bool, &str) -> T + Clone + Send + 'static,
) -> impl FnOnce(&mut BTreeSet<PathBuf>) -> Vec<Result<T, ModuleSourceError>> + 'a {
    let submit = move |(path, module_dir, inherited, prefix): Module| {
        let run = project.clone();
        let result = session.project_with_owner(&path, move |owner, parsed| {
            let confined = inherited || conditions(&parsed.syntax.attrs).any(confines);
            let children = owner
                .modules
                .resolve(parsed, &module_dir, &prefix, confined, confines);
            (
                parsed.path.clone(),
                children,
                run(parsed, confined, &prefix),
            )
        });
        (path, result)
    };
    traverse(entry, session, submit)
}

// Scope is computed from the original cfg tokens. Candidate paths remain
// relative until the consuming target supplies its own module directory.
#[derive(serde::Serialize, serde::Deserialize)]
struct ModuleFacts<T> {
    path: PathBuf,
    confined: bool,
    children: Vec<(String, Vec<PathBuf>, bool)>,
    value: T,
}

fn extract_modules<T>(
    owner: &AnalysisSession,
    file: &ParsedRustFile,
    confines: fn(&TokenStream) -> bool,
    value: T,
) -> ModuleFacts<T> {
    ModuleFacts {
        path: file.path.clone(),
        confined: conditions(&file.syntax.attrs).any(confines),
        children: owner
            .modules
            .declarations(file)
            .iter()
            .map(|decl| {
                (
                    decl.prefix.clone(),
                    decl.paths.clone(),
                    decl.conditions.iter().any(confines),
                )
            })
            .collect(),
        value,
    }
}

impl AnalysisSession {
    pub fn release_modules<T: 'static>(&self) {
        self.release::<ModuleFacts<T>>();
    }
}

impl crate::AnalysisPlan {
    pub fn cacheable_modules<
        T: serde::Serialize + serde::de::DeserializeOwned + Send + Sync + 'static,
    >(
        &mut self,
        policy: impl serde::Serialize,
        confines: fn(&TokenStream) -> bool,
        extract: impl Fn(&ParsedRustFile) -> T + Send + Sync + 'static,
    ) {
        self.cacheable(policy, move |owner, file| {
            extract_modules(owner, file, confines, extract(file))
        });
    }

    pub fn modules<T: Send + Sync + 'static>(
        &mut self,
        confines: fn(&TokenStream) -> bool,
        extract: impl Fn(&ParsedRustFile) -> T + Send + Sync + 'static,
    ) {
        self.register(move |owner, file| extract_modules(owner, file, confines, extract(file)));
    }
}

pub fn prepare_facts<'a, F: Send + Sync + 'static, T: Send + 'static>(
    entry: &Path,
    session: &'a AnalysisSession,
    confines: fn(&TokenStream) -> bool,
    extract: impl Fn(&ParsedRustFile) -> F + Clone + Send + 'static,
    project: impl Fn(&F, bool, &str) -> T + Clone + Send + 'static,
) -> impl FnOnce(&mut BTreeSet<PathBuf>) -> Vec<Result<T, ModuleSourceError>> + 'a {
    traverse(entry, session, move |(path, dir, inherited, prefix)| {
        let extract = extract.clone();
        let project = project.clone();
        let task = session.derive(
            &path,
            move |owner, file| extract_modules(owner, file, confines, extract(file)),
            move |facts| {
                let confined = inherited || facts.confined;
                let mut children = Vec::new();
                for (suffix, candidates, scoped) in &facts.children {
                    for candidate in candidates {
                        let path = dir.join(candidate);
                        if path.is_file() {
                            let child_dir = module_child_dir(&path);
                            children.push((
                                path,
                                child_dir,
                                confined || *scoped,
                                format!("{prefix}{suffix}"),
                            ));
                        }
                    }
                }
                (
                    facts.path.clone(),
                    children,
                    project(&facts.value, confined, &prefix),
                )
            },
        );
        (path, task)
    })
}

type VisitJob<T> = (
    PathBuf,
    crate::analysis::Projection<(PathBuf, Vec<Module>, T)>,
);

fn traverse<'a, T: 'a>(
    entry: &Path,
    session: &'a AnalysisSession,
    submit: impl Fn(Module) -> VisitJob<T> + 'a,
) -> impl FnOnce(&mut BTreeSet<PathBuf>) -> Vec<Result<T, ModuleSourceError>> + 'a {
    let dir = entry.parent().unwrap_or(Path::new(".")).to_path_buf();
    let root = submit((entry.to_owned(), dir, false, String::new()));
    move |visited| {
        let mut results = Vec::new();
        let mut pending = Vec::new();
        let mut current = Some(root);
        while let Some((path, job)) = current.take() {
            match job.finish() {
                Ok((canonical, children, value)) => {
                    if visited.insert(canonical) {
                        if !children.is_empty() {
                            pending.push(session.prefetch(children.into_iter().map(&submit)));
                        }
                        results.push(Ok(value));
                    }
                }
                Err(message) => results.push(Err(ModuleSourceError { path, message })),
            }
            while let Some(siblings) = pending.last_mut() {
                current = siblings.next();
                if current.is_some() {
                    break;
                }
                pending.pop();
            }
        }
        results
    }
}

fn conditions(attrs: &[syn::Attribute]) -> impl Iterator<Item = &TokenStream> {
    attrs.iter().filter_map(|attr| match &attr.meta {
        syn::Meta::List(list) if list.path.is_ident("cfg") => Some(&list.tokens),
        _ => None,
    })
}

// Syntax and cfg token streams stay on the canonical file's owner. Paths
// and scope depend on how each target reaches the file.
#[derive(Default)]
pub(crate) struct ModuleIndex(RefCell<HashMap<PathBuf, Rc<[Declaration]>>>);

impl ModuleIndex {
    fn declarations(&self, file: &ParsedRustFile) -> Rc<[Declaration]> {
        let mut files = self.0.borrow_mut();
        files
            .entry(file.path.clone())
            .or_insert_with(|| {
                let mut collector = ModuleCollector::default();
                collector.visit_file(&file.syntax);
                collector.declarations.into()
            })
            .clone()
    }

    fn resolve(
        &self,
        file: &ParsedRustFile,
        directory: &Path,
        prefix: &str,
        inherited: bool,
        confines: fn(&TokenStream) -> bool,
    ) -> Vec<Module> {
        let mut children = Vec::new();
        for declaration in self.declarations(file).iter() {
            let confined = inherited || declaration.conditions.iter().any(confines);
            for candidate in &declaration.paths {
                let path = directory.join(candidate);
                if path.is_file() {
                    let child_dir = module_child_dir(&path);
                    children.push((
                        path,
                        child_dir,
                        confined,
                        format!("{prefix}{}", declaration.prefix),
                    ));
                }
            }
        }
        children
    }
}

struct Declaration {
    prefix: String,
    conditions: Vec<TokenStream>,
    paths: Vec<PathBuf>,
}

#[derive(Default)]
struct ModuleCollector {
    directory: PathBuf,
    prefix: String,
    conditions: Vec<TokenStream>,
    declarations: Vec<Declaration>,
}

impl<'ast> Visit<'ast> for ModuleCollector {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let depth = self.conditions.len();
        self.conditions.extend(conditions(&item.attrs).cloned());
        let prefix = format!("{}{}::", self.prefix, item.ident);
        if item.content.is_some() {
            self.directory.push(item.ident.to_string());
            let parent = std::mem::replace(&mut self.prefix, prefix);
            visit::visit_item_mod(self, item);
            self.prefix = parent;
            self.directory.pop();
        } else {
            self.declarations.push(Declaration {
                prefix,
                conditions: self.conditions.clone(),
                // Retain both default candidates until the target directory is known.
                paths: module_paths(item, &self.directory, |_| true),
            });
        }
        self.conditions.truncate(depth);
    }
}

#[cfg(test)]
mod tests {
    use super::project_modules;
    use crate::AnalysisSession;
    use std::collections::BTreeSet;
    use std::fs;

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-011"))]
    fn a_second_policy_reuses_declarations_including_leaves() {
        let root = std::env::temp_dir().join(format!("module-reuse-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let entry = root.join("lib.rs");
        fs::write(&entry, "#[cfg(test)] mod child;").unwrap();
        fs::write(root.join("child.rs"), "").unwrap();
        let session = AnalysisSession::new();
        let scopes = |predicate| {
            project_modules(
                &entry,
                &session,
                &mut BTreeSet::new(),
                predicate,
                |_, scoped, _| scoped,
            )
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
        };
        assert_eq!(scopes(|_| true), [false, true]);
        let original = session.modules.0.borrow().clone();
        assert_eq!(original.len(), 2);
        assert_eq!(scopes(|_| false), [false, false]);
        for (file, declarations) in original {
            assert!(std::rc::Rc::ptr_eq(
                &session.modules.0.borrow()[&file],
                &declarations
            ));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-012"))]
    fn aliases_resolve_candidates_and_scope_for_each_target() {
        let root = std::env::temp_dir().join(format!("module-alias-{}", std::process::id()));
        fs::create_dir_all(root.join("one/group")).unwrap();
        fs::create_dir_all(root.join("two/group/nested")).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let first = root.join("one/lib.rs");
        let second = root.join("two/lib.rs");
        fs::write(&first, "#[cfg(test)] mod group { mod nested; } mod later;").unwrap();
        std::os::unix::fs::symlink(&first, &second).unwrap();
        let left = root.join("one/group/nested.rs");
        let right = root.join("two/group/nested/mod.rs");
        let later = root.join("two/later.rs");
        fs::write(&left, "").unwrap();
        fs::write(&right, "").unwrap();

        let (_, workers) = crate::RustWorkers::reserve(8);
        let session = workers.session();
        let walk = |entry: &std::path::Path, predicate| {
            project_modules(
                entry,
                &session,
                &mut BTreeSet::new(),
                predicate,
                |file, scoped, prefix| (file.path.clone(), scoped, prefix.to_owned()),
            )
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
        };
        assert_eq!(
            walk(&first, |_| true),
            [
                (first.clone(), false, String::new()),
                (left, true, "group::nested::".into()),
            ]
        );
        assert_eq!(
            walk(&second, |_| false)[1],
            (right.clone(), false, "group::nested::".into())
        );
        fs::write(&later, "").unwrap();
        assert_eq!(
            walk(&second, |_| true),
            [
                (first, false, String::new()),
                (right, true, "group::nested::".into()),
                (later, false, "later::".into()),
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SUPPRESSIONS-002"))]
    fn walks_out_of_line_inline_and_path_modules_once() {
        let root = std::env::temp_dir().join("bloomery-module-tree-walk");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/outer/inner")).expect("directories");
        fs::write(
            root.join("src/lib.rs"),
            "mod a;\nmod outer { mod inner; }\n#[path = \"custom.rs\"] mod renamed;\nmod missing;\n",
        )
        .expect("lib");
        fs::write(root.join("src/a.rs"), "mod b;\n").expect("a");
        fs::create_dir_all(root.join("src/a")).expect("a directory");
        fs::write(root.join("src/a/b.rs"), "").expect("b");
        fs::write(root.join("src/outer/inner.rs"), "").expect("inner");
        fs::write(root.join("src/custom.rs"), "").expect("custom");
        let session = AnalysisSession::new();
        let mut visited = BTreeSet::new();
        let files = project_modules(
            &root.join("src/lib.rs"),
            &session,
            &mut visited,
            |_| false,
            |file, _, _| file.path.clone(),
        )
        .into_iter()
        .map(|file| {
            let path = file.expect("parsed");
            let relative = path
                .strip_prefix(fs::canonicalize(&root).expect("root"))
                .expect("inside root")
                .to_string_lossy()
                .into_owned();
            relative
        })
        .collect::<BTreeSet<_>>();
        assert_eq!(
            files,
            BTreeSet::from(
                [
                    "src/lib.rs",
                    "src/a.rs",
                    "src/a/b.rs",
                    "src/outer/inner.rs",
                    "src/custom.rs"
                ]
                .map(str::to_owned)
            )
        );
        assert!(
            project_modules(
                &root.join("src/a.rs"),
                &session,
                &mut visited,
                |_| false,
                |_, _, _| ()
            )
            .is_empty()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-UNUSED-013"))]
    fn confining_cfg_modules_and_files_are_scoped() {
        let confines = |predicate: &proc_macro2::TokenStream| {
            let predicate = predicate.to_string();
            predicate == "test" || predicate.starts_with("all (test")
        };
        let root = std::env::temp_dir().join("bloomery-module-tree-scopes");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/tests")).expect("directories");
        fs::write(
            root.join("src/lib.rs"),
            "mod plain;\n#[cfg(test)] mod tests;\nmod inner_only;\n#[cfg(all(test, unix))] mod wrapped { mod deep; }\n",
        )
        .expect("lib");
        fs::write(root.join("src/plain.rs"), "").expect("plain");
        fs::write(root.join("src/tests.rs"), "mod child;\n").expect("tests");
        fs::write(root.join("src/tests/child.rs"), "").expect("child");
        fs::write(root.join("src/inner_only.rs"), "#![cfg(test)]\n").expect("inner");
        fs::create_dir_all(root.join("src/wrapped")).expect("wrapped");
        fs::write(root.join("src/wrapped/deep.rs"), "").expect("deep");
        let canonical = fs::canonicalize(&root).expect("root");
        let scopes = project_modules(
            &root.join("src/lib.rs"),
            &AnalysisSession::new(),
            &mut BTreeSet::new(),
            confines,
            |file, scoped, _| (file.path.clone(), scoped),
        )
        .into_iter()
        .map(|file| {
            let (parsed, confined) = file.expect("parsed");
            let path = parsed
                .strip_prefix(&canonical)
                .expect("inside root")
                .to_string_lossy()
                .into_owned();
            (path, confined)
        })
        .collect::<BTreeSet<_>>();
        assert_eq!(
            scopes,
            BTreeSet::from([
                ("src/inner_only.rs".to_owned(), true),
                ("src/lib.rs".to_owned(), false),
                ("src/plain.rs".to_owned(), false),
                ("src/tests.rs".to_owned(), true),
                ("src/tests/child.rs".to_owned(), true),
                ("src/wrapped/deep.rs".to_owned(), true),
            ])
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-010"))]
    fn queued_siblings_and_roots_keep_first_depth_first_scope() {
        let root = std::env::temp_dir().join(format!("tree-order-{}", std::process::id()));
        fs::create_dir_all(root.join("first")).unwrap();
        fs::write(
            root.join("lib.rs"),
            "#[cfg(test)] mod first; mod shared; mod bad;",
        )
        .unwrap();
        fs::write(
            root.join("first.rs"),
            r#"#[path = "../shared.rs"] mod nested; mod error;"#,
        )
        .unwrap();
        fs::write(root.join("shared.rs"), "fn shared() {}").unwrap();
        fs::write(root.join("first/error.rs"), "fn unfinished(").unwrap();
        fs::write(root.join("bad.rs"), "fn invalid(").unwrap();
        for jobs in [1, 8] {
            let session = crate::RustWorkers::reserve(jobs).1.session();
            let mut visited = BTreeSet::new();
            let paths = [root.join("lib.rs"), root.join("shared.rs")];
            let roots = paths.iter().map(|path| {
                super::prepare_modules(
                    path,
                    &session,
                    |tokens| tokens.to_string() == "test",
                    |_, scoped, prefix| format!("{scoped} {prefix}"),
                )
            });
            let results = session
                .prefetch(roots)
                .flat_map(|finish| finish(&mut visited))
                .map(|result| {
                    result.unwrap_or_else(|error| {
                        error
                            .path
                            .strip_prefix(&root)
                            .unwrap()
                            .display()
                            .to_string()
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(
                results,
                [
                    "false ",
                    "true first::",
                    "true first::nested::",
                    "first/error.rs",
                    "bad.rs"
                ]
            );
            assert_eq!(session.parse_count(), 5);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
