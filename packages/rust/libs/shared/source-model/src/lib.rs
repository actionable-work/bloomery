//! Rust source descriptions shared by catalog discovery and health analysis.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthTarget {
    pub kind: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSourceCrate {
    pub name: String,
    pub manifest_path: String,
    pub targets: Vec<HealthTarget>,
}
