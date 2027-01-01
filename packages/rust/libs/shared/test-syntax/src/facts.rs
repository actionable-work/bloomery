//! A check knows all selected analyses before any of its tasks run. Compute
//! those projections together, including ones that will be queried later.
use crate::analysis::{AnalysisSession, ParsedRustFile};
use bloomery_analysis_cache::{Cache, Column as StoredColumn, Entry};
use serde::{Serialize, de::DeserializeOwned};
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

type Value = Arc<dyn Any + Send + Sync>;
type Extract = Box<dyn Fn(&mut Input) -> Result<Value, String> + Send + Sync>;

// Every projection sees exactly the bytes used for the cache lookup. The
// first miss builds syntax in a file-local session shared by later misses.
struct Input<'a> {
    path: &'a Path,
    source: Arc<str>,
    local: AnalysisSession,
    stored: Option<Entry>,
}

impl Input<'_> {
    fn parse(&self) -> Result<std::rc::Rc<ParsedRustFile>, String> {
        self.local
            .shared_source(self.path, || Ok(self.source.clone()))
    }
}

/// A column belongs to one analysis. Its consumer can release the entire
/// column while other consumers are still discovering files.
struct Column {
    extract: Extract,
    values: Mutex<Option<HashMap<usize, Value>>>,
}

impl Column {
    fn extract(&self, index: usize, input: &mut Input) -> Result<(), String> {
        if self.values.lock().unwrap().is_none() {
            return Ok(());
        }
        let value = (self.extract)(input)?;
        // The last consumer may have finished while extraction ran.
        if let Some(values) = self.values.lock().unwrap().as_mut() {
            values.insert(index, value);
        }
        Ok(())
    }
}

/// Each analysis registers a distinct result type. This keeps the syntax
/// crate independent of downstream checks and their policy types.
#[derive(Default)]
pub struct AnalysisPlan {
    columns: HashMap<TypeId, Column>,
    cache: Option<Cache>,
}

impl AnalysisPlan {
    /// Enable cross-command reuse only for a registered daemon client
    /// with an owner-only runtime directory.
    pub fn coordinated(root: &Path, runtime: Option<(PathBuf, u32)>) -> Self {
        Self {
            cache: runtime.and_then(|(path, uid)| Cache::open(&path, uid, root)),
            ..Self::default()
        }
    }

    /// The health digest uses live source bytes even on a fully warm lookup.
    pub fn register_source(&mut self) {
        self.add::<Arc<str>>(Box::new(|input| Ok(Arc::new(input.source.clone()))));
    }

    pub fn cacheable<T: Serialize + DeserializeOwned + Send + Sync + 'static>(
        &mut self,
        policy: impl Serialize,
        extract: impl Fn(&AnalysisSession, &ParsedRustFile) -> T + Send + Sync + 'static,
    ) {
        let Some(key) = self
            .cache
            .as_ref()
            .and_then(|_| StoredColumn::new::<T>(policy))
        else {
            return self.register(extract);
        };
        self.add::<T>(Box::new(move |input| {
            if let Some(value) = input.stored.as_ref().and_then(|entry| entry.get::<T>(&key)) {
                return Ok(Arc::new(value));
            }
            let file = input.parse()?;
            let value = extract(&input.local, &file);
            if let Some(entry) = &mut input.stored {
                entry.insert(&key, &value);
            }
            Ok(Arc::new(value))
        }));
    }

    pub fn register<T: Send + Sync + 'static>(
        &mut self,
        extract: impl Fn(&AnalysisSession, &ParsedRustFile) -> T + Send + Sync + 'static,
    ) {
        self.add::<T>(Box::new(move |input| {
            let file = input.parse()?;
            Ok(Arc::new(extract(&input.local, &file)))
        }));
    }

    fn add<T: 'static>(&mut self, extract: Extract) {
        let column = Column {
            extract,
            values: Mutex::new(Some(HashMap::new())),
        };
        assert!(
            self.columns.insert(TypeId::of::<T>(), column).is_none(),
            "duplicate Rust analysis"
        );
    }

    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    pub(crate) fn release<T: 'static>(&self) {
        if let Some(column) = self.columns.get(&TypeId::of::<T>()) {
            let retired = column.values.lock().unwrap().take();
            drop(retired);
        }
    }
}

struct Slot {
    index: usize,
    ready: OnceLock<Result<(), String>>,
}

#[derive(Default)]
pub(crate) struct Facts {
    pub parsed: Arc<std::sync::atomic::AtomicUsize>,
    pub plan: AnalysisPlan,
    files: Mutex<HashMap<PathBuf, Arc<Slot>>>,
}

impl Facts {
    pub fn new(plan: AnalysisPlan) -> Self {
        Self {
            plan,
            ..Default::default()
        }
    }

    fn slot(&self, path: &Path) -> Arc<Slot> {
        let mut files = self.files.lock().unwrap();
        let index = files.len();
        files
            .entry(path.to_owned())
            .or_insert_with(|| {
                Arc::new(Slot {
                    index,
                    ready: OnceLock::new(),
                })
            })
            .clone()
    }

    pub fn get<F: 'static, T>(
        &self,
        session: &AnalysisSession,
        path: &Path,
        project: impl FnOnce(&F) -> T,
    ) -> Result<T, String> {
        // Never hold the index lock during I/O, parsing or another task's wait.
        let slot = self.slot(path);
        slot.ready
            .get_or_init(|| {
                let source = AnalysisSession::read_text(path)?;
                let stored = self
                    .plan
                    .cache
                    .as_ref()
                    .and_then(|cache| cache.entry(path, &source));
                let mut input = Input {
                    local: AnalysisSession::for_file(session),
                    source,
                    stored,
                    path,
                };
                for column in self.plan.columns.values() {
                    column.extract(slot.index, &mut input)?;
                }
                if let Some(entry) = input.stored {
                    drop(input.local);
                    entry.publish();
                }
                Ok(())
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let value = self
            .plan
            .columns
            .get(&TypeId::of::<F>())
            .and_then(|column| {
                column
                    .values
                    .lock()
                    .unwrap()
                    .as_ref()?
                    .get(&slot.index)
                    .cloned()
            });
        value
            .as_ref()
            .and_then(|v| v.downcast_ref::<F>())
            .map(project)
            .ok_or_else(|| format!("Unavailable Rust analysis {}", std::any::type_name::<F>()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RustWorkers;
    use std::{fs, thread};

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-013"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-014"))]
    fn concurrent_scans_reuse_facts_and_release_each_parse_before_replying() {
        let root = std::env::temp_dir().join(format!("facts-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for i in 0..64 {
            fs::write(root.join(i.to_string()), format!("fn example{i}() {{}}")).unwrap();
        }
        fs::write(root.join("broken"), "fn unfinished(").unwrap();
        std::os::unix::fs::symlink(root.join("0"), root.join("alias")).unwrap();
        for jobs in [1, 4, 8, 16] {
            let mut plan = AnalysisPlan::default();
            // Every parsed file owns its source. A weak reference detects
            // retention without adding any ownership to the cached result.
            plan.register(|_, file| Arc::downgrade(&file.source));
            plan.register(|_, file| file.syntax.items.len());
            let (_, workers) = RustWorkers::planned(jobs, plan);
            thread::scope(|scope| {
                for _ in 0..jobs.min(4) {
                    scope.spawn(|| {
                        let session = workers.session();
                        for i in 0..64 {
                            let path = root.join(i.to_string());
                            let result = session.derive(
                                &path,
                                |_, file| Arc::downgrade(&file.source),
                                Clone::clone,
                            );
                            assert!(result.finish().unwrap().upgrade().is_none());
                        }
                        let count = |path: &Path| {
                            session
                                .derive(path, |_, file| file.syntax.items.len(), |n| *n)
                                .finish()
                        };
                        assert_eq!(count(&root.join("alias")), Ok(1));
                        assert!(count(&root.join("broken")).is_err());
                    });
                }
            });
            assert_eq!(workers.session().parse_count(), 65);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-016"))]
    fn finished_consumer_drops_its_results_and_skips_later_files() {
        let root = std::env::temp_dir().join(format!("release-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for name in ["a", "b"] {
            fs::write(root.join(name), "fn demo() {}").unwrap();
        }
        let mut plan = AnalysisPlan::default();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = calls.clone();
        plan.register(move |_, file| {
            observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            file.source.clone()
        });
        plan.register(|_, file| file.syntax.items.len());
        let session = RustWorkers::planned(8, plan).1.session();
        let first = Arc::downgrade(&session.source_text(&root.join("a")).unwrap());
        assert!(first.upgrade().is_some());
        session.release::<Arc<str>>();
        assert!(first.upgrade().is_none());
        for name in ["a", "b"] {
            let count = session.derive(&root.join(name), |_, file| file.syntax.items.len(), |n| *n);
            assert_eq!(count.finish(), Ok(1));
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        fs::remove_dir_all(root).unwrap();
    }

    fn runtime(label: &str) -> (PathBuf, u32) {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        let root = std::env::temp_dir().join(format!("rust-facts-{label}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let uid = root.metadata().unwrap().uid();
        (root, uid)
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-017"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-019"))]
    fn cross_command_hits_skip_parsing_and_recompute_only_missing_or_changed_columns() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (root, uid) = runtime("partial");
        let path = root.join("lib.rs");
        fs::write(&path, "fn one() {}").unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let run = |policy, extra: bool, jobs| {
            let mut plan = AnalysisPlan::coordinated(&root, Some((root.clone(), uid)));
            let observed = calls.clone();
            plan.cacheable((), move |_, file| {
                observed.fetch_add(1, Ordering::Relaxed);
                file.syntax.items.len()
            });
            plan.register_source();
            if extra {
                plan.cacheable(policy, move |_, file| file.source.contains("two") == policy);
            }
            let session = RustWorkers::planned(jobs, plan).1.session();
            let text = session.source_text(&path).unwrap();
            assert_eq!(&*text, fs::read_to_string(&path).unwrap());
            assert_eq!(session.derive(&path, |_, _| 0usize, |n| *n).finish(), Ok(1));
            if extra {
                assert_eq!(
                    session.derive(&path, |_, _| false, |v| *v).finish(),
                    Ok(text.contains("two") == policy)
                );
            }
            session.parse_count()
        };
        assert_eq!(run(false, false, 1), 1);
        assert_eq!(run(false, true, 8), 1);
        assert_eq!(run(false, true, 1), 0);
        assert_eq!(run(true, true, 4), 1);
        assert_eq!(run(false, false, 8), 0);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        fs::write(&path, "fn two() {}").unwrap();
        assert_eq!(run(true, true, 4), 1);
        assert_eq!(run(true, true, 8), 0);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-020"))]
    fn concurrent_commands_share_the_cold_parse() {
        let (root, uid) = runtime("together");
        let path = root.join("lib.rs");
        fs::write(&path, "pub fn example() {}").unwrap();
        let start = std::sync::Barrier::new(2);
        let run = || {
            let mut plan = AnalysisPlan::coordinated(&root, Some((root.clone(), uid)));
            plan.cacheable((), |_, file| file.syntax.items.len());
            let session = RustWorkers::planned(1, plan).1.session();
            start.wait();
            assert_eq!(session.derive(&path, |_, _| 0usize, |n| *n).finish(), Ok(1));
            session.parse_count()
        };
        thread::scope(|scope| {
            let first = scope.spawn(run);
            let second = scope.spawn(run);
            assert_eq!(first.join().unwrap() + second.join().unwrap(), 1);
        });
        fs::remove_dir_all(root).unwrap();
    }
}
