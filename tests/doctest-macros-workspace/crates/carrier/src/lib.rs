#[macro_export]
macro_rules! make {
    () => {
        // Expands to code that only rustc compiles: clippy sets `cfg(clippy)`.
        /// ```
        /// assert!(true);
        /// ```
        #[cfg(not(clippy))]
        pub fn only_rustc() {}
    };
}
