use bloomery_diagnostics::Diagnostic;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::path::Path;
use syn::{Expr, Stmt, spanned::Spanned, visit::Visit};

pub fn scan(path: &Path, source: &str) -> Vec<Diagnostic> {
    let mut scan = Scan {
        path,
        findings: vec![],
    };
    if source.contains("ignore") {
        match source.parse() {
            Ok(tokens) => scan.attributes(tokens),
            Err(_) => scan.report(1, "Cannot tokenize Rust source for ignored tests"),
        }
    }
    if source.contains("var")
        && source.contains("return")
        && let Ok(file) = syn::parse_file(source)
    {
        scan.visit_file(&file);
    }
    scan.findings
}

struct Scan<'a> {
    path: &'a Path,
    findings: Vec<Diagnostic>,
}

impl Scan<'_> {
    fn report(&mut self, line: usize, reason: &str) {
        self.findings
            .push(Diagnostic::new("IgnoredTest", reason).at(self.path, Some(line)));
    }

    // Descend into macro bodies too. Literals and comments never supply attributes.
    fn attributes(&mut self, tokens: TokenStream) {
        let mut hash = false;
        for token in tokens {
            if let TokenTree::Group(group) = &token {
                if hash && group.delimiter() == Delimiter::Bracket && ignored(group.stream()) {
                    self.report(
                        group.span().start().line,
                        "Remove the ignore attribute and run the test",
                    );
                }
                self.attributes(group.stream());
            }
            hash = matches!(token, TokenTree::Punct(p) if p.as_char() == '#');
        }
    }
}

fn ignored(tokens: TokenStream) -> bool {
    let mut tokens = tokens.into_iter();
    let Some(TokenTree::Ident(name)) = tokens.next() else {
        return false;
    };
    if name == "ignore" {
        return true;
    }
    if name != "cfg_attr" {
        return false;
    }
    let Some(TokenTree::Group(args)) = tokens.next() else {
        return false;
    };
    let mut fields = vec![TokenStream::new()];
    for token in args.stream() {
        if matches!(&token, TokenTree::Punct(p) if p.as_char() == ',') {
            fields.push(TokenStream::new());
        } else {
            fields.last_mut().unwrap().extend([token]);
        }
    }
    fields.into_iter().skip(1).any(ignored)
}

fn env_call(expr: &Expr) -> bool {
    let Expr::Call(call) = expr else { return false };
    let Expr::Path(function) = &*call.func else {
        return false;
    };
    let mut parts = function.path.segments.iter().rev();
    parts
        .next()
        .is_some_and(|s| s.ident == "var" || s.ident == "var_os")
        && parts.next().is_some_and(|s| s.ident == "env")
}

fn returns(block: &syn::Block) -> bool {
    let Some((Stmt::Expr(Expr::Return(ret), _), before)) = block.stmts.split_last() else {
        return false;
    };
    before.iter().all(print_statement) && ret.expr.as_deref().is_none_or(ok_unit)
}

fn print_statement(stmt: &Stmt) -> bool {
    let path = match stmt {
        Stmt::Macro(stmt) => &stmt.mac.path,
        Stmt::Expr(Expr::Macro(expr), _) => &expr.mac.path,
        _ => return false,
    };
    path.segments.last().is_some_and(|s| {
        matches!(
            s.ident.to_string().as_str(),
            "print" | "println" | "eprint" | "eprintln"
        )
    })
}

fn ok_unit(expr: &Expr) -> bool {
    let Expr::Call(call) = expr else { return false };
    matches!(&*call.func, Expr::Path(path) if path.path.segments.last().is_some_and(|s| s.ident == "Ok"))
        && call.args.len() == 1
        && matches!(call.args.first(), Some(Expr::Tuple(tuple)) if tuple.elems.is_empty())
}

fn skips(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Expr(Expr::If(branch), _) if returns(&branch.then_branch) => {
            matches!(&*branch.cond, Expr::MethodCall(call)
                if (call.method == "is_err" || call.method == "is_none") && env_call(&call.receiver))
        }
        Stmt::Local(local) => local.init.as_ref().is_some_and(|init|
            env_call(&init.expr) && matches!(&init.diverge, Some((_, expr)) if matches!(&**expr, Expr::Block(b) if returns(&b.block)))),
        _ => false,
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if item.attrs.iter().any(|attr| {
            attr.path()
                .segments
                .last()
                .is_some_and(|s| s.ident == "test")
        }) {
            for stmt in item.block.stmts.iter().filter(|stmt| skips(stmt)) {
                self.report(
                    stmt.span().start().line,
                    "Fail the test when its required variable is missing",
                );
            }
        }
        syn::visit::visit_item_fn(self, item);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-006"))]
fn includes_disabled_tests_and_macro_bodies() {
    let source = r##"
        #[test] #[ignore] fn plain() {}
        #[cfg(any())] #[ignore = "later"] fn one() {}
        macro_rules! make { () => { #[cfg_attr(x, test, cfg_attr(y, ignore))] fn two() {} } }
        // #[ignore]
        const EXAMPLE: &str = "#[ignore]";
        #[cfg_attr(ignore, allow(dead_code))] fn three() {}
    "##;
    assert_eq!(scan(Path::new("test.rs"), source).len(), 3);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-007"))]
fn direct_missing_variable_guards_only_in_tests() {
    let source = r##"
        #[test] fn one() { if std::env::var("A").is_err() { return; } }
        #[test] fn two() { let Some(v) = env::var_os("B") else { return }; }
        #[test] fn four() { if env::var("A").is_err() { eprintln!("missing"); return; } }
        #[test] fn five() -> Result<(), ()> {
            let Ok(v) = env::var("A") else { println!("missing"); return Ok(()) };
            Ok(())
        }
        #[test] fn six() { if env::var("A").is_err() { return Err(()); } }
        fn helper() { if env::var_os("A").is_none() { return; } }
        #[test] fn three() { if other::var("A").is_err() { return; } }
    "##;
    assert_eq!(scan(Path::new("test.rs"), source).len(), 4);
}
