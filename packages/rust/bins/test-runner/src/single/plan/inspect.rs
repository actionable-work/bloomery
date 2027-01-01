use super::{Dependencies, Reason, Structure};
use proc_macro2::{Delimiter, TokenStream, TokenTree};

fn punct(token: Option<&TokenTree>, ch: char) -> bool {
    matches!(token, Some(TokenTree::Punct(p)) if p.as_char() == ch)
}

fn word(token: Option<&TokenTree>, name: &str) -> bool {
    matches!(token, Some(TokenTree::Ident(id)) if id == name)
}

fn separator(tokens: &[TokenTree]) -> bool {
    punct(tokens.first(), ':') && punct(tokens.get(1), ':')
}

fn sensitive(token: Option<&TokenTree>) -> bool {
    matches!(token, Some(TokenTree::Ident(id)) if matches!(id.to_string().trim_start_matches("r#"), "env" | "std" | "args"))
}

// Both std::$module and $module::env can hide process access.
fn substitution(head: &[TokenTree], tail: &[TokenTree]) -> bool {
    let before = head.len();
    (before >= 3 && separator(&head[before - 2..]) && sensitive(head.get(before - 3)))
        || (tail.len() >= 4 && separator(&tail[1..]) && sensitive(tail.get(3)))
}

const STARTUP: Reason = "uses startup or registration code";

// Only inspect attribute heads. Arguments of allow, cfg and other
// unrelated attributes may use the same identifiers.
fn attribute(items: &[TokenTree]) -> Result<(), Reason> {
    let end = items
        .iter()
        .position(|t| matches!(t, TokenTree::Group(_)) || punct(Some(t), '='))
        .unwrap_or(items.len());
    let Some(TokenTree::Ident(id)) = items[..end].last() else {
        return Ok(());
    };
    let name = id.to_string();
    let name = name.trim_start_matches("r#");
    match name {
        "cfg_attr" | "unsafe" => {
            if let Some(TokenTree::Group(args)) = items.get(end) {
                let args: Vec<_> = args.stream().into_iter().collect();
                for attr in args
                    .split(|t| punct(Some(t), ','))
                    .skip(usize::from(name == "cfg_attr"))
                {
                    attribute(attr)?;
                }
            }
        }
        "macro_export" => return Err("uses macro_export"),
        "global_allocator" => return Err("uses global_allocator"),
        "no_mangle" => return Err("uses no_mangle"),
        "export_name" => return Err("uses export_name"),
        "macro_use" => return Err("uses macro_use"),
        "link_section" | "used" | "dtor" | "distributed_slice" | "constructor" => {
            return Err(STARTUP);
        }
        _ => {}
    }
    Ok(())
}

fn process_exe(value: &str) -> bool {
    value.match_indices("/proc/").any(|(i, _)| {
        value[i + 6..]
            .split_once('/')
            .is_some_and(|(pid, tail)| !pid.is_empty() && tail.starts_with("exe"))
    })
}

fn literal(lit: &proc_macro2::Literal) -> Result<(), Reason> {
    let value = match syn::parse_str::<syn::Lit>(&lit.to_string()) {
        Ok(syn::Lit::Str(s)) => s.value(),
        Ok(syn::Lit::ByteStr(s)) => String::from_utf8_lossy(&s.value()).into_owned(),
        Ok(syn::Lit::CStr(s)) => s.value().to_string_lossy().into_owned(),
        Ok(_) => return Ok(()),
        Err(_) => return Err("cannot parse source"),
    };
    if value == "CARGO_CRATE_NAME" {
        return Err("uses CARGO_CRATE_NAME");
    }
    if process_exe(&value) {
        return Err("uses process executable");
    }
    Ok(())
}

fn process_name(
    name: &str,
    head: &[TokenTree],
    tail: &[TokenTree],
    explained: bool,
    context: Context,
    deps: &mut Dependencies,
) -> Result<(), Reason> {
    let dot = punct(head.last(), '.') && !punct(head.iter().rev().nth(1), '.');
    let call = matches!(tail.first(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis);
    if dot && call {
        return Ok(());
    }
    if name == "current_exe" {
        return Err("uses current_exe");
    }
    let qualified = head.len() >= 2 && separator(&head[head.len() - 2..]);
    let definition = [
        "fn", "struct", "enum", "union", "type", "const", "static", "trait",
    ]
    .iter()
    .any(|kw| word(head.last(), kw));
    if name == "args" && !qualified && (dot || definition || explained || context.bound) {
        deps.bare_args |= !dot && !definition && context.bound;
        return Ok(());
    }
    Err("uses process arguments")
}

#[derive(Clone, Copy, Default)]
struct Context {
    in_macro: bool,
    bound: bool,
}

pub(super) fn tokens(
    stream: TokenStream,
    deps: &mut Dependencies,
    depth: usize,
    structure: &Structure,
) -> Result<(), Reason> {
    walk(stream, deps, depth, structure, Context::default())
}

fn walk(
    stream: TokenStream,
    deps: &mut Dependencies,
    depth: usize,
    structure: &Structure,
    context: Context,
) -> Result<(), Reason> {
    let items: Vec<_> = stream.into_iter().collect();
    for (i, token) in items.iter().enumerate() {
        let head = &items[..i];
        let tail = &items[i + 1..];
        match token {
            TokenTree::Group(g) => {
                let pos = g.span_open().byte_range().start;
                let nested = structure.modules.contains(&pos);
                let inner = Context {
                    in_macro: context.in_macro
                        || (punct(head.last(), '!')
                            && matches!(head.iter().rev().nth(1), Some(TokenTree::Ident(_)))),
                    bound: context.bound || structure.args.calls.contains(&pos),
                };
                if g.delimiter() == Delimiter::Bracket
                    && (punct(head.last(), '#')
                        || (i >= 2 && punct(head.last(), '!') && punct(head.get(i - 2), '#')))
                {
                    attribute(&g.stream().into_iter().collect::<Vec<_>>())?;
                }
                walk(
                    g.stream(),
                    deps,
                    depth + usize::from(nested),
                    structure,
                    inner,
                )?;
            }
            TokenTree::Punct(p) if p.as_char() == '$' && substitution(head, tail) => {
                return Err("uses process arguments");
            }
            TokenTree::Literal(lit) => literal(lit)?,
            TokenTree::Ident(ident) => {
                let name = ident.to_string();
                let name = name.trim_start_matches("r#");
                match name {
                    "crate" | "super" if context.in_macro && !separator(tail) => {
                        return Err("passes crate root to macro");
                    }
                    "crate" | "super" => relative(name, tail, depth, deps)?,
                    "extern" if word(tail.first(), "crate") => return Err("uses extern crate"),
                    "linkme" | "inventory" | "ctor" | "ctor_lite" | "static_init" | "test_ctor" => {
                        return Err(STARTUP);
                    }
                    "args" | "args_os" | "current_exe" => {
                        let pos = ident.span().byte_range().start;
                        process_name(
                            name,
                            head,
                            tail,
                            structure.args.explained.contains(&pos),
                            context,
                            deps,
                        )?;
                    }
                    "module_path" if punct(tail.first(), '!') => return Err("uses module_path!"),
                    "file" | "include" if punct(tail.first(), '!') => {
                        return Err("uses file! or include!");
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn relative(
    word: &str,
    mut tail: &[TokenTree],
    depth: usize,
    deps: &mut Dependencies,
) -> Result<(), Reason> {
    let mut remaining = if word == "crate" {
        0
    } else {
        depth.checked_sub(1).ok_or("uses super beyond root")?
    };
    loop {
        if matches!(tail.first(), Some(TokenTree::Ident(id)) if id == "as") {
            return Err("aliases crate root");
        }
        if !punct(tail.first(), ':') || !punct(tail.get(1), ':') {
            return Ok(());
        }
        if remaining > 0 {
            match tail.get(2) {
                Some(TokenTree::Group(group)) => {
                    // In a grouped import a further super starts from the
                    // group's parent, not the enclosing lexical module.
                    return tokens(group.stream(), deps, remaining, &Structure::default());
                }
                token if punct(token, '*') => return Ok(()),
                _ => {}
            }
        }
        let Some(TokenTree::Ident(name)) = tail.get(2) else {
            return Err("uses crate::");
        };
        if name != "super" {
            if remaining == 0 {
                deps.roots.insert(name.to_string());
            }
            return Ok(());
        }
        remaining = remaining.checked_sub(1).ok_or("uses crate::")?;
        tail = &tail[3..];
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-080"))]
fn only_paths_reaching_the_root_require_shared_helpers() {
    for (path, reaches_root) in [
        ("super::{config, *}", false),
        ("super::{super::config}", true),
    ] {
        let mut deps = Dependencies::default();
        super::parse(&format!("mod inner {{ use {path}; }}"), &mut deps, 1).unwrap();
        assert_eq!(deps.roots.contains("config"), reaches_root);
    }
    for file_depth in 1..=4 {
        for inline in 0..=3 {
            for hops in 1..=file_depth + inline {
                let mut source = format!(
                    "fn f() {{ check!({}config::VALUE); }}",
                    "super::".repeat(hops)
                );
                for _ in 0..inline {
                    source = format!("mod inner {{ {source} }}");
                }
                let mut deps = Dependencies::default();
                super::parse(&source, &mut deps, file_depth).unwrap();
                assert_eq!(
                    deps.roots.contains("config"),
                    hops == file_depth + inline,
                    "{source}"
                );
            }
        }
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-090"))]
fn everyday_names_stay_combined() {
    for source in [
        "fn f(x: X) { x.submit(); x.used(); x.args(); x.args_os(); x.current_exe(); }",
        "struct X { args: usize, used: bool } // ctor",
        "mod local {} use local::*; fn args() {} fn f() { args(); }",
        "use std::env::*; fn f(x: X) { x.args(); let used = x.current_exe(); }",
        "mod local { mod nested { use super::*; fn f() { let args = || 1; args(); } } }",
        "use std::env::*; fn f() { let _ = x.args; }",
        "use other::submit; submit!(X);",
        "fn f() { submit!(X); }",
        "fn submit() {} fn used() {} fn construct() {}",
        r#"#[allow(used)] fn f() { println!("inventory::submit! #[ctor] std::env::args()"); }"#,
        "pub(crate) fn f() {}",
        "fn f(args: X) { let x = X { args: args.len() }; check!(args); }",
        "fn f() { let args: X = x; { args(); } }",
        "mod args {} impl X { fn args(&self) {} }",
        "fn f() { let f = |args: X| args; }",
        "impl X { fn f(&self, args: X) { args(); } }",
        "struct args; type Other = X;",
        "fn f() { let _ = S { args: 1 }; }",
    ] {
        assert!(
            super::parse(source, &mut Dependencies::default(), 0).is_ok(),
            "{source}"
        );
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-081"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-082"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-083"))]
fn identity_and_registration_require_separate_programs() {
    let mut missed = Vec::new();
    for source in [
        "use std::env::*; fn f() { let args = || 1; args(); }",
        "use std::env::*; fn args() {} fn f() { args(); }",
        "fn f() { common::env::args(); }",
        "use common::env; fn f() { env::args_os(); }",
        "use common::*; fn f() { env::current_exe(); }",
        "use common::*; fn f() { args(); }",
        "mod e { pub use std::env::*; } fn f() { e::current_exe(); }",
        "use std::env; pub mod n { use super::*; fn f() { env::args(); } }",
        "fn f() { return ::std::env::args(); }",
        "use std::env::*; fn f() { let f = args; f(); }",
        "fn f() { macro_rules! m { ($e:ident) => { std::$e::args() } } m!(env); }",
        "fn f() { macro_rules! m { ($f:ident) => { env::$f() } } }",
        "fn f() { macro_rules! m { ($e:ident) => { $e::env::var() } } }",
        "common::inventory::submit!();",
        "pub use inventory;",
        "fn f() { macro_rules! m { ($f:ident) => { r#env::$f() } } }",
        "fn f() { macro_rules! m { ($f:ident) => { std::$f() } } }",
        "fn f() { macro_rules! m { ($f:ident) => { args::$f() } } }",
        "fn ctor() {}",
        "struct S { inventory: bool }",
        "use linkme as l;",
        "use ctor::*;",
        "fn f() { macro_rules! p { ($a:tt) => {} } p!(crate); }",
        "fn f() { macro_rules! p { ($a:tt $b:tt) => { $a::$b::LIMIT } } p!(crate config); }",
        "use other::args; fn f() { args(); }",
        "fn args() {} use other::{args as argv};",
        "fn args() {} fn f() { other::args(); }",
        "fn f() { let args = args; }",
        "fn f(args: X) {} fn g() { args(); }",
        "fn f() { { let args = x; } args(); }",
        "fn f() { let _ = x.current_exe; }",
        "fn f() { let _ = x.args_os; }",
        "fn f() { let _ = r#args; }",
        "fn f() { let _ = 0..args(); }",
        "use std::env::*; fn f() { current_exe(); }",
        "fn f() { std::env::args(); }",
        "use std::{env as e}; fn f() { e::args_os(); }",
        "use std::env::{self as e}; fn f() { e::current_exe(); }",
        "use std::env::args as argv;",
        "use std::env::*; fn f() { args(); }",
        "use std::*; fn f() { env::args_os(); }",
        "fn f() { assert!(std::env::current_exe().is_ok()); }",
        "#[cfg_attr(test, unsafe(link_section = \"x\"))] static X: u8 = 0;",
        "#[cfg_attr(test, used)] static X: u8 = 0;",
        "#[ctor::ctor] fn f() {}",
        "use inventory as i; i::submit!{X}",
        "use inventory::submit as register; register!{X}",
        "use inventory::*; submit!{X}",
        r#"const P: &[u8] = b"/proc/self/exe";"#,
        "linkme::distributed_slice!(X);",
        "ctor::ctor!(X);",
        "fn f() { p!(crate config); }",
        r#"fn f() { format!("/proc/{}/exe", 12); }"#,
        r#"const P: &str = r"/proc/42/exe";"#,
    ] {
        // At helper depth super::* stays within the crate.
        let depth = usize::from(source.contains("super::*"));
        if super::parse(source, &mut Dependencies::default(), depth).is_ok() {
            missed.push(source);
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-082"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-090"))]
fn args_requires_a_visible_binding() {
    let mut wrong = Vec::new();
    for (signature, declaration, local, function) in [
        ("fn f()", "", false, false),
        ("fn f(args: X)", "", true, false),
        ("fn f()", "let args = x;", true, false),
        ("fn f()", "fn args() {}", false, true),
    ] {
        for (expression, visible) in [
            ("args", local || function),
            ("check!(args)", local || function),
            ("{ args() }", local || function),
            ("{ fn inner() { args(); } }", function),
            ("{ mod inner { fn g() { args(); } } }", false),
            ("other::args", false),
        ] {
            let source = format!("{signature} {{ {declaration} {expression}; }}");
            if super::parse(&source, &mut Dependencies::default(), 0).is_ok() != visible {
                wrong.push(source);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}
