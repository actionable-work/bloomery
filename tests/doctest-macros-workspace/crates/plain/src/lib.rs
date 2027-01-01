pub fn value() -> u32 {
    1
}

#[macro_export]
macro_rules! plain_value {
    () => {
        1
    };
}
