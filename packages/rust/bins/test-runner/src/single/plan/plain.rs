use syn::{Attribute, Item, Meta, Token, punctuated::Punctuated};

// A cfg on an enclosing module also makes its children conditional.
// Other cfg_attr uses (including requirement links) do not hide tests.
fn conditional(meta: &Meta) -> bool {
    if meta.path().is_ident("cfg") {
        return true;
    }
    let Meta::List(list) = meta else { return false };
    list.path.is_ident("cfg_attr")
        && list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|args| args.iter().skip(1).any(conditional))
}

fn unconditional(attrs: &[Attribute]) -> bool {
    !attrs.iter().any(|attr| conditional(&attr.meta))
}

fn test_attribute(attr: &Attribute) -> bool {
    attr.path()
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "test")
}

pub(super) fn collect(items: &[Item], prefix: &str, names: &mut Vec<String>) {
    for item in items {
        match item {
            Item::Fn(f) if unconditional(&f.attrs) && f.attrs.iter().any(test_attribute) => {
                names.push(format!("{prefix}::{}", f.sig.ident));
            }
            Item::Mod(m) if unconditional(&m.attrs) => {
                if let Some((_, children)) = &m.content {
                    collect(children, &format!("{prefix}::{}", m.ident), names);
                }
            }
            _ => {}
        }
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-096"))]
fn unconditional_paths_follow_module_and_function_guards() {
    for module in ["", "#[cfg(test)]", "#[cfg_attr(test, cfg(any()))]"] {
        for function in ["", "#[cfg(any())]"] {
            for attr in [
                "#[test]",
                "#[test] #[ignore]",
                "#[test] #[cfg_attr(any(), bloomery(\"id\"))]",
                "#[other::test]",
                "#[tokio::test(flavor = \"current_thread\")]",
                "#[test::other]",
            ] {
                let source = format!(
                    "{module} mod outer {{ mod inner {{ {function} {attr} fn case() {{}} }} }}"
                );
                let file = syn::parse_file(&source).unwrap();
                let mut names = Vec::new();
                collect(&file.items, "suite", &mut names);
                let expected = module.is_empty() && function.is_empty() && attr != "#[test::other]";
                assert_eq!(
                    names,
                    if expected {
                        vec!["suite::outer::inner::case"]
                    } else {
                        vec![]
                    },
                    "{source}"
                );
            }
        }
    }
}
