//! Static test wait policy over Cargo targets and Playwright suite sources.
use bloomery_cargo_metadata::Metadata;
use bloomery_model::{Diagnostic, slow_tests::SlowTests, sort_diagnostics};
use bloomery_scanning::{FilesystemTree, SourceTree, slow_tests};
use std::path::Path;

pub fn check(root: &Path, policy: &SlowTests, specs: &[String]) -> Result<(), Vec<Diagnostic>> {
    let root = root
        .canonicalize()
        .map_err(|error| vec![source_error(error.to_string())])?;
    let mut diagnostics = Vec::new();
    if root.join("Cargo.toml").exists() {
        match Metadata::load(&root) {
            Ok(metadata) => {
                let mut targets = metadata
                    .workspace_packages()
                    .flat_map(|p| &p.targets)
                    .map(|t| (t.src_path.clone(), t.has_kind(&["test"])))
                    .collect::<Vec<_>>();
                // Visit shared integration helpers in test scope first.
                targets.sort_by_key(|(_, integration)| !integration);
                diagnostics.extend(slow_tests::rust_targets(&root, &targets, policy));
            }
            Err(error) => diagnostics.push(source_error(error)),
        }
    }
    let tree = FilesystemTree::new(&root);
    match tree.paths() {
        Ok(paths) => {
            for name in paths {
                let path = Path::new(&name);
                if policy.exceptions.contains(path) || !playwright_source(path, policy, specs) {
                    continue;
                }
                match tree.read(&name) {
                    Ok(source) => diagnostics.extend(slow_tests::playwright_waits(
                        path,
                        &source,
                        policy.threshold_ms,
                    )),
                    Err(error) => diagnostics.push(source_error(error).at(path, None)),
                }
            }
        }
        Err(error) => diagnostics.push(source_error(error)),
    }
    sort_diagnostics(&mut diagnostics);
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

fn source_error(message: String) -> Diagnostic {
    Diagnostic::new("SlowTestSourceError", message)
}

fn playwright_source(path: &Path, policy: &SlowTests, specs: &[String]) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts")
    ) && (policy
        .playwright_roots
        .iter()
        .any(|root| path.starts_with(root))
        || specs
            .iter()
            .any(|pattern| bloomery_glob::path_matches(pattern, path)))
}
