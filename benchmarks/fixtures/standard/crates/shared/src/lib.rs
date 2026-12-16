//! Shared library used by the benchmark binary.

pub use util::decimal;

/// Format a value with the shared prefix.
///
/// ```
/// assert_eq!(shared::label(-7), "shared:-7");
/// ```
pub fn label(value: i64) -> String {
    format!("shared:{}", decimal(value))
}

#[cfg(test)]
mod tests {
    #[test]
    fn label_negative_9223372036854775808() {
        assert_eq!(
            super::label(-9223372036854775808),
            "shared:-9223372036854775808"
        );
    }
    #[test]
    fn label_negative_1000() {
        assert_eq!(super::label(-1000), "shared:-1000");
    }
    #[test]
    fn label_negative_100() {
        assert_eq!(super::label(-100), "shared:-100");
    }
    #[test]
    fn label_negative_10() {
        assert_eq!(super::label(-10), "shared:-10");
    }
    #[test]
    fn label_negative_1() {
        assert_eq!(super::label(-1), "shared:-1");
    }
    #[test]
    fn label_0() {
        assert_eq!(super::label(0), "shared:0");
    }
    #[test]
    fn label_1() {
        assert_eq!(super::label(1), "shared:1");
    }
    #[test]
    fn label_9() {
        assert_eq!(super::label(9), "shared:9");
    }
    #[test]
    fn label_10() {
        assert_eq!(super::label(10), "shared:10");
    }
    #[test]
    fn label_99() {
        assert_eq!(super::label(99), "shared:99");
    }
    #[test]
    fn label_100() {
        assert_eq!(super::label(100), "shared:100");
    }
    #[test]
    fn label_999() {
        assert_eq!(super::label(999), "shared:999");
    }
    #[test]
    fn label_1000() {
        assert_eq!(super::label(1000), "shared:1000");
    }
    #[test]
    fn label_2147483648() {
        assert_eq!(super::label(2147483648), "shared:2147483648");
    }
    #[test]
    fn label_9223372036854775807() {
        assert_eq!(
            super::label(9223372036854775807),
            "shared:9223372036854775807"
        );
    }
}
