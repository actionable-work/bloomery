//! Content identities for catalog inputs and derivation boundaries.

pub mod cutoff;

use sha2::{Digest, Sha256};

/// Prefixed digest for input bytes and static reports.
pub fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}
