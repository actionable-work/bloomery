//! A strict record can be read directly by derivation path when Nix still
//! identifies the same locked flake. Never reuse a verdict or store validity.
use super::{Source, metadata};
use crate::{CATALOG_RECORD, guard, missing_flake_attribute, parse_record, record_output};
use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MAX_ENTRY: u64 = 4096;

pub struct Records<'a> {
    pub source: &'a Source,
    pub nix: &'a OsStr,
    pub root: &'a Path,
    pub workspace: bool,
    pub coordinated: bool,
}

impl Records<'_> {
    fn catalog_target(&self) -> &'static str {
        if self.workspace {
            CATALOG_RECORD.output
        } else {
            "bloomeryStrictCatalog"
        }
    }

    /// Called under catalog admission, including fallback attributes.
    pub fn catalog(
        &self,
        system: &str,
        run: impl Fn(&[OsString]) -> Result<Output, String>,
        failure: impl Fn(&str, &Output, bool) -> String,
        canceled: impl Fn() -> bool,
    ) -> Result<Option<(Value, bool)>, String> {
        let record = &CATALOG_RECORD;
        let (output, old) = record_output(
            system,
            self.catalog_target(),
            (!self.workspace).then_some(record.output),
            run,
            |stderr| {
                self.source
                    .forget(self.nix, self.root, self.workspace, stderr)
            },
        )?;
        if !output.status.success() {
            if missing_flake_attribute(&output.stderr) {
                return Ok(None);
            }
            return Err(failure(record.operation, &output, old));
        }
        let value = parse_record(&output.stdout, record.field)?;
        if let Some(drv) = self.source.keep(self.nix, record.output, &output.stdout)
            && !old
        {
            let args = bloomery_nix::record_args(self.catalog_target(), system);
            self.remember(&args, &drv, canceled);
        }
        Ok(Some((value, old)))
    }

    pub fn catalog_key(&self, system: &str, canceled: impl Fn() -> bool) -> Option<u64> {
        self.record_key(
            &bloomery_nix::record_args(self.catalog_target(), system),
            canceled,
        )
    }

    /// An opaque scheduling hint. Collisions only serialize unrelated requests.
    pub fn record_key(&self, args: &[OsString], canceled: impl Fn() -> bool) -> Option<u64> {
        let slot = self.slot(args, false, &canceled)?;
        let mut hash = DefaultHasher::new();
        slot.hash(&mut hash);
        Some(hash.finish())
    }

    pub fn cached_catalog(&self, system: &str, canceled: impl Fn() -> bool) -> Option<Value> {
        let args = bloomery_nix::record_args(self.catalog_target(), system);
        let output = self.cached(&args, canceled)?;
        let record = parse_record(&output.stdout, CATALOG_RECORD.field).ok()?;
        self.source
            .keep(self.nix, CATALOG_RECORD.output, &output.stdout);
        Some(record)
    }

    pub fn cached_plan(&self, args: &[OsString], canceled: impl Fn() -> bool) -> Option<Output> {
        let output = self.cached(args, canceled)?;
        self.source.keep(self.nix, "plan", &output.stdout)?;
        Some(output)
    }

    pub fn keep_plan(
        &self,
        args: &[OsString],
        allowed: bool,
        shown: &[u8],
        canceled: impl Fn() -> bool,
    ) {
        let label = if allowed { "exempt-plan" } else { "plan" };
        if let Some(drv) = self.source.keep(self.nix, label, shown)
            && !allowed
        {
            self.remember(args, &drv, canceled);
        }
    }

    fn remember(&self, args: &[OsString], drv: &str, canceled: impl Fn() -> bool) -> Option<()> {
        let (path, key) = self.slot(args, false, &canceled)?;
        let bytes = serde_json::to_vec(&(key, drv)).ok()?;
        metadata::save_checked(&path, &bytes, MAX_ENTRY)
    }

    fn cached(&self, args: &[OsString], canceled: impl Fn() -> bool) -> Option<Output> {
        let (path, key) = self.slot(args, true, &canceled)?;
        let bytes = metadata::read_checked(&path, MAX_ENTRY)?;
        let (saved, drv): (String, String) = serde_json::from_slice(&bytes).ok()?;
        if key != saved || !bloomery_nix::valid_derivation_path(&drv) || !Path::new(&drv).is_file()
        {
            return None;
        }
        self.query(&["derivation", "show", &drv], &canceled)
    }

    fn slot(
        &self,
        args: &[OsString],
        existing: bool,
        canceled: &dyn Fn() -> bool,
    ) -> Option<(PathBuf, String)> {
        if !self.coordinated
            || self.workspace
            || canceled()
            || crate::has_flake_config(self.root).ok()?
        {
            return None;
        }
        let attribute = args.last()?.to_str()?.strip_prefix(".#")?;
        if !attribute.starts_with("bloomeryStrictCatalog.")
            && !attribute.starts_with("bloomeryStrictPlan.")
        {
            return None;
        }
        self.source
            .record_slot(self.nix, self.root, attribute, existing, |locked| {
                let output = self.query(
                    &[
                        "flake",
                        "metadata",
                        "--json",
                        "--no-write-lock-file",
                        "--no-update-lock-file",
                        locked,
                    ],
                    canceled,
                )?;
                let metadata: Value = serde_json::from_slice(&output.stdout).ok()?;
                let id = metadata["fingerprint"].as_str()?;
                (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_owned())
            })
    }

    fn query(&self, args: &[&str], canceled: &dyn Fn() -> bool) -> Option<Output> {
        let mut cmd = Command::new(self.nix);
        guard(cmd.current_dir(self.root).args(args), false);
        let result = bloomery_nix::cancellable_output(&mut cmd, canceled).ok()?;
        (result.status.success() && !canceled()).then_some(result)
    }
}
