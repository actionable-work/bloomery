//! Leaf library that combines the shared helpers and the proc-macro.

pub use util::decimal;

/// Return the benchmark constant.
///
/// ```
/// assert_eq!(leaf::answer(), 42);
/// ```
pub fn answer() -> i64 {
    macros::value!()
}

#[cfg(test)]
mod tests {
    #[test]
    fn decimal_negative_9223372036854775808() {
        assert_eq!(super::decimal(-9223372036854775808), "-9223372036854775808");
    }
    #[test]
    fn decimal_negative_1000() {
        assert_eq!(super::decimal(-1000), "-1000");
    }
    #[test]
    fn decimal_negative_100() {
        assert_eq!(super::decimal(-100), "-100");
    }
    #[test]
    fn decimal_negative_10() {
        assert_eq!(super::decimal(-10), "-10");
    }
    #[test]
    fn decimal_negative_1() {
        assert_eq!(super::decimal(-1), "-1");
    }
    #[test]
    fn decimal_0() {
        assert_eq!(super::decimal(0), "0");
    }
    #[test]
    fn decimal_1() {
        assert_eq!(super::decimal(1), "1");
    }
    #[test]
    fn decimal_9() {
        assert_eq!(super::decimal(9), "9");
    }
    #[test]
    fn decimal_10() {
        assert_eq!(super::decimal(10), "10");
    }
    #[test]
    fn decimal_99() {
        assert_eq!(super::decimal(99), "99");
    }
    #[test]
    fn decimal_100() {
        assert_eq!(super::decimal(100), "100");
    }
    #[test]
    fn decimal_999() {
        assert_eq!(super::decimal(999), "999");
    }
    #[test]
    fn decimal_1000() {
        assert_eq!(super::decimal(1000), "1000");
    }
    #[test]
    fn decimal_2147483648() {
        assert_eq!(super::decimal(2147483648), "2147483648");
    }
    #[test]
    fn decimal_9223372036854775807() {
        assert_eq!(super::decimal(9223372036854775807), "9223372036854775807");
    }
}
