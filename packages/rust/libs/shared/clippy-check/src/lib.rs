//! Workspace-wide clippy suppression discovery over Cargo targets.

use bloomery_cargo_metadata::CargoDiscovery;
use bloomery_diagnostics::Diagnostic;
use bloomery_lint_scanning::{AnalysisSession, find_clippy_suppressions};
use std::path::Path;

/// Scan every workspace member target for clippy suppressions not in `allow`.
///
/// Targets come from offline `cargo metadata --no-deps`; discovery failures are
/// reported as `ClippySourceError` diagnostics.
pub fn check_workspace_clippy_suppressions(
    root: &Path,
    allow: &[String],
    session: &AnalysisSession,
) -> Result<(), Vec<Diagnostic>> {
    check_with_discovery(&CargoDiscovery::new(root), allow, session)
}

/// Use a command's shared target inventory.
pub fn check_with_discovery(
    discovery: &CargoDiscovery,
    allow: &[String],
    session: &AnalysisSession,
) -> Result<(), Vec<Diagnostic>> {
    let metadata = discovery
        .required()
        .map_err(|message| vec![Diagnostic::new("ClippySourceError", message)])?;
    find_clippy_suppressions(discovery.root(), &metadata.clippy_sources(), allow, session)
}

#[cfg(test)]
mod tests {
    use bloomery_cargo_metadata::Metadata;
    use std::path::PathBuf;

    #[test]
    fn target_sources_cover_only_scanned_kinds_of_workspace_members() {
        let metadata = Metadata::parse(
            br#"{
                "workspace_members": ["member"],
                "packages": [
                    {"id": "member", "name": "member", "manifest_path": "/w/Cargo.toml", "targets": [
                        {"name": "member", "kind": ["lib"], "src_path": "/w/src/lib.rs"},
                        {"name": "build-script-build", "kind": ["custom-build"], "src_path": "/w/build.rs"},
                        {"name": "ffi", "kind": ["cdylib"], "src_path": "/w/src/ffi.rs"}
                    ]},
                    {"id": "dependency", "name": "dependency", "manifest_path": "/d/Cargo.toml", "targets": [
                        {"name": "dependency", "kind": ["lib"], "src_path": "/d/src/lib.rs"}
                    ]}
                ]
            }"#,
        )
        .expect("metadata");
        assert_eq!(
            metadata.clippy_sources(),
            vec![PathBuf::from("/w/src/lib.rs"), PathBuf::from("/w/build.rs")]
        );
    }
}
