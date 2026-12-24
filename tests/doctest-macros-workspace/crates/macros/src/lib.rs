use proc_macro::TokenStream;

#[proc_macro]
pub fn make(input: TokenStream) -> TokenStream {
    input
}
