use crate::{Diagnostic, catalog};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Structural format version. This field is metadata rather than a catalogued option.
    pub version: u32,
    #[serde(default)]
    pub cache: CacheConfig,
    #[serde(default)]
    pub specs: SpecsConfig,
    #[serde(default)]
    pub scanners: ScannersConfig,
    // Nix build tables. They are owned by the flake interface and kept opaque
    // to the CLI so a shared config file parses without interpreting them.
    #[serde(default)]
    pub build: Option<toml::Value>,
    #[serde(default, rename = "devShell")]
    pub dev_shell: Option<toml::Value>,
    #[serde(default)]
    pub checks: Option<toml::Value>,
    #[serde(default)]
    pub features: Option<toml::Value>,
    #[serde(default)]
    pub sync: Option<toml::Value>,
    #[serde(default)]
    pub formatters: Option<toml::Value>,
    // Per-binary optimized build entries. Owned and evaluated by the flake
    // interface; kept opaque to the CLI apart from schema cataloguing and type
    // validation.
    #[serde(default)]
    pub optimize: Option<toml::Value>,
    // Sub-flake composition. Owned and evaluated by the flake interface; kept
    // opaque to the CLI apart from schema cataloguing and type validation.
    #[serde(default)]
    pub flakes: Option<toml::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheConfig {
    pub push: Option<Vec<String>>,
    pub paths: CachePaths,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CachePaths {
    #[default]
    Stdin,
    Args,
}

impl CacheConfig {
    pub fn validate(&self) -> Result<(), Diagnostic> {
        if let Some(argv) = &self.push
            && (argv.first().is_none_or(|name| name.trim().is_empty())
                || argv.iter().any(|arg| arg.contains('\0')))
        {
            return Err(Diagnostic::new(
                "ConfigurationError",
                "cache.push requires an executable and optional arguments without NUL bytes",
            ));
        }
        Ok(())
    }
}

pub const CURRENT_CONFIG_VERSION: u32 = 4;

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_CONFIG_VERSION,
            cache: CacheConfig::default(),
            specs: SpecsConfig::default(),
            scanners: ScannersConfig::default(),
            build: None,
            dev_shell: None,
            checks: None,
            features: None,
            sync: None,
            formatters: None,
            optimize: None,
            flakes: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpecsConfig {
    /// Explicit enablement override. `None` auto-detects from the presence of
    /// the configured specification root.
    #[serde(default)]
    pub enable: Option<bool>,
    #[serde(default = "default_specs_dir")]
    pub dir: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ScannersConfig {
    #[serde(default)]
    pub rust: RustScannerConfig,
    #[serde(default)]
    pub playwright: PlaywrightScannerConfig,
    #[serde(default)]
    pub nix: NixScannerConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RustScannerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_rust_paths")]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaywrightScannerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_playwright_paths")]
    pub paths: Vec<String>,
    #[serde(default = "default_tag_prefix")]
    pub tag_prefix: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NixScannerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_nix_paths")]
    pub paths: Vec<String>,
    #[serde(default = "default_nix_test_paths", rename = "testPaths")]
    pub test_paths: Vec<String>,
}

fn default_specs_dir() -> String {
    catalog::default_string(&["specs", "dir"])
}

fn default_tag_prefix() -> String {
    catalog::default_string(&["scanners", "playwright", "tag_prefix"])
}

fn default_true() -> bool {
    true
}

fn default_rust_paths() -> Vec<String> {
    catalog::default_string_list(&["scanners", "rust", "paths"])
}

fn default_playwright_paths() -> Vec<String> {
    catalog::default_string_list(&["scanners", "playwright", "paths"])
}

fn default_nix_paths() -> Vec<String> {
    catalog::default_string_list(&["scanners", "nix", "paths"])
}

fn default_nix_test_paths() -> Vec<String> {
    catalog::default_string_list(&["scanners", "nix", "testPaths"])
}

impl Default for SpecsConfig {
    fn default() -> Self {
        Self {
            enable: None,
            dir: default_specs_dir(),
        }
    }
}

impl Default for RustScannerConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            paths: default_rust_paths(),
        }
    }
}

impl Default for PlaywrightScannerConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            paths: default_playwright_paths(),
            tag_prefix: default_tag_prefix(),
        }
    }
}

impl Default for NixScannerConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            paths: default_nix_paths(),
            test_paths: default_nix_test_paths(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: Config,
    /// The user-authored TOML tree, before typed defaults are inserted.
    /// `None` means that the configuration file does not exist.
    pub raw: Option<toml::Value>,
}

/// One command's validated import-from-derivation policy, shared by planning
/// and profiling workers.
#[derive(Default)]
pub struct EvaluationExceptions(std::sync::OnceLock<(PathBuf, EvaluationPolicy)>);

#[derive(Default)]
pub struct EvaluationPolicy {
    pub workspace: bool,
    pub checks: BTreeSet<String>,
}

impl EvaluationExceptions {
    pub fn for_root(&self, root: &Path) -> &EvaluationPolicy {
        let (path, policy) = self.0.get_or_init(|| (root.to_owned(), read(root)));
        static STRICT: EvaluationPolicy = EvaluationPolicy {
            workspace: false,
            checks: BTreeSet::new(),
        };
        if path == root { policy } else { &STRICT }
    }
}

fn read(root: &Path) -> EvaluationPolicy {
    let Some(checks) = load(root).ok().and_then(|c| c.checks) else {
        return EvaluationPolicy::default();
    };
    EvaluationPolicy {
        workspace: checks.get("allowWorkspaceIFD").is_some(),
        checks: checks
            .get("allowIFD")
            .and_then(|v| v.as_table())
            .map(|table| table.keys().cloned().collect())
            .unwrap_or_default(),
    }
}

pub fn load(root: &Path) -> Result<Config, Diagnostic> {
    load_with_raw(root).map(|loaded| loaded.config)
}

pub fn load_with_raw(root: &Path) -> Result<LoadedConfig, Diagnostic> {
    let path = root.join(".bloomery/config.toml");
    let contents = match fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && fs::symlink_metadata(&path).is_err_and(|metadata_error| {
                    metadata_error.kind() == std::io::ErrorKind::NotFound
                }) =>
        {
            return Err(Diagnostic::new(
                "ConfigurationError",
                "config.toml is required; create .bloomery/config.toml to configure Bloomery",
            )
            .at(path, Some(1)));
        }
        Err(error) => {
            return Err(Diagnostic::new(
                "ConfigurationError",
                format!("Unable to read configuration: {error}"),
            )
            .at(path, Some(1)));
        }
    };
    let loaded = parse_contents(&contents, &path)?;
    let health = crate::health::HealthConfig::from_raw(loaded.raw.as_ref())?;
    health
        .validate_destination(root)
        .map_err(|diagnostic| diagnostic.at(path, None))?;
    Ok(loaded)
}

/// Parse and validate configuration contents without reading or writing a file.
pub fn parse_contents(contents: &str, path: &Path) -> Result<LoadedConfig, Diagnostic> {
    let raw = toml::from_str::<toml::Value>(contents).map_err(|error| {
        Diagnostic::new(
            "ConfigurationError",
            format!("Unable to parse configuration: {error}"),
        )
        .at(
            path.to_path_buf(),
            Some(error_span_line(contents, error.to_string())),
        )
    })?;
    validate_config_version(&raw, path)?;
    let config: Config = toml::from_str(contents).map_err(|error| {
        Diagnostic::new(
            "ConfigurationError",
            format!("Unable to parse configuration: {error}"),
        )
        .at(
            path.to_path_buf(),
            Some(error_span_line(contents, error.to_string())),
        )
    })?;
    crate::catalog::validate_raw(&raw)
        .map_err(|diagnostic| diagnostic.at(path.to_path_buf(), None))?;
    config.validate()?;
    Ok(LoadedConfig {
        config,
        raw: Some(raw),
    })
}

fn validate_config_version(raw: &toml::Value, path: &Path) -> Result<(), Diagnostic> {
    let version = raw.as_table().and_then(|table| table.get("version"));
    match version {
        None => Err(Diagnostic::new(
            "ConfigurationError",
            format!(
                "config.toml has no top-level version; add `version = {CURRENT_CONFIG_VERSION}` to .bloomery/config.toml"
            ),
        )
        .at(path.to_path_buf(), Some(1))),
        Some(toml::Value::Integer(version)) if *version == i64::from(CURRENT_CONFIG_VERSION) => {
            Ok(())
        }
        Some(toml::Value::Integer(version)) => Err(Diagnostic::new(
            "ConfigurationError",
            format!(
                "unsupported config format version {version}; supported version is {CURRENT_CONFIG_VERSION}. Run bloomery config upgrade"
            ),
        )
        .at(path.to_path_buf(), None)),
        Some(_) => Err(Diagnostic::new(
            "ConfigurationError",
            format!(
                "config.toml version must be integer {CURRENT_CONFIG_VERSION}"
            ),
        )
        .at(path.to_path_buf(), None)),
    }
}

impl Config {
    /// CLI lock operations and static analysis run from the flake root.
    pub fn has_root_manifest(&self, root: &Path) -> Result<bool, String> {
        let manifest = root.join("Cargo.toml");
        if let Some(path) = self
            .build
            .as_ref()
            .and_then(|b| b.get("cargoToml"))
            .and_then(toml::Value::as_str)
            && root.join(path) != manifest
        {
            return Err(format!(
                "unsupported build.cargoToml '{path}': the CLI requires Cargo.toml at the flake root '{}'",
                root.display()
            ));
        }
        Ok(manifest.is_file())
    }

    /// Validate an explicit configuration without reading repository files.
    pub fn validate(&self) -> Result<(), Diagnostic> {
        if self.version != CURRENT_CONFIG_VERSION {
            return Err(Diagnostic::new(
                "ConfigurationError",
                format!(
                    "unsupported config format version {}; supported version is {CURRENT_CONFIG_VERSION}. Run bloomery config upgrade",
                    self.version
                ),
            ));
        }
        self.cache.validate()?;
        self.validate_specs_dir()?;
        crate::specifications::from_config(self)?;
        self.scanners.validate()
    }

    fn validate_specs_dir(&self) -> Result<(), Diagnostic> {
        if self.specs.dir.trim().is_empty() {
            return Err(Diagnostic::new(
                "ConfigurationError",
                "specs.dir must not be empty",
            ));
        }
        let relative = Path::new(&self.specs.dir);
        if relative.is_absolute()
            || relative
                .components()
                .any(|component| component == Component::ParentDir)
        {
            return Err(Diagnostic::new(
                "ConfigurationError",
                "specs.dir must be a relative path inside .bloomery",
            ));
        }
        Ok(())
    }

    pub fn specs_root(&self, root: &Path) -> Result<PathBuf, Diagnostic> {
        self.validate_specs_dir()?;
        Ok(root.join(".bloomery").join(&self.specs.dir))
    }

    /// Whether specification management is active. An explicit `specs.enable`
    /// wins; otherwise management is enabled exactly when the configured
    /// specification root exists.
    pub fn spec_management_enabled(&self, root: &Path) -> bool {
        match self.specs.enable {
            Some(enabled) => enabled,
            None => self.specs_root(root).is_ok_and(|path| path.is_dir()),
        }
    }
}

impl ScannersConfig {
    /// Validate explicit scanner configuration without a configuration file.
    pub fn validate(&self) -> Result<(), Diagnostic> {
        validate_file_scanner("rust", self.rust.enabled, &self.rust.paths)?;
        validate_file_scanner(
            "playwright",
            self.playwright.enabled,
            &self.playwright.paths,
        )?;
        if self.playwright.enabled && self.playwright.tag_prefix.is_empty() {
            return Err(Diagnostic::new(
                "ConfigurationError",
                "scanners.playwright.tag_prefix must not be empty",
            ));
        }
        validate_file_scanner("nix", self.nix.enabled, &self.nix.paths)?;
        validate_paths("scanners.nix.testPaths", &self.nix.test_paths)?;
        Ok(())
    }
}

fn validate_file_scanner(name: &str, enabled: bool, patterns: &[String]) -> Result<(), Diagnostic> {
    if !enabled {
        return Ok(());
    }
    if patterns.is_empty() {
        return Err(Diagnostic::new(
            "ConfigurationError",
            format!("scanners.{name}.paths must contain at least one pattern"),
        ));
    }
    validate_paths(&format!("scanners.{name}.paths"), patterns)
}

fn validate_paths(name: &str, patterns: &[String]) -> Result<(), Diagnostic> {
    for pattern in patterns {
        let path = Path::new(pattern);
        if pattern.trim().is_empty()
            || path.is_absolute()
            || path
                .components()
                .any(|component| component == Component::ParentDir)
        {
            return Err(Diagnostic::new(
                "ConfigurationError",
                format!("{name} contains an invalid repository path: {pattern}"),
            ));
        }
    }
    Ok(())
}

fn error_span_line(contents: &str, error: String) -> usize {
    error
        .split(" at line ")
        .nth(1)
        .and_then(|line| line.split_whitespace().next())
        .and_then(|line| line.parse().ok())
        .unwrap_or_else(|| contents.lines().count().max(1))
}

#[cfg(test)]
mod tests {
    use super::{
        CURRENT_CONFIG_VERSION, NixScannerConfig, PlaywrightScannerConfig, RustScannerConfig, load,
    };
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn root() -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("bloomery-config-{suffix}"))
    }

    fn assert_default_scanner_paths(
        rust: &RustScannerConfig,
        playwright: &PlaywrightScannerConfig,
        nix: &NixScannerConfig,
    ) {
        assert_eq!(rust.paths, ["packages/rust/**/*.rs"]);
        assert_eq!(
            playwright.paths,
            [
                "packages/playwright/**/*.spec.ts",
                "packages/playwright/**/*.test.ts"
            ]
        );
        assert_eq!(playwright.tag_prefix, "@bloomery:");
        assert_eq!(
            nix.paths,
            ["*.nix", "lib/**/*.nix", "nix/**/*.nix", "tests/**/*.nix"]
        );
        assert_eq!(nix.test_paths, ["**/*.test.nix"]);
    }

    fn assert_default_scanners(
        rust: &RustScannerConfig,
        playwright: &PlaywrightScannerConfig,
        nix: &NixScannerConfig,
    ) {
        assert!(rust.enabled);
        assert!(playwright.enabled);
        assert!(nix.enabled);
        assert_default_scanner_paths(rust, playwright, nix);
    }

    fn assert_configuration_error(root: &Path) {
        let diagnostic = load(root).expect_err("configuration should be rejected");
        assert_eq!(diagnostic.code, "ConfigurationError");
    }

    fn write_versioned_config(path: &Path, contents: &str) {
        fs::write(path, format!("version = 4\n{contents}")).expect("config contents");
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-REQUIRED-001"))]
    fn missing_configuration_is_an_error() {
        let root = root();
        assert_configuration_error(&root);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-REQUIRED-002"))]
    fn partial_configuration_uses_defaults_for_omitted_tables_and_keys() {
        let root = root();
        let config_path = root.join(".bloomery/config.toml");
        fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");

        write_versioned_config(&config_path, "");
        let config = load(&root).expect("empty config should use defaults");
        assert_eq!(config.version, CURRENT_CONFIG_VERSION);
        assert_eq!(config.specs.dir, "specs");
        assert_eq!(config.specs.enable, None);
        assert_default_scanners(
            &config.scanners.rust,
            &config.scanners.playwright,
            &config.scanners.nix,
        );

        write_versioned_config(&config_path, "[specs]\n");
        let config = load(&root).expect("omitted scanner table should default");
        assert_eq!(config.specs.dir, "specs");
        assert_default_scanners(
            &config.scanners.rust,
            &config.scanners.playwright,
            &config.scanners.nix,
        );

        write_versioned_config(
            &config_path,
            "[scanners.rust]\nenabled = false\n\
             [scanners.playwright]\nenabled = false\n\
             [scanners.nix]\nenabled = false\n",
        );
        let config = load(&root).expect("omitted scanner keys should default");
        assert_eq!(config.specs.dir, "specs");
        assert!(!config.scanners.rust.enabled);
        assert!(!config.scanners.playwright.enabled);
        assert!(!config.scanners.nix.enabled);
        assert_default_scanner_paths(
            &config.scanners.rust,
            &config.scanners.playwright,
            &config.scanners.nix,
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-CATALOG-020"))]
    fn spec_management_enable_override_parses() {
        let root = root();
        let config_path = root.join(".bloomery/config.toml");
        fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");

        write_versioned_config(&config_path, "[specs]\nenable = false\n");
        let config = load(&root).expect("explicit false should load");
        assert_eq!(config.specs.enable, Some(false));

        write_versioned_config(&config_path, "[specs]\nenable = true\n");
        let config = load(&root).expect("explicit true should load");
        assert_eq!(config.specs.enable, Some(true));

        write_versioned_config(&config_path, "[specs]\ndir = \"specs\"\n");
        let config = load(&root).expect("absent override should load");
        assert_eq!(config.specs.enable, None);

        write_versioned_config(&config_path, "[specs]\nenable = \"yes\"\n");
        assert_configuration_error(&root);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn spec_management_auto_detects_and_overrides() {
        let root = root();
        let config_path = root.join(".bloomery/config.toml");
        fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");
        let specs = root.join(".bloomery/specs");

        write_versioned_config(&config_path, "[specs]\ndir = \"specs\"\n");
        let config = load(&root).expect("load");
        assert!(!config.spec_management_enabled(&root));

        fs::create_dir_all(&specs).expect("specs directory");
        assert!(config.spec_management_enabled(&root));

        write_versioned_config(&config_path, "[specs]\nenable = false\ndir = \"specs\"\n");
        let config = load(&root).expect("load");
        assert!(!config.spec_management_enabled(&root));

        write_versioned_config(&config_path, "[specs]\nenable = true\ndir = \"specs\"\n");
        let config = load(&root).expect("load");
        fs::remove_dir_all(&specs).expect("remove specs");
        assert!(config.spec_management_enabled(&root));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-CATALOG-015"))]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-CATALOG-016"))]
    fn nix_test_paths_default_override_and_validation() {
        let root = root();
        let config_path = root.join(".bloomery/config.toml");
        fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");

        write_versioned_config(&config_path, "");
        let config = load(&root).expect("empty config should use defaults");
        assert_eq!(config.scanners.nix.test_paths, ["**/*.test.nix"]);

        write_versioned_config(
            &config_path,
            "[scanners.nix]\ntestPaths = [\"specs/**/*.test.nix\"]\n",
        );
        let config = load(&root).expect("explicit testPaths should load");
        assert_eq!(config.scanners.nix.test_paths, ["specs/**/*.test.nix"]);
        assert_eq!(
            config.scanners.nix.paths,
            ["*.nix", "lib/**/*.nix", "nix/**/*.nix", "tests/**/*.nix"]
        );

        write_versioned_config(&config_path, "[scanners.nix]\ntestPaths = []\n");
        let config = load(&root).expect("empty testPaths disables discovery");
        assert!(config.scanners.nix.test_paths.is_empty());

        write_versioned_config(
            &config_path,
            "[scanners.nix]\ntestPaths = [\"../escaped.test.nix\"]\n",
        );
        assert_configuration_error(&root);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-REQUIRED-003"))]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-SECTIONS-001"))]
    fn build_tables_are_accepted_as_valid_configuration() {
        let root = root();
        let config_path = root.join(".bloomery/config.toml");
        fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");

        write_versioned_config(
            &config_path,
            "[build]\ncargoToml = \"Cargo.toml\"\nlibPackages = true\nunify = true\n\
             [build.toolchain]\nlinker = \"lld\"\n\
             [build.profile.release]\noptLevel = 3\n\
             [build.profile.dev]\noptLevel = 0\n\
             [build.flags]\ndoc = [\"-Dwarnings\"]\n\
             [devShell]\nenable = false\n\
             [checks]\nenable = true\n\
             [features]\ncratesIoIndex = \"crates-io-index\"\n",
        );
        let config = load(&root).expect("build tables should be accepted");
        assert_eq!(config.specs.dir, "specs");
        assert_default_scanners(
            &config.scanners.rust,
            &config.scanners.playwright,
            &config.scanners.nix,
        );
        assert!(config.build.is_some());
        assert!(config.dev_shell.is_some());
        assert!(config.checks.is_some());
        assert!(config.features.is_some());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-REQUIRED-004"))]
    fn present_malformed_unreadable_or_invalid_configuration_is_an_error() {
        let root = root();
        let config_path = root.join(".bloomery/config.toml");
        fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");

        write_versioned_config(&config_path, "[specs\n");
        assert_configuration_error(&root);

        fs::remove_file(&config_path).expect("remove malformed config");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("missing-target", &config_path).expect("dangling config");
            assert_configuration_error(&root);
            fs::remove_file(&config_path).expect("remove dangling config");
        }
        fs::create_dir(&config_path).expect("unreadable config directory");
        assert_configuration_error(&root);

        fs::remove_dir(&config_path).expect("remove config directory");
        write_versioned_config(
            &config_path,
            "[scanners.rust]\nenabled = true\npaths = []\n",
        );
        assert_configuration_error(&root);

        write_versioned_config(&config_path, "[scanners.nix]\nenabled = true\npaths = []\n");
        assert_configuration_error(&root);

        write_versioned_config(
            &config_path,
            "[scanners.nix]\nenabled = true\npaths = [\"../checks.nix\"]\n",
        );
        assert_configuration_error(&root);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-005"))]
    fn formatter_table_is_accepted_and_validated() {
        let root = write_config(
            "[formatters.prettier]\nenable = true\nbefore = [\"rustfmt\"]\nafter = []\n",
        );
        let config = load(&root).expect("[formatters] is valid configuration");
        assert!(config.formatters.is_some());
        let _ = fs::remove_dir_all(root);

        let root = write_config("[formatters.prettier]\ncommand = \"prettier\"\n");
        assert_configuration_error(&root);
        let _ = fs::remove_dir_all(root);
    }

    fn write_config(contents: &str) -> PathBuf {
        let root = root();
        let config_path = root.join(".bloomery/config.toml");
        fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");
        write_versioned_config(&config_path, contents);
        root
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VERSION-001"))]
    fn missing_version_asks_user_to_set_version_two() {
        let root = root();
        let config_path = root.join(".bloomery/config.toml");
        fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");
        fs::write(&config_path, "[specs]\ndir = \"specs\"\n").expect("unversioned config");

        let diagnostic = load(&root).expect_err("missing version should be rejected");
        assert_eq!(diagnostic.code, "ConfigurationError");
        assert!(diagnostic.message.contains("version = 4"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VERSION-002"))]
    fn version_four_is_accepted_as_current_format() {
        let root = write_config("");
        let config = load(&root).expect("version four should load");
        assert_eq!(config.version, CURRENT_CONFIG_VERSION);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VERSION-005"))]
    fn malformed_and_unsupported_versions_are_rejected() {
        for contents in [
            "version = 0\n",
            "version = 1\n",
            "version = 2\n",
            "version = -1\n",
            "version = 2.0\n",
            "version = \"2\"\n",
            "version = true\n",
            "version = 3\n",
            "version = 5\n",
        ] {
            let root = root();
            let config_path = root.join(".bloomery/config.toml");
            fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");
            fs::write(&config_path, contents).expect("invalid version config");
            let diagnostic = load(&root).expect_err("invalid version should be rejected");
            assert_eq!(diagnostic.code, "ConfigurationError", "{contents}");
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-001"))]
    fn build_keys_are_type_validated() {
        for contents in [
            "[checks]\nenable = \"yes\"\n",
            "[build]\nprofileName = 5\n",
            "[devShell]\npackages = [\"a\", 1]\n",
            "[build.profile.release]\ncodegenUnits = 0\n",
        ] {
            let root = write_config(contents);
            assert_configuration_error(&root);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-002"))]
    fn unknown_build_keys_are_rejected() {
        for contents in [
            "[checks]\nbogus = true\n",
            "[build.profile.release]\nbogus = true\n",
            "[build.toolchain]\nbogus = \"rustc\"\n",
            "[toolchain]\nrustc = \"rustc\"\n",
            "[wat]\nenable = true\n",
        ] {
            let root = write_config(contents);
            assert_configuration_error(&root);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-003"))]
    fn enum_and_union_values_are_enforced() {
        for contents in [
            "[build.toolchain]\nlinker = \"gold\"\n",
            "[build.profile.release]\npanic = \"crash\"\n",
            "[build.profile.release]\nlto = \"fast\"\n",
            "[build.profile.release]\noptLevel = 9\n",
        ] {
            let root = write_config(contents);
            assert_configuration_error(&root);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-004"))]
    fn package_strings_are_accepted_without_resolution() {
        let root = write_config(
            "[build.toolchain]\nrustc = \"llvmPackages.lld\"\n\
             [devShell]\npackages = [\"rust-analyzer\", \"bacon\"]\n",
        );
        let config = load(&root).expect("package strings are valid configuration");
        assert!(config.build.is_some());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-SECTIONS-002"))]
    fn flakes_table_is_accepted_as_valid_configuration() {
        let root = write_config(
            "[flakes.tests-basic]\npath = \"tests/basic-workspace\"\n\
             packages = true\napps = false\nchecks = \"individual\"\n",
        );
        let config = load(&root).expect("flakes table should be accepted");
        assert_eq!(config.specs.dir, "specs");
        assert_default_scanners(
            &config.scanners.rust,
            &config.scanners.playwright,
            &config.scanners.nix,
        );
        assert!(config.flakes.is_some());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-006"))]
    fn flake_elevation_keys_are_type_validated() {
        for contents in [
            "[flakes.x]\npath = 5\n",
            "[flakes.x]\npath = \"tests/x\"\npackages = \"yes\"\n",
            "[flakes.x]\npath = \"tests/x\"\napps = [1]\n",
            "[flakes.x]\npath = \"tests/x\"\nbillets = \"yes\"\n",
            "[flakes.x]\npath = \"tests/x\"\nchecks = \"always\"\n",
        ] {
            let root = write_config(contents);
            assert_configuration_error(&root);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-008"))]
    fn optimization_entry_keys_are_type_validated() {
        let root = write_config(
            "[optimize.my-server]\nenable = true\nscript = \"scripts/train.sh\"\n\n[optimize.my-server.pgo]\nenable = true\nscope = \"all\"\n\n[optimize.my-server.bolt]\nenable = true\nfunctions = false\nblocks = true\n\n[optimize.my-server.systems.x86_64-linux]\ntargetCpu = \"x86-64-v4\"\n",
        );
        let config = load(&root).expect("valid optimize table");
        assert!(config.optimize.is_some());
        let _ = fs::remove_dir_all(root);

        for contents in [
            "[optimize.my-server]\nenable = \"yes\"\n",
            "[optimize.my-server]\nscript = 5\n",
            "[optimize.my-server]\nsystems = \"x86_64-linux\"\n",
            "[optimize.my-server.systems.x86_64-linux]\ntargetCpu = 5\n",
            "[optimize.my-server.pgo]\nscope = \"everything\"\n",
            "[optimize.my-server.pgo]\nenable = \"yes\"\n",
            "[optimize.my-server.bolt]\nfunctions = \"yes\"\n",
        ] {
            let root = write_config(contents);
            assert_configuration_error(&root);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-009"))]
    fn unsupported_optimization_entry_keys_are_rejected() {
        for contents in [
            "[optimize.my-server]\nenable = true\nbogus = true\n",
            "[optimize.my-server]\nprofile = \"release\"\n",
            "[optimize.my-server]\ntargetCpu = \"x86-64-v3\"\n",
            "[optimize.my-server.systems.x86_64-linux]\nenable = true\n",
            "[optimize.my-server.pgo]\nbogus = true\n",
            "[optimize.my-server.bolt]\nruns = 2\n",
        ] {
            let root = write_config(contents);
            assert_configuration_error(&root);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-VALIDATION-007"))]
    fn unsupported_flake_elevation_keys_are_rejected() {
        for contents in [
            "[flakes.x]\npath = \"tests/x\"\ndevShells = true\n",
            "[flakes.x]\npath = \"tests/x\"\nformatter = true\n",
            "[flakes.x]\npath = \"tests/x\"\nbogus = true\n",
        ] {
            let root = write_config(contents);
            assert_configuration_error(&root);
            let _ = fs::remove_dir_all(root);
        }
    }
}
