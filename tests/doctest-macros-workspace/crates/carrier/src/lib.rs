#[macro_export]
macro_rules! make {
    () => {
        // Expands to code that only rustc compiles: clippy sets `cfg(clippy)`.
        #[cfg(not(clippy))]
        pub fn only_rustc() {}
    };
}
