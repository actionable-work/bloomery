//! Point flake reads at a snapshot of the workspace, and name the record
//! caches after the settings their entries depend on.
use super::{Locked, Snapshot, locked, prune_records};
use crate::{RecordCache, user_cache};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};

/// Shared by clones of one backend. The default reads workspaces in place.
#[derive(Clone, Default)]
pub struct Source(Option<Arc<Shared>>);

struct Shared {
    cache: PathBuf,
    state: Mutex<State>,
}

type Taken = Result<(Snapshot, Locked), String>;

#[derive(Default)]
struct State {
    referrers: BTreeMap<String, String>,
    flake_id: std::sync::OnceLock<Option<String>>,
    records: Option<Result<RecordCache, String>>,
    snapshot: Option<(PathBuf, Taken)>,
    notice: Option<String>,
}

impl Source {
    pub fn in_user_cache() -> Self {
        Self(user_cache().map(|cache| {
            Arc::new(Shared {
                cache,
                state: Mutex::default(),
            })
        }))
    }

    fn state(&self) -> Option<(&Path, MutexGuard<'_, State>)> {
        let shared = self.0.as_deref()?;
        let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        Some((&shared.cache, state))
    }

    /// Drop the evaluation cache that served a record Nix cannot recreate.
    pub fn forget(&self, nix: &OsStr, root: &Path, allowed: bool, stderr: &[u8]) -> bool {
        self.records(nix, root)
            .is_some_and(|records| records.forget(allowed, stderr))
    }

    /// Keep this workspace's latest record, and with it every check derivation
    /// it names, out of garbage collection.
    pub(super) fn keep(&self, nix: &OsStr, label: &str, shown: &[u8]) -> Option<String> {
        let (_, mut state) = self.state()?;
        let (snapshot, _) = state.snapshot.as_ref()?.1.as_ref().ok()?;
        let (derivation, inputs) = record_paths(shown)?;
        root(nix, snapshot, label, &derivation);
        for input in inputs {
            state.referrers.insert(input, derivation.clone());
        }
        Some(derivation)
    }

    /// One entry per workspace and strict record attribute, including its
    /// system. Ask Nix for the locked identity once per source snapshot.
    pub(super) fn record_slot(
        &self,
        nix: &OsStr,
        root: &Path,
        attribute: &str,
        existing: bool,
        identify: impl FnOnce(&str) -> Option<String>,
    ) -> Option<(PathBuf, String)> {
        let (cache, mut state) = self.state()?;
        let settings = records(&mut state, cache, nix, root).ok()?;
        if !settings.reusable {
            return None;
        }
        let locked = reference(&mut state, cache, nix, root)?;
        let (snapshot, _) = state.snapshot.as_ref()?.1.as_ref().ok()?;
        let workspace = super::fingerprint(snapshot.root.as_os_str().as_encoded_bytes());
        let target = super::fingerprint(attribute.as_bytes());
        let path = snapshot
            .generation
            .join(format!("record-v1-{workspace}-{target}"));
        if existing && !path.is_file() {
            return None;
        }
        let id = state.flake_id.get_or_init(|| identify(&locked)).as_ref()?;
        Some((path, format!("{}:{id}:{attribute}", settings.key())))
    }

    /// Record caches for this run, or `None` when settings cannot be read.
    pub fn records(&self, nix: &OsStr, root: &Path) -> Option<RecordCache> {
        let (cache, mut state) = self.state()?;
        records(&mut state, cache, nix, root).ok()
    }

    /// Replace `.#attribute` installables with ones locked to the snapshot.
    pub fn installables(&self, nix: &OsStr, root: &Path, args: &[OsString]) -> Vec<OsString> {
        let flake = |arg: &OsString| arg.as_encoded_bytes().starts_with(b".#");
        let Some((cache, mut state)) = self.state().filter(|_| args.iter().any(flake)) else {
            return args.to_vec();
        };
        let Some(reference) = reference(&mut state, cache, nix, root) else {
            return args.to_vec();
        };
        args.iter()
            .map(|arg| match arg.to_str().filter(|_| flake(arg)) {
                Some(installable) => format!("{reference}{}", &installable[1..]).into(),
                None => arg.clone(),
            })
            .collect()
    }

    /// Keep direct metadata with the snapshot, separately for each system
    /// and the settings used to read flake records.
    pub fn plan_cache(&self, system: &str) -> super::PlanCache {
        self.plan_scope(system).unwrap_or_default()
    }

    fn plan_scope(&self, system: &str) -> Option<super::PlanCache> {
        let (_, state) = self.state()?;
        let (snapshot, _) = state.snapshot.as_ref()?.1.as_ref().ok()?;
        let settings = state.records.as_ref()?.as_ref().ok()?.key();
        let workspace = super::fingerprint(snapshot.root.as_os_str().as_encoded_bytes());
        let target = super::fingerprint(system.as_bytes());
        Some(super::PlanCache {
            path: Some(
                snapshot
                    .generation
                    .join(format!("metadata-v1-{workspace}-{settings}-{target}")),
            ),
            referrers: state.referrers.clone(),
        })
    }

    /// Read the workspace again at the next evaluation.
    pub fn invalidate(&self) {
        if let Some((_, mut state)) = self.state() {
            state.snapshot = None;
            state.referrers.clear();
        }
    }

    /// Why the snapshot evaluation used no longer describes the workspace,
    /// apart from the `ignored` paths the run writes itself. `None` also when
    /// evaluation read the workspace in place.
    pub fn edited(&self, ignored: &[&str]) -> Option<String> {
        let (_, state) = self.state()?;
        let (_, snapshot) = state.snapshot.as_ref()?;
        let paths = match snapshot.as_ref().ok()?.0.changed() {
            Ok(mut paths) => {
                paths.retain(|path| !ignored.iter().any(|end| path.ends_with(end)));
                paths
            }
            Err(error) => vec![error],
        };
        let shown = paths.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        (!paths.is_empty()).then(|| {
            format!(
                "The workspace changed during the check ({shown}), so Nix checks judged earlier content. Run the check again."
            )
        })
    }

    pub fn notice(&self) -> Option<String> {
        self.state()?.1.notice.clone()
    }
}

/// Point a garbage collection root at `target`. A store path installable
/// builds nothing, and without the root Nix only produces the path again.
fn root(nix: &OsStr, snapshot: &Snapshot, label: &str, target: &str) {
    let Some(link) = snapshot.root_link(label) else {
        return;
    };
    if std::fs::read_link(&link).is_ok_and(|at| at == Path::new(target)) {
        return;
    }
    let _ = Command::new(nix)
        .arg("build")
        .arg("--out-link")
        .arg(link)
        .arg(target)
        .output();
}

fn record_paths(shown: &[u8]) -> Option<(String, Vec<String>)> {
    let value: serde_json::Value = serde_json::from_slice(shown).ok()?;
    let derivations = value.get("derivations").unwrap_or(&value).as_object()?;
    let (name, record) = derivations.iter().next()?;
    let inputs = record["inputs"]["srcs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str())
        .map(bloomery_nix::full_store_path)
        .filter(|path| bloomery_nix::valid_derivation_path(path) && Path::new(path).is_file())
        .collect();
    Some((bloomery_nix::full_store_path(name), inputs))
}

fn records(
    state: &mut State,
    cache: &Path,
    nix: &OsStr,
    root: &Path,
) -> Result<RecordCache, String> {
    state
        .records
        .get_or_insert_with(|| {
            let (key, reusable) = settings_key(nix, root)?;
            let mut records = RecordCache::new(cache, key);
            records.reusable = reusable;
            for directory in records.directories() {
                prune_records(&directory, records.key());
            }
            Ok(records)
        })
        .clone()
}

fn reference(state: &mut State, cache: &Path, nix: &OsStr, root: &Path) -> Option<String> {
    if state.snapshot.as_ref().is_none_or(|(at, _)| at != root) {
        // Without the settings, a cached record could outlive them.
        let taken = records(state, cache, nix, root).and_then(|_| locked(cache, nix, root));
        if let Ok((snapshot, locked)) = &taken
            && let Some(path) = &locked.store_path
        {
            self::root(nix, snapshot, "source", path);
        }
        if let Err(reason) = &taken {
            state.notice = Some(format!(
                "Evaluating the workspace in place, without a source snapshot: {reason}."
            ));
        }
        state.flake_id.take();
        state.snapshot = Some((root.to_owned(), taken));
    }
    let (_, snapshot) = state.snapshot.as_ref()?;
    snapshot.as_ref().ok().map(|(_, l)| l.reference.clone())
}

/// Nix settings the evaluator reads. The evaluation cache ignores them all.
const EVALUATOR: [&str; 20] = [
    "abort-on-warn",
    "allow-import-from-derivation",
    "allow-unsafe-native-code-during-evaluation",
    "allowed-uris",
    "eval-system",
    "experimental-features",
    "extra-platforms",
    "ignore-try",
    "lazy-trees",
    "max-call-depth",
    "nix-path",
    "plugin-files",
    "pure-eval",
    "restrict-eval",
    "store",
    "system",
    "system-features",
    "traditional-nix",
    "allow-symlinked-store",
    "lint-url-literals",
];

fn output(nix: &OsStr, root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new(nix)
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| format!("cannot run Nix: {error}"))?;
    if !output.status.success() {
        return Err(format!("`nix {}` failed", args.join(" ")));
    }
    Ok(output.stdout)
}

/// A name for the Nix version and evaluator settings in effect.
fn settings_key(nix: &OsStr, root: &Path) -> Result<(String, bool), String> {
    let mut facts = output(nix, root, &["--version"])?;
    let shown = output(nix, root, &["config", "show", "--json"])?;
    let settings: serde_json::Value = serde_json::from_slice(&shown)
        .map_err(|error| format!("`nix config show` returned invalid JSON: {error}"))?;
    for name in EVALUATOR {
        let value = &settings[name]["value"];
        facts.extend_from_slice(format!("{name}={value}\n").as_bytes());
    }
    if let Some(store) = std::env::var_os("NIX_STORE_DIR") {
        facts.extend_from_slice(store.as_encoded_bytes());
    }
    let reusable = settings["pure-eval"]["value"] == true
        && settings["eval-cache"]["value"] == true
        && settings["plugin-files"]["value"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && settings["allow-unsafe-native-code-during-evaluation"]["value"] == false;
    Ok((super::fingerprint(&facts), reusable))
}
