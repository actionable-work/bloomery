use proc_macro2::{TokenStream, TokenTree};
use std::collections::BTreeSet;
use syn::visit::{self, Visit};
use syn::{Block, FnArg, Ident, Item, Pat, Signature, Stmt, UseTree};

// Record the exact tokens explained by local syntax. In particular, a
// binding never excuses an import or the last segment of a qualified path.
#[derive(Default)]
pub(super) struct Args {
    pub explained: BTreeSet<usize>,
    pub calls: BTreeSet<usize>,
    pub glob: bool,
    pub bare: bool,
    function: bool,
    local: bool,
}

fn named(id: &Ident) -> bool {
    id == "args" || id == "r#args"
}

fn defines(item: &Item) -> bool {
    matches!(item, Item::Fn(f) if named(&f.sig.ident) && f.attrs.is_empty())
}

fn binds(pat: &Pat) -> bool {
    match pat {
        Pat::Ident(p) => named(&p.ident),
        Pat::Type(p) => binds(&p.pat),
        _ => false,
    }
}

fn contains(tokens: TokenStream, matches: fn(&TokenTree) -> bool) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Group(group) => contains(group.stream(), matches),
        _ => matches(&token),
    })
}

fn local_glob(item: &Item, items: &[Item]) -> bool {
    let Item::Use(import) = item else {
        return false;
    };
    let UseTree::Path(path) = &import.tree else {
        return false;
    };
    import.leading_colon.is_none()
        && matches!(*path.tree, UseTree::Glob(_))
        && items
            .iter()
            .any(|i| matches!(i, Item::Mod(m) if m.ident == path.ident))
}

impl Args {
    fn mark(&mut self, id: &Ident) {
        if named(id) {
            self.explained.insert(id.span().byte_range().start);
        }
    }

    fn parameters(&mut self, sig: &Signature) {
        self.local = sig
            .inputs
            .iter()
            .any(|p| matches!(p, FnArg::Typed(t) if t.attrs.is_empty() && binds(&t.pat)));
    }
}

impl<'a> Visit<'a> for Args {
    fn visit_file(&mut self, file: &'a syn::File) {
        self.function = file.items.iter().any(defines);
        for item in &file.items {
            // The module body is inspected separately, even for external files.
            if !local_glob(item, &file.items) {
                self.visit_item(item);
            }
        }
    }

    fn visit_item_use(&mut self, import: &'a syn::ItemUse) {
        if let UseTree::Path(path) = &import.tree {
            if path.ident == "super" && matches!(*path.tree, UseTree::Glob(_)) {
                return;
            }
            // Root references must name a checked shared helper.
            if path.ident == "crate"
                && let UseTree::Path(child) = &*path.tree
                && matches!(*child.tree, UseTree::Glob(_))
            {
                return;
            }
        }
        visit::visit_item_use(self, import);
    }

    fn visit_use_glob(&mut self, _: &'a syn::UseGlob) {
        self.glob = true;
    }

    fn visit_item(&mut self, item: &'a Item) {
        let saved = (self.function, self.local);
        self.local = false;
        match item {
            Item::Mod(m) => {
                self.mark(&m.ident);
                self.function = m
                    .content
                    .as_ref()
                    .is_some_and(|(_, items)| items.iter().any(defines));
            }
            Item::Fn(f) => self.parameters(&f.sig),
            _ => {}
        }
        visit::visit_item(self, item);
        (self.function, self.local) = saved;
    }

    fn visit_impl_item_fn(&mut self, f: &'a syn::ImplItemFn) {
        self.parameters(&f.sig);
        visit::visit_impl_item_fn(self, f);
        self.local = false;
    }

    fn visit_trait_item_fn(&mut self, f: &'a syn::TraitItemFn) {
        self.parameters(&f.sig);
        visit::visit_trait_item_fn(self, f);
        self.local = false;
    }

    fn visit_expr_closure(&mut self, closure: &'a syn::ExprClosure) {
        let saved = self.local;
        self.local |= closure.inputs.iter().any(binds);
        visit::visit_expr_closure(self, closure);
        self.local = saved;
    }

    fn visit_block(&mut self, block: &'a Block) {
        let saved = (self.function, self.local);
        self.function |= block
            .stmts
            .iter()
            .any(|s| matches!(s, Stmt::Item(i) if defines(i)));
        for stmt in &block.stmts {
            self.visit_stmt(stmt);
            // A let binding is invisible in its own initializer.
            if let Stmt::Local(l) = stmt {
                self.local |= l.attrs.is_empty() && binds(&l.pat);
            }
        }
        (self.function, self.local) = saved;
    }

    fn visit_pat_ident(&mut self, p: &'a syn::PatIdent) {
        self.mark(&p.ident);
        visit::visit_pat_ident(self, p);
    }

    fn visit_field(&mut self, field: &'a syn::Field) {
        if let Some(id) = &field.ident {
            self.mark(id);
        }
        visit::visit_field(self, field);
    }

    fn visit_field_value(&mut self, field: &'a syn::FieldValue) {
        if field.colon_token.is_some()
            && let syn::Member::Named(id) = &field.member
        {
            self.mark(id);
        }
        visit::visit_field_value(self, field);
    }

    fn visit_expr_path(&mut self, expr: &'a syn::ExprPath) {
        if (self.function || self.local)
            && let Some(id) = expr.path.get_ident()
        {
            self.bare |= named(id);
            self.mark(id);
        }
        visit::visit_expr_path(self, expr);
    }

    fn visit_macro(&mut self, mac: &'a syn::Macro) {
        if contains(
            mac.tokens.clone(),
            |t| matches!(t, TokenTree::Ident(id) if id == "use"),
        ) {
            // Macro input need not parse as Rust. A star may belong to a
            // grouped import anywhere in the token tree.
            self.glob |= contains(
                mac.tokens.clone(),
                |t| matches!(t, TokenTree::Punct(p) if p.as_char() == '*'),
            );
        } else if (self.function || self.local) && !mac.path.is_ident("macro_rules") {
            self.calls
                .insert(mac.delimiter.span().open().byte_range().start);
        }
    }
}
