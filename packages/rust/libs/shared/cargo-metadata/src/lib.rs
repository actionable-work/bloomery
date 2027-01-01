//! Typed projection of offline `cargo metadata --no-deps` output for the
//! workspace members a static check inspects.

use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

/// One offline Cargo invocation shared by checks of the same workspace.
pub struct CargoDiscovery {
    root: PathBuf,
    result: OnceLock<Result<Arc<Metadata>, String>>,
}

impl CargoDiscovery {
    /// No subprocess is started until a check requests the metadata.
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.canonicalize().unwrap_or_else(|_| root.to_owned()),
            result: OnceLock::new(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Cache failures too, so each policy can report the same error in its own terms.
    pub fn required(&self) -> Result<Arc<Metadata>, String> {
        self.result
            .get_or_init(|| Metadata::load(self.root()).map(Arc::new))
            .clone()
    }

    /// Workspace-relative directories keyed by Cargo package name.
    pub fn member_directories(
        &self,
    ) -> Result<std::collections::BTreeMap<String, PathBuf>, String> {
        Ok(self
            .required()?
            .workspace_packages()
            .filter_map(|package| {
                let dir = package
                    .manifest_path
                    .parent()?
                    .strip_prefix(self.root())
                    .ok()?;
                Some((package.name.clone(), dir.to_owned()))
            })
            .collect())
    }

    /// An optional consumer without a manifest must not satisfy a required lookup.
    pub fn optional(&self) -> Result<Arc<Metadata>, String> {
        if self.root.join("Cargo.toml").exists() {
            self.required()
        } else {
            Ok(Arc::default())
        }
    }
}

/// Workspace packages reported by Cargo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Metadata {
    workspace_members: Vec<String>,
    packages: Vec<Package>,
}

/// One Cargo package and the targets and dependencies its manifest declares.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Package {
    pub id: String,
    pub name: String,
    pub manifest_path: PathBuf,
    pub targets: Vec<Target>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
}

/// One compiled Cargo target.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Target {
    pub name: String,
    pub kind: Vec<String>,
    pub src_path: PathBuf,
}

/// One dependency declaration from a package manifest.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Dependency {
    /// Package name of the dependency.
    pub name: String,
    /// Manifest key when it differs from the package name.
    pub rename: Option<String>,
    pub kind: Option<String>,
    pub target: Option<String>,
}

/// Cargo dependency section that declared a dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DependencyKind {
    Normal,
    Development,
    Build,
}

impl Dependency {
    pub fn kind(&self) -> DependencyKind {
        match self.kind.as_deref() {
            Some("dev") => DependencyKind::Development,
            Some("build") => DependencyKind::Build,
            _ => DependencyKind::Normal,
        }
    }

    /// Key naming the dependency in its manifest section.
    pub fn manifest_key(&self) -> &str {
        self.rename.as_deref().unwrap_or(&self.name)
    }
}

impl Target {
    pub fn has_kind(&self, kinds: &[&str]) -> bool {
        self.kind.iter().any(|kind| kinds.contains(&kind.as_str()))
    }
}

/// Target kinds that produce a Rust library other crates can link.
pub const LIBRARY_KINDS: [&str; 6] = ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"];

impl Metadata {
    /// A workspace without a Cargo manifest contributes no Rust targets.
    pub fn load_if_present(root: &Path) -> Result<Self, String> {
        if root.join("Cargo.toml").exists() {
            Self::load(root)
        } else {
            Ok(Self::default())
        }
    }

    /// Every target kind covered by the Clippy suppression policy.
    pub fn clippy_sources(&self) -> Vec<PathBuf> {
        const KINDS: [&str; 7] = [
            "lib",
            "bin",
            "example",
            "test",
            "bench",
            "custom-build",
            "proc-macro",
        ];
        self.workspace_packages()
            .flat_map(|package| &package.targets)
            .filter(|target| target.has_kind(&KINDS))
            .map(|target| target.src_path.clone())
            .collect()
    }

    /// Visit shared integration helpers in test scope before other targets.
    pub fn test_first_sources(&self) -> Vec<(PathBuf, bool)> {
        let mut targets = self
            .workspace_packages()
            .flat_map(|p| &p.targets)
            .map(|t| (t.src_path.clone(), t.has_kind(&["test"])))
            .collect::<Vec<_>>();
        targets.sort_by_key(|(_, integration)| !integration);
        targets
    }

    /// Package, target and integration scope for test inventory collection.
    pub fn test_targets(&self) -> impl Iterator<Item = (&str, &Target, bool)> {
        self.workspace_packages().flat_map(|package| {
            package.targets.iter().filter_map(move |target| {
                let integration = target.has_kind(&["test"]);
                (integration || target.has_kind(&["bin"]) || target.has_kind(&LIBRARY_KINDS))
                    .then_some((package.name.as_str(), target, integration))
            })
        })
    }

    /// Run offline `cargo metadata --no-deps` for the workspace at `root`.
    ///
    /// Uses `$CARGO` when set so nested invocations reuse the active toolchain.
    pub fn load(root: &Path) -> Result<Self, String> {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let output = Command::new(cargo)
            .args([
                "metadata",
                "--offline",
                "--no-deps",
                "--format-version=1",
                "--manifest-path",
            ])
            .arg(root.join("Cargo.toml"))
            .current_dir(root)
            .output()
            .map_err(|error| format!("Unable to discover Cargo workspace targets: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "Cargo target discovery failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Self::parse(&output.stdout)
    }

    /// Parse Cargo metadata JSON.
    pub fn parse(json: &[u8]) -> Result<Self, String> {
        serde_json::from_slice(json)
            .map_err(|error| format!("Cargo returned invalid target metadata: {error}"))
    }

    /// Packages that are members of the workspace, in Cargo's order.
    pub fn workspace_packages(&self) -> impl Iterator<Item = &Package> {
        let members = self
            .workspace_members
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        self.packages
            .iter()
            .filter(move |package| members.contains(package.id.as_str()))
    }

    /// Rust crate name of the library target of the named package, when the
    /// package is known to this metadata.
    pub fn library_crate_name(&self, package: &str) -> Option<&str> {
        self.packages
            .iter()
            .find(|candidate| candidate.name == package)?
            .targets
            .iter()
            .find(|target| target.has_kind(&LIBRARY_KINDS))
            .map(|target| target.name.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::{DependencyKind, Metadata};
    use std::path::Path;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-RUN-024"))]
    fn optional_empty_inventory_does_not_fill_required_discovery() {
        let discovery = super::CargoDiscovery::new(Path::new("absent-cargo-workspace"));
        assert_eq!(
            discovery.optional().unwrap().workspace_packages().count(),
            0
        );
        assert!(discovery.result.get().is_none());
    }

    const METADATA: &str = r#"{
        "workspace_members": ["member"],
        "packages": [
            {"id": "member", "name": "member", "manifest_path": "/w/Cargo.toml",
             "targets": [{"name": "member", "kind": ["lib"], "src_path": "/w/src/lib.rs"}],
             "dependencies": [
                {"name": "dependency", "rename": null, "kind": null, "target": null},
                {"name": "serde_json", "rename": "json", "kind": "dev", "target": null},
                {"name": "cc", "rename": null, "kind": "build", "target": "cfg(unix)"}
             ]},
            {"id": "dependency", "name": "dependency", "manifest_path": "/d/Cargo.toml",
             "targets": [{"name": "dep_lib", "kind": ["proc-macro"], "src_path": "/d/src/lib.rs"}]}
        ]
    }"#;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-UNUSED-002"))]
    fn workspace_packages_exclude_non_members() {
        let metadata = Metadata::parse(METADATA.as_bytes()).expect("metadata");
        let members = metadata
            .workspace_packages()
            .map(|package| package.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(members, ["member"]);
        let member = metadata.workspace_packages().next().expect("member");
        assert_eq!(member.manifest_path, Path::new("/w/Cargo.toml"));
        assert_eq!(member.targets[0].src_path, Path::new("/w/src/lib.rs"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-UNUSED-006"))]
    fn dependencies_expose_kind_manifest_key_and_library_name() {
        let metadata = Metadata::parse(METADATA.as_bytes()).expect("metadata");
        let member = metadata.workspace_packages().next().expect("member");
        let kinds = member
            .dependencies
            .iter()
            .map(|dependency| (dependency.manifest_key(), dependency.kind()))
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                ("dependency", DependencyKind::Normal),
                ("json", DependencyKind::Development),
                ("cc", DependencyKind::Build),
            ]
        );
        assert_eq!(metadata.library_crate_name("dependency"), Some("dep_lib"));
        assert_eq!(metadata.library_crate_name("serde_json"), None);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-UNUSED-010"))]
    fn invalid_metadata_is_reported() {
        assert!(
            Metadata::parse(b"{}")
                .expect_err("missing fields")
                .starts_with("Cargo returned invalid target metadata")
        );
    }
}
