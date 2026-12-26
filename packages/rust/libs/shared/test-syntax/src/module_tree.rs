//! Rust source files reachable from a target root through `mod` declarations.

use crate::AnalysisSession;
use crate::analysis::ParsedRustFile;
use crate::{module_child_dir, module_paths};
use proc_macro2::TokenStream;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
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
        let result = session.project(&path, move |parsed| {
            let confined = inherited || is_confined(&parsed.syntax.attrs, &confines);
            let mut collector = ModuleCollector {
                prefix: prefix.clone(),
                module_dir,
                confined,
                confines: &confines,
                children: Vec::new(),
            };
            collector.visit_file(&parsed.syntax);
            (
                parsed.path.clone(),
                collector.children,
                run(parsed, confined, &prefix),
            )
        });
        (path, result)
    };
    let dir = entry.parent().unwrap_or(Path::new(".")).to_path_buf();
    let root = submit((entry.to_owned(), dir, false, String::new()));
    move |visited| {
        let mut results = Vec::new();
        let mut pending = vec![root];
        while let Some((path, job)) = pending.pop() {
            match job.finish() {
                Ok((canonical, children, value)) => {
                    if visited.insert(canonical) {
                        pending.extend(children.into_iter().rev().map(&submit));
                        results.push(Ok(value));
                    }
                }
                Err(message) => results.push(Err(ModuleSourceError { path, message })),
            }
        }
        results
    }
}

fn is_confined(attrs: &[syn::Attribute], confines: &dyn Fn(&TokenStream) -> bool) -> bool {
    attrs.iter().any(|attr| {
        matches!(&attr.meta, syn::Meta::List(list) if list.path.is_ident("cfg") && confines(&list.tokens))
    })
}

struct ModuleCollector<'a> {
    module_dir: PathBuf,
    confined: bool,
    confines: &'a dyn Fn(&TokenStream) -> bool,
    prefix: String,
    children: Vec<Module>,
}

impl<'ast> Visit<'ast> for ModuleCollector<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let confined = self.confined || is_confined(&item.attrs, self.confines);
        let prefix = format!("{}{}::", self.prefix, item.ident);
        if item.content.is_some() {
            let previous = (self.module_dir.clone(), self.confined);
            self.module_dir = previous.0.join(item.ident.to_string());
            self.confined = confined;
            let parent = std::mem::replace(&mut self.prefix, prefix);
            visit::visit_item_mod(self, item);
            self.prefix = parent;
            (self.module_dir, self.confined) = previous;
            return;
        }
        for path in module_paths(item, &self.module_dir, Path::is_file) {
            if path.is_file() {
                let child_dir = module_child_dir(&path);
                self.children
                    .push((path, child_dir, confined, prefix.clone()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::project_modules;
    use crate::AnalysisSession;
    use std::collections::BTreeSet;
    use std::fs;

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
