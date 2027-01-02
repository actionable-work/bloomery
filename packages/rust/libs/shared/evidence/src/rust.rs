use crate::ScanOutput;
use crate::SourceTree;
use crate::analysis::{AnalysisSession, Projection};
use crate::conditions::{self, CfgExpression, RustCondition};
use crate::positions::SourceMap;
use bloomery_model::{Diagnostic, Evidence, SourceLocation, TestSite};
use bloomery_test_syntax::stored::RustEvidence;
use std::path::Path;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};

type EvidenceFacts = (ScanOutput, Vec<RustCondition>, Vec<Diagnostic>);

fn evidence(
    parsed: &crate::ParsedRustFile,
    path: &Path,
    collect_conditions: bool,
) -> EvidenceFacts {
    let mut visitor = Visitor {
        path,
        collect_conditions,
        inherited: conditions::attributes(&parsed.syntax.attrs),
        conditions: Vec::new(),
        positions: SourceMap::new(&parsed.source),
        output: ScanOutput::default(),
        diagnostics: Vec::new(),
    };
    visitor.visit_file(&parsed.syntax);
    (visitor.output, visitor.conditions, visitor.diagnostics)
}

pub fn plan(plan: &mut crate::AnalysisPlan) {
    plan.cacheable("harness-v2", |_, file| file_evidence(file));
}

fn file_evidence(file: &crate::ParsedRustFile) -> RustEvidence {
    let (output, conditions, diagnostics) = evidence(file, Path::new(""), false);
    let mut facts = RustEvidence::new(output.evidence, output.tests, diagnostics);
    for c in conditions {
        facts.add_harness(c.test, c.references, c.harness);
    }
    facts
}

fn at_path(facts: &RustEvidence, path: &Path) -> EvidenceFacts {
    let (evidence, tests, diagnostics) = facts.at_path(path);
    let conditions = facts
        .harness(path)
        .into_iter()
        .map(|(test, references, harness)| RustCondition {
            test,
            references,
            harness,
            expression: CfgExpression::Unsupported("unscoped".into()),
        })
        .collect();
    (ScanOutput { evidence, tests }, conditions, diagnostics)
}

pub fn scan(
    tree: &dyn SourceTree,
    paths: &[std::path::PathBuf],
    session: &AnalysisSession,
    filesystem_root: Option<&Path>,
    collect_conditions: bool,
) -> Result<(ScanOutput, Vec<RustCondition>), Vec<Diagnostic>> {
    let mut output = ScanOutput::default();
    let mut diagnostics = Vec::new();
    let mut conditions = Vec::new();
    let pending = paths.iter().map(|path| {
        let relative = path.clone();
        match filesystem_root {
            Some(root) if !collect_conditions => session.derive(
                &root.join(path),
                |_, file| file_evidence(file),
                move |facts| at_path(facts, &relative),
            ),
            Some(root) => session.project(&root.join(path), move |file| {
                evidence(file, &relative, true)
            }),
            None => Projection::Ready(
                session
                    .rust_source_file(path, || {
                        tree.read(path.to_str().expect("validated path"))
                            .map_err(|error| format!("Unable to read Rust source: {error}"))
                    })
                    .map(|file| evidence(&file, path, collect_conditions)),
            ),
        }
    });
    for (path, task) in paths.iter().zip(session.prefetch(pending)) {
        match task.finish() {
            Ok((found, cfg, messages)) => {
                output.absorb(found);
                if collect_conditions || filesystem_root.is_some() {
                    conditions.extend(cfg);
                }
                diagnostics.extend(messages);
            }
            Err(error) => {
                let code = if error.starts_with("Unable to parse")
                    || error.starts_with("Unable to tokenize")
                {
                    "RustParseError"
                } else {
                    "RustScanError"
                };
                diagnostics.push(Diagnostic::new(code, error).at(path.clone(), Some(1)));
            }
        }
    }
    session.release::<RustEvidence>();
    if diagnostics.is_empty() {
        Ok((output, conditions))
    } else {
        Err(diagnostics)
    }
}

struct Visitor<'a> {
    path: &'a Path,
    positions: SourceMap<'a>,
    collect_conditions: bool,
    inherited: CfgExpression,
    conditions: Vec<RustCondition>,
    output: ScanOutput,
    diagnostics: Vec<Diagnostic>,
}

impl<'ast> Visit<'ast> for Visitor<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let inherited = self.inherited.clone();
        self.inherited =
            CfgExpression::All(vec![inherited.clone(), conditions::attributes(&item.attrs)]);
        visit::visit_item_mod(self, item);
        self.inherited = inherited;
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let inherited = self.inherited.clone();
        let attributes = conditions::attributes(&item.attrs);
        let conditional_test =
            self.collect_conditions && conditions::conditional_attribute(&attributes, "test");
        self.inherited = CfgExpression::All(vec![inherited.clone(), attributes.clone()]);
        let is_test = crate::modules::is_test_fn(&item.attrs);
        if is_test || conditional_test {
            let evidence_start = self.output.evidence.len();
            let name = item.sig.ident.to_string();
            let references = self.references(&item.attrs);
            let location = self
                .positions
                .location(self.path, item.sig.ident.span().byte_range());
            if self.collect_conditions || conditions::conditional_attribute(&attributes, "ignore") {
                let test_kind = if is_test {
                    CfgExpression::All(Vec::new())
                } else {
                    CfgExpression::Unsupported("conditional_test_attribute".into())
                };
                self.conditions.push(RustCondition {
                    test: location.clone(),
                    references: self.output.evidence[evidence_start..]
                        .iter()
                        .map(|evidence| evidence.location.clone())
                        .collect(),
                    expression: CfgExpression::All(vec![self.inherited.clone(), test_kind.clone()]),
                    harness: CfgExpression::All(vec![attributes, test_kind]),
                });
            }
            self.output.tests.push(TestSite {
                scanner: "rust",
                name: Some(name),
                location,
                references,
            });
        }
        visit::visit_item_fn(self, item);
        self.inherited = inherited;
    }
}

impl Visitor<'_> {
    fn references(&mut self, attrs: &[syn::Attribute]) -> Vec<String> {
        let mut references = Vec::new();
        let tags = attrs
            .iter()
            .filter(|attr| attr.path().is_ident("cfg_attr"))
            .filter_map(|attr| {
                attr.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
                    .ok()
            })
            .flatten()
            .filter_map(|meta| match meta {
                syn::Meta::List(list) if list.path.is_ident("bloomery") => Some(list),
                _ => None,
            });
        for list in tags {
            if bloomery_test_syntax::slow_reason(&list) {
                continue;
            }
            match list.parse_args::<syn::LitStr>() {
                Ok(value) => {
                    let id = value.value();
                    self.output.evidence.push(Evidence {
                        id: id.clone(),
                        location: self
                            .positions
                            .location(self.path, value.span().byte_range()),
                        scanner: "rust",
                    });
                    references.push(id);
                }
                Err(error) => {
                    let range = error.span().byte_range();
                    let location = if range.is_empty() {
                        SourceLocation::new(self.path, Some(1))
                    } else {
                        self.positions.location(self.path, range)
                    };
                    self.diagnostics.push(
                        Diagnostic::new(
                            "RustReferenceError",
                            format!("Bloomery evidence tag must contain one string ID: {error}"),
                        )
                        .at_location(location),
                    );
                }
            }
        }
        references
    }
}
