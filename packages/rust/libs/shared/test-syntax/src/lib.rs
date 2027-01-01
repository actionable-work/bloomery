//! Rust source ingestion, target traversal and syntax-only test policies.
pub mod analysis;
mod facts;
pub use facts::AnalysisPlan;
pub mod module_tree;
use crate::positions::SourceMap;
pub use analysis::{AnalysisSession, RustWorkers};
pub mod playwright;
pub mod positions;
pub mod stored;
pub mod timed;
pub mod tokens;
use bloomery_model::Diagnostic;
use bloomery_model::slow_tests::TimedTest;
use std::path::{Path, PathBuf};
use syn::{
    Expr, Meta,
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

pub fn rust(
    path: &Path,
    source: &str,
    syntax: &syn::File,
    test_scope: bool,
    threshold: u64,
) -> Vec<Diagnostic> {
    scoped_waits(path, source, syntax, threshold)
        .into_iter()
        .filter_map(|(local, diagnostic)| (test_scope || local).then_some(diagnostic))
        .collect()
}

/// Classify local scopes once. Integration targets can promote the entire file.
pub fn scoped_waits(
    path: &Path,
    source: &str,
    syntax: &syn::File,
    threshold: u64,
) -> Vec<(bool, Diagnostic)> {
    let mut visitor = RustWaits {
        path,
        positions: SourceMap::new(source),
        test_scope: false,
        threshold,
        diagnostics: Vec::new(),
    };
    visitor.visit_file(syntax);
    visitor.diagnostics
}

struct RustWaits<'a> {
    path: &'a Path,
    positions: SourceMap<'a>,
    test_scope: bool,
    threshold: u64,
    diagnostics: Vec<(bool, Diagnostic)>,
}

pub fn test_predicate(tokens: &proc_macro2::TokenStream) -> bool {
    syn::parse2::<syn::Path>(tokens.clone()).is_ok_and(|path| path.is_ident("test"))
}

fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| matches!(&attr.meta, Meta::List(list) if list.path.is_ident("cfg") && test_predicate(&list.tokens)))
}

pub fn slow_reason(list: &syn::MetaList) -> bool {
    let Ok(pair) = list.parse_args::<syn::MetaNameValue>() else {
        return false;
    };
    pair.path.is_ident("slow")
        && matches!(pair.value, Expr::Lit(value) if matches!(&value.lit, syn::Lit::Str(reason) if !reason.value().trim().is_empty()))
}

fn exempt(attr: &syn::Attribute) -> bool {
    if !attr.path().is_ident("cfg_attr") {
        return false;
    }
    let Ok(args) = attr.parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated)
    else {
        return false;
    };
    matches!(args.first(), Some(Meta::List(list)) if list.path.is_ident("any") && list.tokens.is_empty())
        && args.iter().skip(1).any(|m| matches!(m, Meta::List(list) if list.path.is_ident("bloomery") && slow_reason(list)))
}

impl<'ast> Visit<'ast> for RustWaits<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let previous = self.test_scope;
        self.test_scope |= test_only(&item.attrs);
        visit::visit_item_mod(self, item);
        self.test_scope = previous;
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if item.attrs.iter().any(exempt) {
            return;
        }
        let previous = self.test_scope;
        self.test_scope |= is_test_fn(&item.attrs) || test_only(&item.attrs);
        visit::visit_item_fn(self, item);
        self.test_scope = previous;
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Some((name, ms)) = sleep(call)
            && ms >= self.threshold
        {
            self.diagnostics.push((
                self.test_scope,
                Diagnostic::new(
                    "SlowTest",
                    format!("{name} waits {ms} ms. Inject or pause a clock instead."),
                )
                .at_location(
                    self.positions
                        .location(self.path, call.func.span().byte_range()),
                ),
            ));
        }
        visit::visit_expr_call(self, call);
    }
}

fn sleep(call: &syn::ExprCall) -> Option<(String, u64)> {
    let Expr::Path(func) = call.func.as_ref() else {
        return None;
    };
    let last = &func.path.segments.last()?.ident;
    if last != "sleep" && last != "sleep_until" {
        return None;
    }
    let name = func
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    if !matches!(
        name.as_str(),
        "std::thread::sleep"
            | "thread::sleep"
            | "tokio::time::sleep"
            | "time::sleep"
            | "sleep"
            | "tokio::time::sleep_until"
            | "time::sleep_until"
            | "sleep_until"
            | "std::thread::sleep_until"
            | "thread::sleep_until"
    ) {
        return None;
    }
    let mut arg = call.args.first()?;
    if last == "sleep_until"
        && let Expr::Binary(sum) = arg
        && matches!(sum.op, syn::BinOp::Add(_))
    {
        arg = &sum.right;
    }
    Some((name, duration_ms(arg)?))
}

fn duration_ms(arg: &Expr) -> Option<u64> {
    let Expr::Call(duration) = arg else {
        return None;
    };
    let Expr::Path(func) = duration.func.as_ref() else {
        return None;
    };
    let mut segments = func.path.segments.iter().rev();
    let constructor = &segments.next()?.ident;
    if segments.next()?.ident != "Duration" || duration.args.len() != 1 {
        return None;
    }
    let Expr::Lit(value) = duration.args.first()? else {
        return None;
    };
    let syn::Lit::Int(number) = &value.lit else {
        return None;
    };
    let n = number.base10_parse::<u64>().ok()?;
    match constructor.to_string().as_str() {
        "from_millis" => Some(n),
        "from_secs" => Some(n.saturating_mul(1000)),
        _ => None,
    }
}

/// Whether the attributes mark a test function (`#[test]` or `#[*::test]`).
pub fn is_test_fn(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "test")
    })
}

pub fn module_paths(
    module: &syn::ItemMod,
    module_dir: &Path,
    exists: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    module_candidates(module, module_dir).resolve(Path::new(""), exists)
}

/// Resolve an out-of-line declaration only after its target directory is known.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub enum ModuleCandidates {
    Explicit(Vec<PathBuf>),
    Conventional(PathBuf, PathBuf),
}

impl ModuleCandidates {
    pub fn resolve(&self, dir: &Path, exists: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        match self {
            Self::Explicit(paths) => paths.iter().map(|path| dir.join(path)).collect(),
            Self::Conventional(first, second) => {
                let first = dir.join(first);
                let second = dir.join(second);
                if exists(&second) {
                    if exists(&first) {
                        vec![first, second]
                    } else {
                        vec![second]
                    }
                } else {
                    vec![first]
                }
            }
        }
    }
}

pub fn module_candidates(module: &syn::ItemMod, module_dir: &Path) -> ModuleCandidates {
    let explicit = module
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("path"))
        .filter_map(|attr| match &attr.meta {
            syn::Meta::NameValue(value) => match &value.value {
                syn::Expr::Lit(expression) => match &expression.lit {
                    syn::Lit::Str(path) => Some(path.value()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .map(|path| module_dir.join(path))
        .collect::<Vec<_>>();
    if !explicit.is_empty() {
        return ModuleCandidates::Explicit(explicit);
    }
    let name = module.ident.to_string();
    ModuleCandidates::Conventional(
        module_dir.join(format!("{name}.rs")),
        module_dir.join(name).join("mod.rs"),
    )
}

/// Directory holding child module files of the module loaded from `path`.
pub fn module_child_dir(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or(Path::new("."));
    if path.file_name().is_some_and(|name| name == "mod.rs") {
        parent.to_path_buf()
    } else {
        parent.join(path.file_stem().unwrap_or_default())
    }
}

pub fn collect_tests(
    items: &[syn::Item],
    prefix: &str,
    path: &Path,
    positions: &SourceMap<'_>,
    tests: &mut Vec<TimedTest>,
) {
    for item in items {
        match item {
            syn::Item::Mod(module) => {
                if let Some((_, children)) = &module.content {
                    collect_tests(
                        children,
                        &format!("{prefix}{}::", module.ident),
                        path,
                        positions,
                        tests,
                    );
                }
            }
            syn::Item::Fn(function) if is_test_fn(&function.attrs) => {
                let ident = &function.sig.ident;
                tests.push(TimedTest {
                    name: format!("{prefix}{ident}"),
                    location: positions.location(path, ident.span().byte_range()),
                    exempt: function.attrs.iter().any(exempt),
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-007"))]
    fn blank_or_conditional_reasons_do_not_suppress_waits() {
        let source = r#"
            #[test] #[cfg_attr(any(), bloomery(slow = "  "))]
            fn first() { sleep(Duration::from_secs(1)); }
            #[test] #[cfg_attr(feature = "x", bloomery(slow = "real clock"))]
            fn second() { sleep(Duration::from_secs(1)); }
        "#;
        let file = syn::parse_file(source).unwrap();
        assert_eq!(
            rust(Path::new("src/lib.rs"), source, &file, false, 1000).len(),
            2
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-008"))]
    fn a_bare_tag_does_not_exempt_a_wait() {
        let source = "test('timer', {tag:['@bloomery:slow']}, () => page.waitForTimeout(1500))";
        assert_eq!(
            playwright::playwright_waits(Path::new("clock.spec.ts"), source, 1000).len(),
            1
        );
    }
}
