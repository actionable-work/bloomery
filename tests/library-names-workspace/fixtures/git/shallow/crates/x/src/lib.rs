#![doc = include_str!("../README.md")]
#![doc = include_str!("README.md")]

const _: &str = env!("PROTO_READ");

pub fn value() -> u32 {
    42
}
