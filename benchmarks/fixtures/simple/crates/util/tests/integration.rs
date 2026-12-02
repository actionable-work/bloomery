//! Integration test exercising the public `util` API.

#[test]
fn formats_through_the_public_api() {
    assert_eq!(util::decimal(1234), "1234");
}
