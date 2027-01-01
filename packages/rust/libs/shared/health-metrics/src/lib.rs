//! Source-only Rust metrics used by the static code-health check.

use bloomery_diagnostics::Diagnostic;
pub use bloomery_test_syntax::AnalysisSession;
pub use bloomery_test_syntax::tokens::HealthToken;
use bloomery_test_syntax::tokens::{
    CompactToken, LocatedToken, ReportTokens, SourceRange, TokenProjection, Vocabulary,
};
use bloomery_test_syntax::{ModuleCandidates, module_candidates};
use bloomery_test_syntax::{is_test_fn, module_child_dir};
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

pub use bloomery_source_model::{HealthSourceCrate, HealthTarget};

pub type HealthCallable = CallableMetrics<HealthToken>;
pub type HealthCrateMetrics = HealthMetrics<HealthToken>;
pub type CompactHealthCrateMetrics = HealthMetrics<CompactToken>;

pub type IndexedHealthCrateMetrics = HealthMetrics<u32>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CallableMetrics<T> {
    pub identity: String,
    pub path: String,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub cyclomatic: usize,
    pub nesting: usize,
    pub body_tokens: Vec<T>,
    pub duplicate_token_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OpaqueSource {
    pub path: String,
    pub line: usize,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthMetrics<T> {
    pub name: String,
    pub manifest_path: String,
    pub sources: Vec<String>,
    pub opaque_sources: Vec<OpaqueSource>,
    pub sloc: usize,
    pub callables: Vec<CallableMetrics<T>>,
    pub duplicate_tokens: usize,
    pub callable_tokens: usize,
}

/// Analyze all selected crates together so token clones can cross crate
/// boundaries while every physical source file is parsed at most once.
pub fn analyze_code_health(
    root: &Path,
    crates: &[HealthSourceCrate],
    duplicate_min_tokens: usize,
    session: &AnalysisSession,
) -> Result<Vec<HealthCrateMetrics>, Vec<Diagnostic>> {
    analyze(root, crates, duplicate_min_tokens, session)
}

/// Collect the same metrics for reports that only need callable locations,
/// token counts and duplicate coverage.
pub fn analyze_compact_code_health(
    root: &Path,
    crates: &[HealthSourceCrate],
    duplicate_min_tokens: usize,
    session: &AnalysisSession,
) -> Result<Vec<CompactHealthCrateMetrics>, Vec<Diagnostic>> {
    analyze(root, crates, duplicate_min_tokens, session)
}

/// CLI scoring needs exact matches and counts but no token spellings
/// once coverage is known.
pub fn analyze_indexed_code_health(
    root: &Path,
    crates: &[HealthSourceCrate],
    duplicate_min_tokens: usize,
    session: &AnalysisSession,
) -> Result<Vec<IndexedHealthCrateMetrics>, Vec<Diagnostic>> {
    analyze(root, crates, duplicate_min_tokens, session)
}

fn analyze<T: TokenProjection>(
    root: &Path,
    crates: &[HealthSourceCrate],
    duplicate_min_tokens: usize,
    session: &AnalysisSession,
) -> Result<Vec<HealthMetrics<T>>, Vec<Diagnostic>> {
    let root = match std::fs::canonicalize(root) {
        Ok(root) => root,
        Err(error) => {
            return Err(vec![Diagnostic::new(
                "HealthSourceError",
                format!("Unable to resolve workspace root: {error}"),
            )]);
        }
    };
    let mut output = crates
        .iter()
        .map(|crate_source| HealthMetrics {
            name: crate_source.name.clone(),
            manifest_path: crate_source.manifest_path.clone(),
            sources: Vec::new(),
            opaque_sources: Vec::new(),
            sloc: 0,
            callables: Vec::new(),
            duplicate_tokens: 0,
            callable_tokens: 0,
        })
        .collect::<Vec<_>>();
    let mut diagnostics = Vec::new();
    let mut roots = Vec::new();
    for (index, krate) in crates.iter().enumerate() {
        for target in &krate.targets {
            let path = root
                .join(&krate.manifest_path)
                .parent()
                .unwrap_or(&root)
                .join(&target.path);
            let dir = path.parent().unwrap_or(&root).to_owned();
            roots.push((index, path, dir));
        }
    }
    let batch = |paths: Vec<_>| {
        session.prefetch(
            paths
                .into_iter()
                .map(|(index, path, dir)| (index, submit::<T>(&root, session, path, dir))),
        )
    };
    let mut pending = vec![batch(roots)];
    let mut measured = Vec::new();
    let mut visited = BTreeSet::new();
    while let Some(batch_jobs) = pending.last_mut() {
        let Some((index, task)) = batch_jobs.next() else {
            pending.pop();
            continue;
        };
        let (path, task) = match task {
            Ok(pair) => pair,
            Err(error) => {
                diagnostics.push(error);
                continue;
            }
        };
        if !visited.insert((index, path.clone())) {
            continue;
        }
        match task.finish() {
            Err(error) => {
                diagnostics.push(Diagnostic::new("HealthSourceError", error).at(path, Some(1)))
            }
            Ok((file, children)) => {
                measured.push((index, file));
                if !children.is_empty() {
                    let children = children
                        .into_iter()
                        .map(|path| {
                            let dir = module_child_dir(&path);
                            (index, path, dir)
                        })
                        .collect();
                    pending.push(batch(children));
                }
            }
        }
    }
    session.release::<Arc<FileMetrics<T>>>();
    if !diagnostics.is_empty() {
        diagnostics.sort_by(|left, right| {
            left.location
                .as_ref()
                .map(|location| (&location.path, location.line))
                .cmp(
                    &right
                        .location
                        .as_ref()
                        .map(|location| (&location.path, location.line)),
                )
                .then(left.code.cmp(&right.code))
                .then(left.message.cmp(&right.message))
        });
        return Err(diagnostics);
    }
    // The cache has relinquished its references. Only files shared across
    // crates need a copy of the callable token vectors for clone matching.
    let mut vocabulary = ReportTokens::default();
    for (index, file) in measured {
        let mut file = Arc::unwrap_or_clone(file);
        if !file.words.is_empty() {
            let ids = vocabulary.translation(file.words);
            for callable in &mut file.callables {
                T::translate(&mut callable.body_tokens, &ids);
            }
        }
        let metrics = &mut output[index];
        metrics.sources.push(file.relative);
        metrics.sloc += file.sloc;
        metrics.callables.extend(file.callables);
        metrics.opaque_sources.extend(file.opaque_sources);
    }
    drop(vocabulary);
    mark_duplicates(&mut output, duplicate_min_tokens);
    for crate_metrics in &mut output {
        crate_metrics.sources.sort();
        crate_metrics.sources.dedup();
        crate_metrics.opaque_sources.sort_by(|left, right| {
            (&left.path, left.line, &left.description).cmp(&(
                &right.path,
                right.line,
                &right.description,
            ))
        });
        crate_metrics.opaque_sources.dedup();
        crate_metrics.callables.sort_by(|left, right| {
            (
                &left.path,
                left.start_line,
                left.start_column,
                &left.identity,
            )
                .cmp(&(
                    &right.path,
                    right.start_line,
                    right.start_column,
                    &right.identity,
                ))
        });
        crate_metrics.callable_tokens = crate_metrics
            .callables
            .iter()
            .map(|callable| callable.body_tokens.len())
            .sum();
        crate_metrics.duplicate_tokens = crate_metrics
            .callables
            .iter()
            .map(|callable| callable.duplicate_token_count)
            .sum();
    }
    Ok(output)
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct FileMetrics<T> {
    words: Vec<CompactToken>,
    relative: String,
    sloc: usize,
    callables: Vec<CallableMetrics<T>>,
    opaque_sources: Vec<OpaqueSource>,
    children: Vec<ModuleCandidates>,
}

type FileJob<T> = bloomery_test_syntax::analysis::Projection<(Arc<FileMetrics<T>>, Vec<PathBuf>)>;

fn submit<T: TokenProjection>(
    root: &Path,
    session: &AnalysisSession,
    requested: PathBuf,
    module_dir: PathBuf,
) -> Result<(PathBuf, FileJob<T>), Diagnostic> {
    let canonical = std::fs::canonicalize(&requested).map_err(|error| {
        Diagnostic::new(
            "HealthSourceError",
            format!("Unable to resolve required Rust module: {error}"),
        )
        .at(&requested, Some(1))
    })?;
    let relative = canonical
        .strip_prefix(root)
        .map_err(|_| {
            Diagnostic::new(
                "HealthSourceEscape",
                "Rust health source resolves outside the repository",
            )
            .at(requested, Some(1))
        })?
        .to_string_lossy()
        .replace('\\', "/");
    let root = root.to_owned();
    let job = session.derive(
        &canonical,
        move |_, file| Arc::new(measure::<T>(&root, file, relative)),
        move |file| {
            let children = file
                .children
                .iter()
                .flat_map(|child| child.resolve(&module_dir, Path::is_file))
                .collect();
            (file.clone(), children)
        },
    );
    Ok((canonical, job))
}

pub fn plan(plan: &mut bloomery_test_syntax::AnalysisPlan, root: PathBuf) {
    plan_metrics::<CompactToken>(plan, root);
}

pub fn plan_indexed(plan: &mut bloomery_test_syntax::AnalysisPlan, root: PathBuf) {
    plan_metrics::<u32>(plan, root);
}

fn plan_metrics<T: TokenProjection + serde::Serialize + serde::de::DeserializeOwned>(
    plan: &mut bloomery_test_syntax::AnalysisPlan,
    root: PathBuf,
) {
    // The report hashes original bytes in sorted path order.
    plan.register_source();
    plan.cacheable((), move |_, file| {
        let relative = file
            .path
            .strip_prefix(&root)
            .unwrap_or(&file.path)
            .to_string_lossy()
            .replace('\\', "/");
        Arc::new(measure::<T>(&root, file, relative))
    });
}

fn measure<T: TokenProjection>(
    root: &Path,
    parsed: &bloomery_test_syntax::analysis::ParsedRustFile,
    relative: String,
) -> FileMetrics<T> {
    let mut result = FileMetrics {
        words: Vec::new(),
        relative: String::new(),
        sloc: 0,
        callables: Vec::new(),
        opaque_sources: Vec::new(),
        children: Vec::new(),
    };
    let tokens = FileTokens::new(&parsed.tokens);
    let mut walker = FileWalker {
        root,
        source_path: &parsed.path,
        source_relative: &relative,
        module_dir: PathBuf::new(),
        tokens: &tokens,
        output: &mut result,
        module_stack: Vec::new(),
        callable_ordinal: 0,
        excluded_ranges: Vec::new(),
    };
    walker.walk_items(&parsed.syntax.items);
    result.sloc = production_token_lines(&tokens.all, &walker.excluded_ranges).len();
    result.words = tokens.words.into_inner().into_words();
    result.relative = relative;
    result
}

struct FileWalker<'a, T> {
    root: &'a Path,
    source_path: &'a Path,
    source_relative: &'a str,
    module_dir: PathBuf,
    tokens: &'a FileTokens,
    output: &'a mut FileMetrics<T>,
    module_stack: Vec<String>,
    callable_ordinal: usize,
    excluded_ranges: Vec<SourceRange>,
}

impl<T: TokenProjection> FileWalker<'_, T> {
    fn walk_items(&mut self, items: &[syn::Item]) {
        for item in items {
            let attrs = item_attrs(item);
            if attrs.is_some_and(is_test_only) {
                self.exclude(item.span());
                continue;
            }
            match item {
                syn::Item::Fn(item) => {
                    if is_test_fn(&item.attrs) {
                        self.exclude(item.span());
                        continue;
                    }
                    self.add_callable(&item.sig.ident.to_string(), item.span(), &item.block);
                    self.discover_closures(&item.block);
                    self.inspect_macros(&item.block);
                }
                syn::Item::Mod(item) => {
                    self.module_stack.push(item.ident.to_string());
                    if let Some((_, items)) = &item.content {
                        let child = self.module_dir.join(item.ident.to_string());
                        let previous = std::mem::replace(&mut self.module_dir, child);
                        self.walk_items(items);
                        self.module_dir = previous;
                    } else {
                        self.output
                            .children
                            .push(module_candidates(item, &self.module_dir));
                    }
                    self.module_stack.pop();
                }
                syn::Item::Impl(item) => {
                    for member in &item.items {
                        if is_test_only(impl_item_attrs(member)) {
                            self.exclude(member.span());
                            continue;
                        }
                        if let syn::ImplItem::Fn(function) = member {
                            if is_test_only(&function.attrs) || is_test_fn(&function.attrs) {
                                self.exclude(function.span());
                                continue;
                            }
                            self.add_callable(
                                &function.sig.ident.to_string(),
                                function.span(),
                                &function.block,
                            );
                            self.discover_closures(&function.block);
                            self.inspect_macros(&function.block);
                        } else {
                            self.inspect_impl_member(member);
                        }
                    }
                }
                syn::Item::Trait(item) => {
                    for member in &item.items {
                        if let syn::TraitItem::Fn(function) = member {
                            if let Some(body) = &function.default {
                                if is_test_only(&function.attrs) {
                                    self.exclude(function.span());
                                    continue;
                                }
                                self.add_callable(
                                    &function.sig.ident.to_string(),
                                    function.span(),
                                    body,
                                );
                                self.discover_closures(body);
                                self.inspect_macros(body);
                            }
                        } else {
                            self.inspect_trait_member(member);
                        }
                    }
                }
                other => {
                    self.inspect_item(other);
                }
            }
        }
    }

    fn add_callable(&mut self, name: &str, span: proc_macro2::Span, body: &syn::Block) {
        let path = self.source_relative.to_owned();
        let identity_path = if self.module_stack.is_empty() {
            name.to_owned()
        } else {
            format!("{}::{name}", self.module_stack.join("::"))
        };
        let start = span.start();
        let end = span.end();
        self.callable_ordinal += 1;
        let identity = format!("{}#{:04}", identity_path, self.callable_ordinal);
        let mut metrics = BodyMetrics::new();
        metrics.visit_block(body);
        let open = body.brace_token.span.open().start();
        let close = body.brace_token.span.close().end();
        let mut nested_closures = ClosureBodyRanges::default();
        nested_closures.visit_block(body);
        let body_tokens = tokens_in_range(
            self.tokens,
            SourceRange {
                start: (open.line, open.column),
                end: (close.line, close.column),
            },
            &nested_closures.ranges,
        );
        self.output.callables.push(CallableMetrics {
            identity,
            path,
            start_line: start.line,
            start_column: start.column,
            end_line: end.line,
            end_column: end.column,
            cyclomatic: metrics.cyclomatic,
            nesting: metrics.maximum_nesting,
            body_tokens,
            duplicate_token_count: 0,
        });
    }

    fn discover_closures(&mut self, node: &syn::Block) {
        let mut visitor = ClosureCollector {
            path: self.source_relative.to_owned(),
            module_path: self.module_stack.join("::"),
            tokens: self.tokens,
            callables: Vec::new(),
            ordinal: 0,
        };
        visitor.visit_block(node);
        self.output.callables.extend(visitor.callables);
    }

    fn inspect_macros(&mut self, node: &syn::Block) {
        let mut visitor = MacroCollector::default();
        visitor.visit_block(node);
        self.process_macros(visitor.macros);
    }

    fn inspect_impl_member(&mut self, member: &syn::ImplItem) {
        let mut visitor = MacroCollector::default();
        visitor.visit_impl_item(member);
        self.process_macros(visitor.macros);
    }

    fn inspect_trait_member(&mut self, member: &syn::TraitItem) {
        let mut visitor = MacroCollector::default();
        visitor.visit_trait_item(member);
        self.process_macros(visitor.macros);
        let mut closures = ClosureCollector {
            path: self.source_relative.to_owned(),
            module_path: self.module_stack.join("::"),
            tokens: self.tokens,
            callables: Vec::new(),
            ordinal: 0,
        };
        closures.visit_trait_item(member);
        self.output.callables.extend(closures.callables);
    }

    fn inspect_item(&mut self, item: &syn::Item) {
        let mut visitor = MacroCollector::default();
        visitor.visit_item(item);
        self.process_macros(visitor.macros);
        let mut closures = ClosureCollector {
            path: self.source_relative.to_owned(),
            module_path: self.module_stack.join("::"),
            tokens: self.tokens,
            callables: Vec::new(),
            ordinal: 0,
        };
        closures.visit_item(item);
        self.output.callables.extend(closures.callables);
    }

    fn process_macros(&mut self, macros: Vec<MacroReference>) {
        for reference in macros {
            if reference.name == "include" {
                if let Some(path) = reference.literal {
                    let include = self.source_path.parent().unwrap_or(self.root).join(path);
                    self.output
                        .children
                        .push(ModuleCandidates::Explicit(vec![include]));
                } else {
                    self.output.opaque_sources.push(OpaqueSource {
                        path: self.source_relative.to_owned(),
                        line: reference.line,
                        description: "nonliteral include! path".to_owned(),
                    });
                }
            } else {
                self.output.opaque_sources.push(OpaqueSource {
                    path: self.source_relative.to_owned(),
                    line: reference.line,
                    description: format!("macro invocation {}!", reference.name),
                });
            }
        }
    }
    fn exclude(&mut self, span: proc_macro2::Span) {
        let start = span.start();
        let end = span.end();
        self.excluded_ranges.push(SourceRange {
            start: (start.line, start.column),
            end: (end.line, end.column),
        });
    }
}

#[derive(Default)]
struct BodyMetrics {
    cyclomatic: usize,
    current_nesting: usize,
    maximum_nesting: usize,
}

impl<'ast> Visit<'ast> for BodyMetrics {
    fn visit_expr_closure(&mut self, _node: &'ast syn::ExprClosure) {}

    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        self.cyclomatic += 1;
        self.visit_expr(&node.cond);
        self.enter_nesting();
        self.visit_block(&node.then_branch);
        self.leave_nesting();
        if let Some((_, otherwise)) = &node.else_branch {
            if let syn::Expr::If(other_if) = otherwise.as_ref() {
                self.visit_expr_if(other_if);
            } else {
                self.enter_nesting();
                self.visit_expr(otherwise);
                self.leave_nesting();
            }
        }
    }

    fn visit_expr_match(&mut self, node: &'ast syn::ExprMatch) {
        self.cyclomatic += node.arms.len().saturating_sub(1);
        for arm in &node.arms {
            if arm.guard.is_some() {
                self.cyclomatic += 1;
            }
        }
        self.visit_expr(&node.expr);
        self.enter_nesting();
        for arm in &node.arms {
            self.visit_arm(arm);
        }
        self.leave_nesting();
    }

    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        self.cyclomatic += 1;
        self.visit_expr(&node.expr);
        self.enter_nesting();
        self.visit_block(&node.body);
        self.leave_nesting();
    }

    fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile) {
        self.cyclomatic += 1;
        self.visit_expr(&node.cond);
        self.enter_nesting();
        self.visit_block(&node.body);
        self.leave_nesting();
    }

    fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop) {
        self.cyclomatic += 1;
        self.enter_nesting();
        self.visit_block(&node.body);
        self.leave_nesting();
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        if matches!(node.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) {
            self.cyclomatic += 1;
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_expr_try(&mut self, node: &'ast syn::ExprTry) {
        self.cyclomatic += 1;
        visit::visit_expr_try(self, node);
    }
}

impl BodyMetrics {
    fn new() -> Self {
        Self {
            cyclomatic: 1,
            current_nesting: 0,
            maximum_nesting: 0,
        }
    }

    fn enter_nesting(&mut self) {
        self.current_nesting += 1;
        self.maximum_nesting = self.maximum_nesting.max(self.current_nesting);
    }
    fn leave_nesting(&mut self) {
        self.current_nesting = self.current_nesting.saturating_sub(1);
    }
}

struct ClosureCollector<'a, T> {
    path: String,
    module_path: String,
    tokens: &'a FileTokens,
    callables: Vec<CallableMetrics<T>>,
    ordinal: usize,
}

impl<'ast, T: TokenProjection> Visit<'ast> for ClosureCollector<'_, T> {
    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        let mut metrics = BodyMetrics::new();
        metrics.visit_expr(&closure.body);
        let span = closure.span();
        let start = span.start();
        let end = span.end();
        self.ordinal += 1;
        let local = format!("closure@{}:{}#{}", start.line, start.column, self.ordinal);
        let identity = if self.module_path.is_empty() {
            local
        } else {
            format!("{}::{local}", self.module_path)
        };
        self.callables.push(CallableMetrics {
            identity,
            path: self.path.clone(),
            start_line: start.line,
            start_column: start.column,
            end_line: end.line,
            end_column: end.column,
            cyclomatic: metrics.cyclomatic,
            nesting: metrics.maximum_nesting,
            body_tokens: {
                let mut nested_closures = ClosureBodyRanges::default();
                nested_closures.visit_expr(&closure.body);
                tokens_in_range(
                    self.tokens,
                    span_range(closure.body.span()),
                    &nested_closures.ranges,
                )
            },
            duplicate_token_count: 0,
        });
        visit::visit_expr(self, &closure.body);
    }
}

#[derive(Default)]
struct ClosureBodyRanges {
    ranges: Vec<SourceRange>,
}

impl<'ast> Visit<'ast> for ClosureBodyRanges {
    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        self.ranges.push(span_range(closure.body.span()));
        visit::visit_expr(self, &closure.body);
    }
}

#[derive(Default)]
struct MacroCollector {
    macros: Vec<MacroReference>,
}

struct MacroReference {
    name: String,
    literal: Option<PathBuf>,
    line: usize,
}

impl<'ast> Visit<'ast> for MacroCollector {
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let name = mac
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string())
            .unwrap_or_else(|| "<macro>".to_owned());
        let literal = (name == "include")
            .then(|| syn::parse2::<syn::LitStr>(mac.tokens.clone()).ok())
            .flatten()
            .map(|literal| PathBuf::from(literal.value()));
        self.macros.push(MacroReference {
            name,
            literal,
            line: mac.span().start().line,
        });
    }
}

fn span_range(span: proc_macro2::Span) -> SourceRange {
    let start = span.start();
    let end = span.end();
    SourceRange {
        start: (start.line, start.column),
        end: (end.line, end.column),
    }
}

fn item_attrs(item: &syn::Item) -> Option<&[syn::Attribute]> {
    Some(match item {
        syn::Item::Const(value) => &value.attrs,
        syn::Item::Enum(value) => &value.attrs,
        syn::Item::ExternCrate(value) => &value.attrs,
        syn::Item::Fn(value) => &value.attrs,
        syn::Item::ForeignMod(value) => &value.attrs,
        syn::Item::Impl(value) => &value.attrs,
        syn::Item::Macro(value) => &value.attrs,
        syn::Item::Mod(value) => &value.attrs,
        syn::Item::Static(value) => &value.attrs,
        syn::Item::Struct(value) => &value.attrs,
        syn::Item::Trait(value) => &value.attrs,
        syn::Item::TraitAlias(value) => &value.attrs,
        syn::Item::Type(value) => &value.attrs,
        syn::Item::Union(value) => &value.attrs,
        syn::Item::Use(value) => &value.attrs,
        _ => return None,
    })
}

fn impl_item_attrs(item: &syn::ImplItem) -> &[syn::Attribute] {
    match item {
        syn::ImplItem::Const(value) => &value.attrs,
        syn::ImplItem::Fn(value) => &value.attrs,
        syn::ImplItem::Type(value) => &value.attrs,
        syn::ImplItem::Macro(value) => &value.attrs,
        _ => &[],
    }
}

fn is_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| matches!(meta, syn::Meta::Path(path) if path.is_ident("test")))
    })
}

struct FileTokens {
    words: std::cell::RefCell<Vocabulary>,
    all: Vec<LocatedToken>,
    ordered: bool,
}

impl FileTokens {
    fn new(stream: &TokenStream) -> Self {
        let mut all = Vec::new();
        flatten_tokens(stream, &mut all);
        let ordered = all.is_sorted_by_key(|token| token.range.start);
        Self {
            all,
            ordered,
            words: Default::default(),
        }
    }

    fn candidates(&self, range: SourceRange) -> &[LocatedToken] {
        // Preserve traversal order even for synthetic spans.
        if !self.ordered {
            return &self.all;
        }
        let first = self
            .all
            .partition_point(|token| token.range.start < range.start);
        let end = self
            .all
            .partition_point(|token| token.range.start <= range.end);
        &self.all[first..end]
    }
}

fn production_token_lines(tokens: &[LocatedToken], excluded: &[SourceRange]) -> BTreeSet<usize> {
    let mut lines = BTreeSet::new();
    for token in tokens {
        if !excluded.iter().any(|range| token.within(*range)) {
            lines.extend(token.range.start.0..=token.range.end.0);
        }
    }
    lines
}

fn tokens_in_range<T: TokenProjection>(
    tokens: &FileTokens,
    range: SourceRange,
    excluded: &[SourceRange],
) -> Vec<T> {
    let mut words = tokens.words.borrow_mut();
    tokens
        .candidates(range)
        .iter()
        .filter(|token| token.within(range) && !excluded.iter().any(|nested| token.within(*nested)))
        .map(|token| T::project(token, &mut words))
        .collect()
}

fn flatten_tokens(tokens: &TokenStream, output: &mut Vec<LocatedToken>) {
    for token in tokens.clone() {
        let range = span_range(token.span());
        let token = match token {
            TokenTree::Group(group) => {
                flatten_group(&group, range, output);
                continue;
            }
            TokenTree::Ident(ident) => CompactToken::Ident(ident.to_string().into()),
            TokenTree::Literal(literal) => CompactToken::Literal(literal.to_string().into()),
            TokenTree::Punct(punct) => CompactToken::Punct {
                ch: punct.as_char(),
                joint: punct.spacing() == proc_macro2::Spacing::Joint,
            },
        };
        output.push(LocatedToken { token, range });
    }
}

fn flatten_group(group: &Group, range: SourceRange, output: &mut Vec<LocatedToken>) {
    let (open, close) = match group.delimiter() {
        Delimiter::Parenthesis => ('(', ')'),
        Delimiter::Brace => ('{', '}'),
        Delimiter::Bracket => ('[', ']'),
        Delimiter::None => return flatten_tokens(&group.stream(), output),
    };
    let delimiter = |ch, at| LocatedToken {
        token: CompactToken::Delimiter(ch),
        range: SourceRange { start: at, end: at },
    };
    output.push(delimiter(open, range.start));
    flatten_tokens(&group.stream(), output);
    output.push(delimiter(close, range.end));
}

/// Only bodies large enough for a window need interned tokens. Aliases
/// keep their own owners but share a physical callable ID.
struct Body<'a> {
    crate_index: usize,
    callable_index: usize,
    physical: u32,
    ids: std::borrow::Cow<'a, [u32]>,
}

fn intern_bodies<T: TokenProjection>(crates: &[HealthMetrics<T>], minimum: usize) -> Vec<Body<'_>> {
    let mut tokens = HashMap::new();
    let mut callables = HashMap::new();
    let mut bodies = Vec::new();
    for (crate_index, krate) in crates.iter().enumerate() {
        for (callable_index, callable) in krate.callables.iter().enumerate() {
            if callable.body_tokens.len() < minimum {
                continue;
            }
            let ids = T::ids(&callable.body_tokens, &mut tokens);
            let identity = (
                callable.path.as_str(),
                callable.start_line,
                callable.start_column,
                callable.end_line,
                callable.end_column,
            );
            let next = callables.len() as u32;
            bodies.push(Body {
                crate_index,
                callable_index,
                physical: *callables.entry(identity).or_insert(next),
                ids,
            });
        }
    }
    bodies
}

/// Evaluate the same polynomial for each window modulo 2^64. The trailing
/// iterator removes the oldest term after the leading one shifts the window.
fn fingerprints(ids: impl Iterator<Item = u32> + Clone, width: usize) -> impl Iterator<Item = u64> {
    const BASE: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut trailing = ids.clone();
    let (mut hash, mut weight) = (0_u64, 1_u64);
    ids.enumerate()
        .map(move |(index, id)| {
            hash = hash.wrapping_mul(BASE).wrapping_add(u64::from(id));
            if index < width {
                weight = weight.wrapping_mul(BASE);
            } else {
                let first = trailing
                    .next()
                    .expect("outgoing token precedes incoming token");
                hash = hash.wrapping_sub(u64::from(first).wrapping_mul(weight));
            }
            hash
        })
        .skip(width - 1)
}

#[derive(Clone, Copy)]
struct WindowRef {
    body: usize,
    start: usize,
}

fn window_index(bodies: &[Body<'_>], width: usize) -> Vec<(u64, WindowRef)> {
    let count = bodies.iter().map(|body| body.ids.len() - width + 1).sum();
    let mut index = Vec::with_capacity(count);
    for (body, item) in bodies.iter().enumerate() {
        for (start, hash) in fingerprints(item.ids.iter().copied(), width).enumerate() {
            index.push((hash, WindowRef { body, start }));
        }
    }
    index.sort_unstable_by_key(|entry| entry.0);
    index
}

fn mark_matches(
    bodies: &[Body<'_>],
    index: &[(u64, WindowRef)],
    width: usize,
    covered: &mut [Vec<Vec<bool>>],
) {
    // Most fingerprints occur only once. Compare the full slices of the
    // remaining candidates, including when unrelated windows collide.
    let mut exact: HashMap<&[u32], Vec<WindowRef>> = HashMap::new();
    for group in index
        .chunk_by(|a, b| a.0 == b.0)
        .filter(|group| group.len() > 1)
    {
        for &(_, window) in group {
            let ids = &bodies[window.body].ids[window.start..window.start + width];
            exact.entry(ids).or_default().push(window);
        }
        // Windows from a later fingerprint cannot match this group.
        for (_, windows) in exact.drain() {
            let first = bodies[windows[0].body].physical;
            if windows
                .iter()
                .all(|window| bodies[window.body].physical == first)
            {
                continue;
            }
            for window in windows {
                let body = &bodies[window.body];
                covered[body.crate_index][body.callable_index][window.start..window.start + width]
                    .fill(true);
            }
        }
    }
}

fn mark_duplicates<T: TokenProjection>(crates: &mut [HealthMetrics<T>], minimum: usize) {
    if minimum == 0 {
        return;
    }
    let mut covered = crates
        .iter()
        .map(|crate_metrics| {
            crate_metrics
                .callables
                .iter()
                .map(|callable| vec![false; callable.body_tokens.len()])
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let bodies = intern_bodies(crates, minimum);
    mark_matches(
        &bodies,
        &window_index(&bodies, minimum),
        minimum,
        &mut covered,
    );
    for (crate_index, crate_metrics) in crates.iter_mut().enumerate() {
        for (callable_index, callable) in crate_metrics.callables.iter_mut().enumerate() {
            callable.duplicate_token_count = covered[crate_index][callable_index]
                .iter()
                .filter(|covered| **covered)
                .count();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HealthSourceCrate, HealthTarget, analyze_code_health};
    use crate::AnalysisSession;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-025"))]
    fn sliding_fingerprints_read_each_token_at_most_twice() {
        let ids: Vec<_> = (0..4096_u32).map(|i| i.wrapping_mul(1_234_567)).collect();
        for width in [1, 16, 64, 1024, 4096, 4097] {
            let reads = std::cell::Cell::new(0);
            let tokens = ids.iter().copied().inspect(|_| reads.set(reads.get() + 1));
            let actual: Vec<_> = super::fingerprints(tokens, width).collect();
            assert_eq!(reads.get(), ids.len() + ids.len().saturating_sub(width));
            assert_eq!(actual.len(), ids.windows(width).len());
            for (window, hash) in ids.windows(width).zip(actual) {
                let fresh = super::fingerprints(window.iter().copied(), width).next();
                assert_eq!(Some(hash), fresh);
            }
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-026"))]
    fn collisions_and_aliases_need_an_exact_match_in_another_body() {
        use super::{Body, mark_matches, window_index};
        let body = |crate_index, physical, ids| Body {
            crate_index,
            physical,
            ids: std::borrow::Cow::Owned(ids),
            callable_index: 0,
        };
        let bodies = [
            body(0, 0, vec![1, 2, 3, 4, 5]),
            body(1, 0, vec![1, 2, 3, 4, 5]),
            body(2, 1, vec![9, 1, 2, 3, 4]),
            body(3, 2, vec![8, 8, 8, 8, 8]),
        ];
        let mut index = window_index(&bodies, 3);
        assert_eq!(index.len(), 12);
        let expected = [
            [true, true, true, true, false],
            [true, true, true, true, false],
            [false, true, true, true, true],
            [false; 5],
        ];
        for collide in [false, true] {
            if collide {
                for (hash, _) in &mut index {
                    *hash = 0;
                }
            }
            let mut covered = vec![vec![vec![false; 5]]; 4];
            mark_matches(&bodies, &index, 3, &mut covered);
            for (actual, expected) in covered.iter().zip(expected) {
                assert_eq!(actual[0], expected);
            }
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-027"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-028"))]
    fn callable_tokens_share_text_and_preserve_exact_symbols() {
        use super::CompactToken::{Delimiter, Ident, Literal, Punct};
        use super::{FileTokens, SourceRange, tokens_in_range};
        let index = FileTokens::new(&"r#type::x : : [0xffu8] {()}".parse().unwrap());
        let body = tokens_in_range::<super::CompactToken>(
            &index,
            SourceRange {
                start: (1, 0),
                end: (1, 100),
            },
            &[],
        );
        assert_eq!(
            body,
            [
                Ident("r#type".into()),
                Punct {
                    ch: ':',
                    joint: true
                },
                Punct {
                    ch: ':',
                    joint: false
                },
                Ident("x".into()),
                Punct {
                    ch: ':',
                    joint: false
                },
                Punct {
                    ch: ':',
                    joint: false
                },
                Delimiter('['),
                Literal("0xffu8".into()),
                Delimiter(']'),
                Delimiter('{'),
                Delimiter('('),
                Delimiter(')'),
                Delimiter('}'),
            ]
        );
        assert!(std::mem::size_of_val(body.as_slice()) <= body.len() * 3 * size_of::<usize>());
        for (projected, original) in body.iter().zip(&index.all) {
            match (projected, &original.token) {
                (Ident(a), Ident(b)) | (Literal(a), Literal(b)) => {
                    assert!(std::sync::Arc::ptr_eq(a, b))
                }
                _ => assert_eq!(projected, &original.token),
            }
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-029"))]
    fn public_tokens_keep_spans_and_agree_with_compact_metrics() {
        use super::{HealthCallable, HealthCrateMetrics, HealthToken, analyze_compact_code_health};
        let root = temp_root();
        fs::create_dir_all(&root).unwrap();
        let source = "fn a(){x::y([0xffu8]);}\nfn b(){x::y([0xffu8]);}\n";
        fs::write(root.join("lib.rs"), source).unwrap();
        let crates = [HealthSourceCrate {
            name: "tokens".into(),
            manifest_path: "Cargo.toml".into(),
            targets: vec![HealthTarget {
                kind: "library".into(),
                path: "lib.rs".into(),
            }],
        }];
        let session = AnalysisSession::new();
        let full: Vec<HealthCrateMetrics> =
            analyze_code_health(&root, &crates, 4, &session).unwrap();
        let compact = analyze_compact_code_health(&root, &crates, 4, &session).unwrap();
        let _ = fs::remove_dir_all(root);
        let calls: &[HealthCallable] = &full[0].callables;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls.len(), compact[0].callables.len());
        assert_eq!(full[0].sloc, compact[0].sloc);
        assert_eq!(full[0].callable_tokens, compact[0].callable_tokens);
        assert_eq!(full[0].duplicate_tokens, compact[0].duplicate_tokens);
        assert!(full[0].duplicate_tokens > 0);
        for (index, (call, other)) in calls.iter().zip(&compact[0].callables).enumerate() {
            assert_eq!(call.identity, other.identity);
            assert_eq!(call.body_tokens.len(), other.body_tokens.len());
            assert_eq!(call.duplicate_token_count, other.duplicate_token_count);
            let actual = call
                .body_tokens
                .iter()
                .map(|token: &HealthToken| {
                    assert_eq!((token.start_line, token.end_line), (index + 1, index + 1));
                    (
                        token.kind.as_str(),
                        token.text.as_str(),
                        token.start_column,
                        token.end_column,
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                actual,
                [
                    ("close:paren", "paren:close", 6, 6),
                    ("open:brace", "brace:open", 6, 6),
                    ("ident", "x", 7, 8),
                    ("punct:Joint", ":", 8, 9),
                    ("punct:Alone", ":", 9, 10),
                    ("ident", "y", 10, 11),
                    ("open:paren", "paren:open", 11, 11),
                    ("open:bracket", "bracket:open", 12, 12),
                    ("literal", "0xffu8", 13, 19),
                    ("close:bracket", "bracket:close", 20, 20),
                    ("close:paren", "paren:close", 21, 21),
                    ("punct:Alone", ";", 21, 22),
                    ("close:brace", "brace:close", 23, 23),
                ]
            );
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-024"))]
    fn one_file_index_serves_neighboring_bodies_and_exclusions() {
        use super::{FileTokens, SourceRange, production_token_lines, tokens_in_range};
        let source = "fn a(){x()}fn b(){y()}\nfn c(){z()}";
        let index = FileTokens::new(&source.parse().unwrap());
        let first = SourceRange {
            start: (1, 6),
            end: (1, 11),
        };
        let second = SourceRange {
            start: (1, 17),
            end: (1, 22),
        };
        let inner = SourceRange {
            start: (1, 7),
            end: (1, 10),
        };
        assert!(index.candidates(first).len() < index.all.len());
        let body = tokens_in_range::<super::CompactToken>(&index, first, &[inner]);
        // The zero-width close of () shares the opening brace's position.
        use super::CompactToken::{Delimiter, Ident};
        assert_eq!(body, [Delimiter(')'), Delimiter('{'), Delimiter('}')]);
        assert_eq!(
            tokens_in_range::<super::CompactToken>(&index, second, &[])[2],
            Ident("y".into())
        );
        assert_eq!(production_token_lines(&index.all, &[]), [1, 2].into());
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-030"))]
    fn sole_health_owner_receives_the_original_token_buffer() {
        let root = temp_root();
        fs::create_dir(&root).unwrap();
        let path = root.join("lib.rs");
        fs::write(&path, "fn demo() { let _ = 42; }").unwrap();
        let mut plan = bloomery_test_syntax::AnalysisPlan::default();
        super::plan_indexed(&mut plan, root.canonicalize().unwrap());
        let session = bloomery_test_syntax::RustWorkers::planned(8, plan)
            .1
            .session();
        let original = session
            .derive(
                &path,
                |_, _| unreachable!(),
                |file: &std::sync::Arc<super::FileMetrics<u32>>| {
                    let body = &file.callables[0].body_tokens;
                    assert!(!body.is_empty());
                    body.as_ptr() as usize
                },
            )
            .finish()
            .unwrap();
        let sources = [HealthSourceCrate {
            name: "demo".into(),
            manifest_path: "Cargo.toml".into(),
            targets: vec![HealthTarget {
                kind: "library".into(),
                path: "lib.rs".into(),
            }],
        }];
        let metrics = super::analyze_indexed_code_health(&root, &sources, 16, &session).unwrap();
        assert_eq!(
            metrics[0].callables[0].body_tokens.as_ptr() as usize,
            original
        );
        assert_eq!(session.parse_count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-031"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-032"))]
    fn file_local_symbols_are_remapped_before_matching_and_borrowed_for_windows() {
        let root = temp_root();
        fs::create_dir(&root).unwrap();
        let mut sources = Vec::new();
        for (name, code) in [
            ("first", "fn one() { alpha(beta, 0xffu8); }"),
            ("second", "fn two() { gamma(delta, 10); }"),
            (
                "third",
                "fn preamble() { gamma(delta, 11); }\nfn three() { alpha(beta, 0xffu8); }",
            ),
        ] {
            fs::write(root.join(format!("{name}.rs")), code).unwrap();
            sources.push(HealthSourceCrate {
                name: name.into(),
                manifest_path: "Cargo.toml".into(),
                targets: vec![HealthTarget {
                    kind: "library".into(),
                    path: format!("{name}.rs"),
                }],
            });
        }
        let session = AnalysisSession::new();
        let expected = analyze_code_health(&root, &sources, 9, &session).unwrap();
        let actual = super::analyze_indexed_code_health(&root, &sources, 9, &session).unwrap();
        assert!(actual[0].duplicate_tokens > 0);
        assert_eq!(actual[1].duplicate_tokens, 0);
        for (left, right) in expected.iter().zip(&actual) {
            assert_eq!(left.duplicate_tokens, right.duplicate_tokens);
            assert_eq!(left.callable_tokens, right.callable_tokens);
        }
        for body in super::intern_bodies(&actual, 9) {
            let tokens = &actual[body.crate_index].callables[body.callable_index].body_tokens;
            assert_eq!(tokens.as_ptr(), body.ids.as_ptr());
            assert_eq!(std::mem::size_of_val(tokens.as_slice()), tokens.len() * 4);
        }
        fs::remove_dir_all(root).unwrap();
    }

    fn temp_root() -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("bloomery-health-{stamp}"))
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-003"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-004"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-005"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-014"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-015"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-016"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-017"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-018"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-019"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-020"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-021"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-023"))]
    fn source_health_resolves_modules_and_measures_callable_bodies() {
        let root = temp_root();
        let source_dir = root.join("crates/demo/src");
        fs::create_dir_all(&source_dir).expect("source directory");
        let source = r#"
pub fn outer(flag: bool) {
    if flag && true {
        let nested = || { if flag { 1 } else { 0 } };
        let _ = nested();
    }
}

#[path = "alt.rs"]
mod alternative;

include!("included.rs");

fn clone_a() { let value = 1; if value > 0 { let result = value + 2; drop(result); } }
fn clone_b() { let value = 1; if value > 0 { let result = value + 2; drop(result); } }

#[cfg(test)]
mod tests {
    #[test]
    fn hidden() { panic!("test only"); }
}
"#;
        fs::write(source_dir.join("lib.rs"), source).expect("lib source");
        fs::write(
            source_dir.join("alt.rs"),
            "pub fn alternative() { let _ = 1; }\n",
        )
        .expect("module source");
        fs::write(
            source_dir.join("included.rs"),
            "pub fn included() { let _ = 2; }\n",
        )
        .expect("included source");
        let crates = [HealthSourceCrate {
            name: "demo".to_owned(),
            manifest_path: "crates/demo/Cargo.toml".to_owned(),
            targets: vec![HealthTarget {
                kind: "library".to_owned(),
                path: "src/lib.rs".to_owned(),
            }],
        }];
        let report = analyze_code_health(&root, &crates, 16, &AnalysisSession::new())
            .expect("health analysis");
        let (_, pool) = bloomery_test_syntax::RustWorkers::reserve(10);
        let parallel = analyze_code_health(&root, &crates, 16, &pool.session()).unwrap();
        assert_eq!(parallel, report);
        let crate_report = &report[0];
        assert!(
            crate_report
                .sources
                .contains(&"crates/demo/src/alt.rs".to_owned())
        );
        assert!(
            crate_report
                .sources
                .contains(&"crates/demo/src/included.rs".to_owned())
        );
        assert!(
            crate_report
                .callables
                .iter()
                .all(|callable| !callable.identity.contains("hidden"))
        );
        let outer = crate_report
            .callables
            .iter()
            .find(|callable| callable.identity.starts_with("outer#"))
            .expect("outer callable");
        assert_eq!(outer.cyclomatic, 3);
        assert_eq!(outer.nesting, 1);
        assert_eq!(outer.path, "crates/demo/src/lib.rs");
        assert!(outer.start_line > 0 && outer.end_line >= outer.start_line);
        let closure = crate_report
            .callables
            .iter()
            .find(|callable| callable.identity.contains("closure@"))
            .expect("closure callable");
        assert_eq!(closure.cyclomatic, 2);
        assert_eq!(closure.nesting, 1);
        assert!(outer.body_tokens.len() < source.matches(" ").count());
        assert!(crate_report.sloc > 0);
        assert!(crate_report.callable_tokens >= crate_report.duplicate_tokens);
        assert!(crate_report.duplicate_tokens > 0);
        assert!(
            crate_report
                .opaque_sources
                .iter()
                .all(|item| !item.description.contains("include"))
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-003"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-012"))]
    fn required_missing_modules_are_diagnostics() {
        let root = temp_root();
        let source_dir = root.join("crates/demo/src");
        fs::create_dir_all(&source_dir).expect("source directory");
        fs::write(source_dir.join("lib.rs"), "mod missing;\n").expect("source");
        let crates = [HealthSourceCrate {
            name: "demo".to_owned(),
            manifest_path: "crates/demo/Cargo.toml".to_owned(),
            targets: vec![HealthTarget {
                kind: "library".to_owned(),
                path: "src/lib.rs".to_owned(),
            }],
        }];
        let diagnostics = analyze_code_health(&root, &crates, 16, &AnalysisSession::new())
            .expect_err("missing module");
        assert_eq!(diagnostics[0].code, "HealthSourceError");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-022"))]
    fn duplicate_token_coverage_is_attributed_to_each_crate() {
        let root = temp_root();
        for crate_name in ["first", "second"] {
            let source_dir = root.join(format!("crates/{crate_name}/src"));
            fs::create_dir_all(&source_dir).expect("source directory");
            fs::write(
                source_dir.join("lib.rs"),
                "pub fn repeated() { let item = 1; if item > 0 { drop(item); } }\n",
            )
            .expect("crate source");
        }
        let crates = ["first", "second"].map(|crate_name| HealthSourceCrate {
            name: crate_name.to_owned(),
            manifest_path: format!("crates/{crate_name}/Cargo.toml"),
            targets: vec![HealthTarget {
                kind: "library".to_owned(),
                path: "src/lib.rs".to_owned(),
            }],
        });
        let report = analyze_code_health(&root, &crates, 16, &AnalysisSession::new())
            .expect("health analysis");
        assert_eq!(report.len(), 2);
        assert!(report.iter().all(|crate_report| {
            crate_report.duplicate_tokens > 0
                && crate_report.duplicate_tokens <= crate_report.callable_tokens
        }));
        let _ = fs::remove_dir_all(root);
    }
}
