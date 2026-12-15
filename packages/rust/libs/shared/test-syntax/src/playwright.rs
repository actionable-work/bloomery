use crate::positions::SourceMap;
use bloomery_model::Diagnostic;
use oxc_allocator::Allocator;
use oxc_ast::{
    Visit,
    ast::{
        Argument, ArrayExpressionElement, CallExpression, Expression, ObjectPropertyKind,
        PropertyKey, PropertyKind,
    },
};
use oxc_parser::Parser;
use oxc_span::SourceType;
use std::path::Path;

fn object_expression<'ast>(
    argument: &'ast Argument<'ast>,
) -> Option<&'ast oxc_ast::ast::ObjectExpression<'ast>> {
    match argument {
        Argument::ObjectExpression(object) => Some(object),
        _ => None,
    }
}

pub fn tags<'a>(
    call: &'a CallExpression<'a>,
) -> impl Iterator<Item = &'a oxc_ast::ast::StringLiteral<'a>> {
    call.arguments
        .iter()
        .filter_map(object_expression)
        .flat_map(|object| object.properties.iter())
        .filter_map(|property| {
            let ObjectPropertyKind::ObjectProperty(property) = property else {
                return None;
            };
            if property.kind != PropertyKind::Init
                || !matches!(&property.key, PropertyKey::StaticIdentifier(key) if key.name == "tag")
            {
                return None;
            }
            let Expression::ArrayExpression(array) = &property.value else {
                return None;
            };
            Some(array.elements.iter())
        })
        .flatten()
        .filter_map(|element| match element {
            ArrayExpressionElement::StringLiteral(literal) => Some(literal.as_ref()),
            _ => None,
        })
}

pub fn slow_tag(tag: &str) -> bool {
    tag.strip_prefix("@bloomery:slow ")
        .is_some_and(|reason| !reason.trim().is_empty())
}

pub fn playwright_waits(path: &Path, source: &str, threshold: u64) -> Vec<Diagnostic> {
    let allocator = Allocator::default();
    let parsed = Parser::new(
        &allocator,
        source,
        SourceType::default()
            .with_typescript(true)
            .with_jsx(matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("jsx" | "tsx")
            )),
    )
    .parse();
    if !parsed.errors.is_empty() {
        return vec![
            Diagnostic::new(
                "PlaywrightParseError",
                format!(
                    "Unable to parse Playwright source: {} syntax errors",
                    parsed.errors.len()
                ),
            )
            .at(path, Some(1)),
        ];
    }
    let mut visitor = WaitVisitor {
        path,
        positions: SourceMap::new(source),
        threshold,
        diagnostics: Vec::new(),
    };
    visitor.visit_program(&parsed.program);
    visitor.diagnostics
}

struct WaitVisitor<'a> {
    path: &'a Path,
    positions: SourceMap<'a>,
    threshold: u64,
    diagnostics: Vec<Diagnostic>,
}

impl<'ast> Visit<'ast> for WaitVisitor<'_> {
    fn visit_call_expression(&mut self, call: &CallExpression<'ast>) {
        if matches!(&call.callee, Expression::Identifier(id) if id.name == "test")
            && tags(call).any(|tag| slow_tag(tag.value.as_ref()))
        {
            return;
        }
        if let Some((name, ms)) = delay(call)
            && ms >= self.threshold as f64
        {
            self.diagnostics.push(
                Diagnostic::new(
                    "SlowTest",
                    format!("{name} waits {ms} ms. Wait for the condition instead of time."),
                )
                .at_location(
                    self.positions
                        .location(self.path, call.span.start as usize..call.span.end as usize),
                ),
            );
        }
        self.visit_expression(&call.callee);
        self.visit_arguments(&call.arguments);
    }
}

fn delay(call: &CallExpression<'_>) -> Option<(&'static str, f64)> {
    let (name, index) = match &call.callee {
        Expression::StaticMemberExpression(member) if member.property.name == "waitForTimeout" => {
            ("waitForTimeout", 0)
        }
        Expression::StaticMemberExpression(member) if member.property.name == "setTimeout" => {
            ("setTimeout", 1)
        }
        Expression::Identifier(id) if id.name == "setTimeout" => ("setTimeout", 1),
        _ => return None,
    };
    let Argument::NumericLiteral(number) = call.arguments.get(index)? else {
        return None;
    };
    Some((name, number.value))
}
