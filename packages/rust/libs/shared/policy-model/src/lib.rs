//! Check policies parsed from catalog settings.
pub use bloomery_schema::Diagnostic;
use bloomery_schema::catalog;

pub mod blast_radius;
pub mod build_script_inputs;
pub mod clippy;
pub mod health;
pub mod layers;
mod policy;
pub mod slow_tests;
pub mod unused_dependencies;
