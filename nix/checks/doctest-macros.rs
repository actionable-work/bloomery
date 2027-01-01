// Pass the caller's expression through as documentation.
extern crate proc_macro;
use proc_macro::{TokenStream, TokenTree};

#[proc_macro_attribute]
pub fn example(input: TokenStream, item: TokenStream) -> TokenStream {
    let text = input.to_string();
    let value = text.strip_prefix("doc = ").unwrap_or(&text);
    format!("#[doc = {value}] {item}").parse().unwrap()
}

#[proc_macro_derive(Example, attributes(example_text))]
pub fn derive_example(item: TokenStream) -> TokenStream {
    let TokenTree::Group(attribute) = item.into_iter().nth(1).unwrap() else {
        panic!("missing helper attribute")
    };
    let TokenTree::Group(input) = attribute.stream().into_iter().nth(1).unwrap() else {
        panic!("missing helper argument")
    };
    example(input.stream(), "pub fn f() {}".parse().unwrap())
}
