//! Command-scoped Rust source ingestion shared by the scanners and health pass.

use crate::facts::{AnalysisPlan, Facts};
use proc_macro2::TokenStream;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

/// An ad hoc session owns syntax. A planned check shares derived facts
/// and uses one short-lived local session per file.
///
/// The cache includes failures. A second consumer therefore sees the same
/// source result and cannot trigger another read or parser invocation.
#[derive(Default)]
pub struct AnalysisSession {
    pub(crate) modules: crate::module_tree::ModuleIndex,
    files: RefCell<HashMap<PathBuf, Result<Rc<ParsedRustFile>, String>>>,
    parsed_files: Arc<AtomicUsize>,
    workers: RustWorkers,
}

/// Parser values never cross threads. Planned checks drop this file as
/// soon as all selected projections have been extracted.
pub struct ParsedRustFile {
    pub path: PathBuf,
    pub source: Arc<str>,
    pub tokens: TokenStream,
    pub syntax: syn::File,
}

impl AnalysisSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Called by the unique owner of a planned projection after its final query.
    pub fn release<T: 'static>(&self) {
        if let Some(cache) = &self.workers.facts {
            cache.plan.release::<T>();
        }
    }

    pub fn parse_count(&self) -> usize {
        self.parsed_files.load(Ordering::Relaxed)
    }

    /// Share the exact bytes seen by the syntax scanner with report digests.
    pub fn source_text(&self, path: &Path) -> Result<Arc<str>, String> {
        self.source_job(path).finish()
    }

    /// Submit work ahead of the consumer without retaining a whole workspace
    /// of pending replies. A serial session stays lazy.
    pub fn prefetch<T>(&self, mut requests: impl Iterator<Item = T>) -> impl Iterator<Item = T> {
        let width = self
            .workers
            .pool
            .as_ref()
            .map_or(1, |pool| pool.queues.len() * 4);
        let mut queue = std::collections::VecDeque::with_capacity(width);
        std::iter::from_fn(move || {
            queue.extend(requests.by_ref().take(width - queue.len()));
            queue.pop_front()
        })
    }

    pub fn source_texts(
        &self,
        root: &Path,
        paths: impl IntoIterator<Item = String>,
    ) -> impl Iterator<Item = (String, Result<Arc<str>, String>)> {
        let requests = paths.into_iter().map(move |path| {
            let job = self.source_job(&root.join(&path));
            (path, job)
        });
        self.prefetch(requests)
            .map(|(path, job)| (path, job.finish()))
    }

    fn source_job(&self, path: &Path) -> Projection<Arc<str>> {
        self.derive(path, |_, file| file.source.clone(), Arc::clone)
    }

    pub(crate) fn for_file(owner: &Self) -> Self {
        Self {
            parsed_files: owner.parsed_files.clone(),
            ..Self::default()
        }
    }

    pub(crate) fn read(&self, canonical: &Path) -> Result<Rc<ParsedRustFile>, String> {
        self.shared_source(canonical, || Self::read_text(canonical))
    }

    pub(crate) fn read_text(path: &Path) -> Result<Arc<str>, String> {
        fs::read_to_string(path)
            .map(Into::into)
            .map_err(|error| format!("Unable to read Rust source: {error}"))
    }

    pub fn rust_source_file(
        &self,
        path: &Path,
        read: impl FnOnce() -> Result<String, String>,
    ) -> Result<Rc<ParsedRustFile>, String> {
        self.shared_source(path, || read().map(Into::into))
    }

    pub(crate) fn shared_source(
        &self,
        path: &Path,
        read: impl FnOnce() -> Result<Arc<str>, String>,
    ) -> Result<Rc<ParsedRustFile>, String> {
        let mut files = self.files.borrow_mut();
        if let Some(cached) = files.get(path) {
            return cached.clone();
        }
        let parsed = (|| {
            let source = read()?;
            self.parsed_files.fetch_add(1, Ordering::Relaxed);
            let tokens = TokenStream::from_str(&source)
                .map_err(|error| format!("Unable to tokenize Rust source: {error}"))?;
            let syntax = syn::parse2(tokens.clone())
                .map_err(|error| format!("Unable to parse Rust source: {error}"))?;
            Ok(Rc::new(ParsedRustFile {
                path: path.to_path_buf(),
                source,
                tokens,
                syntax,
            }))
        })();
        files.insert(path.to_path_buf(), parsed.clone());
        parsed
    }
}

// Token streams and syntax are thread-local. Assign each canonical path to a
// single owner and send only projections back to the requesting check.
type Work = Box<dyn FnOnce(&AnalysisSession) + Send>;

#[derive(Clone, Default)]
pub struct RustWorkers {
    pool: Option<Arc<Pool>>,
    facts: Option<Arc<Facts>>,
}

#[derive(Default)]
struct Pool {
    parsed_files: Arc<AtomicUsize>,
    queues: Vec<mpsc::Sender<Work>>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.queues.clear();
        for worker in self.threads.drain(..) {
            let _ = worker.join();
        }
    }
}

impl RustWorkers {
    /// Leave room for planning, evaluation, and independent static checks.
    pub fn reserve(jobs: usize) -> (usize, Self) {
        let mut pool = Pool::default();
        // A lone owner would serialize all of the concurrent projections.
        if jobs < 8 {
            return (jobs, Self::default());
        }
        for _ in 0..jobs.saturating_sub(6).min(6) {
            let (tx, rx) = mpsc::channel::<Work>();
            let parsed_files = pool.parsed_files.clone();
            let Ok(worker) = thread::Builder::new().spawn(move || {
                let local = AnalysisSession {
                    parsed_files,
                    ..Default::default()
                };
                for task in rx {
                    task(&local);
                }
            }) else {
                break;
            };
            pool.threads.push(worker);
            pool.queues.push(tx);
        }
        if pool.queues.len() < 2 {
            (jobs, Self::default())
        } else {
            (
                jobs - pool.queues.len(),
                Self {
                    pool: Some(Arc::new(pool)),
                    facts: None,
                },
            )
        }
    }

    pub fn planned(jobs: usize, plan: AnalysisPlan) -> (usize, Self) {
        if plan.is_empty() {
            return (jobs, Self::default());
        }
        let (jobs, mut workers) = Self::reserve(jobs);
        workers.facts = Some(Arc::new(Facts::new(plan)));
        (jobs, workers)
    }

    pub fn session(&self) -> AnalysisSession {
        AnalysisSession {
            parsed_files: self
                .pool
                .as_ref()
                .map(|pool| pool.parsed_files.clone())
                .or_else(|| self.facts.as_ref().map(|facts| facts.parsed.clone()))
                .unwrap_or_default(),
            workers: self.clone(),
            ..Default::default()
        }
    }
}

pub enum Projection<T> {
    Ready(Result<T, String>),
    Pending(mpsc::Receiver<Result<T, String>>),
}

impl<T> Projection<T> {
    pub fn finish(self) -> Result<T, String> {
        match self {
            Self::Ready(result) => result,
            Self::Pending(rx) => rx.recv().map_err(|_| "Rust analysis worker exited")?,
        }
    }
}

impl AnalysisSession {
    pub fn project<T: Send + 'static>(
        &self,
        path: &Path,
        project: impl FnOnce(&ParsedRustFile) -> T + Send + 'static,
    ) -> Projection<T> {
        self.project_with_owner(path, move |_, file| project(file))
    }

    pub(crate) fn project_with_owner<T: Send + 'static>(
        &self,
        path: &Path,
        project: impl FnOnce(&Self, &ParsedRustFile) -> T + Send + 'static,
    ) -> Projection<T> {
        self.dispatch(path, move |local, path| {
            local.read(path).map(|file| project(local, &file))
        })
    }

    /// Direct scanner users may submit arbitrary projections. Check commands
    /// supply a plan so that even inline workers can share only owned facts.
    pub fn derive<F: Send + Sync + 'static, T: Send + 'static>(
        &self,
        path: &Path,
        extract: impl FnOnce(&Self, &ParsedRustFile) -> F + Send + 'static,
        project: impl FnOnce(&F) -> T + Send + 'static,
    ) -> Projection<T> {
        if let Some(cache) = self.workers.facts.clone() {
            self.dispatch(path, move |owner, path| cache.get(owner, path, project))
        } else {
            self.project_with_owner(path, move |owner, file| project(&extract(owner, file)))
        }
    }

    fn dispatch<T: Send + 'static>(
        &self,
        path: &Path,
        run: impl FnOnce(&Self, &Path) -> Result<T, String> + Send + 'static,
    ) -> Projection<T> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let path = match fs::canonicalize(path) {
            Ok(path) => path,
            Err(error) => {
                return Projection::Ready(Err(format!("Unable to resolve Rust source: {error}")));
            }
        };
        let Some(pool) = &self.workers.pool else {
            return Projection::Ready(run(self, &path));
        };
        let mut hash = DefaultHasher::new();
        path.hash(&mut hash);
        let owner = hash.finish() as usize % pool.queues.len();
        let (tx, rx) = mpsc::channel();
        let _ = pool.queues[owner].send(Box::new(move |local| {
            let _ = tx.send(run(local, &path));
        }));
        Projection::Pending(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-008"))]
    fn joining_the_last_consumer_releases_all_parsed_files() {
        let (_, workers) = RustWorkers::reserve(8);
        let session = workers.session();
        let path = std::env::temp_dir().join(format!("last-consumer-{}.rs", std::process::id()));
        fs::write(&path, "fn demo() {}").unwrap();
        let text = Arc::downgrade(&session.source_text(&path).unwrap());
        drop(workers);
        assert!(text.upgrade().is_some());
        drop(session);
        assert!(text.upgrade().is_none());
        fs::remove_file(path).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-006"))]
    fn canonical_aliases_share_syntax_and_errors_only_for_this_command() {
        let root = std::env::temp_dir().join(format!("file-owners-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let source = root.join("source.rs");
        let alias = root.join("alias.rs");
        let broken = root.join("broken.rs");
        symlink(&source, &alias).unwrap();
        fs::write(&source, "fn initial() {}").unwrap();
        fs::write(&broken, "fn incomplete(").unwrap();
        let (_, workers) = RustWorkers::reserve(10);
        let first = workers.session();
        let second = workers.session();
        let project = |file: &ParsedRustFile| (thread::current().id(), file.source.clone());
        let a = first.project(&source, project);
        let b = second.project(&alias, project);
        let result = a.finish().unwrap();
        assert_ne!(result.0, thread::current().id());
        let alias_result = b.finish().unwrap();
        assert!(Arc::ptr_eq(&result.1, &alias_result.1));
        assert_eq!(result, alias_result);
        let error = first.project(&broken, project).finish().unwrap_err();
        fs::write(&source, "fn updated() {}").unwrap();
        fs::write(&broken, "").unwrap();
        assert_eq!(result, second.project(&source, project).finish().unwrap());
        assert_eq!(
            error,
            second.project(&broken, project).finish().unwrap_err()
        );
        assert_eq!(first.parse_count(), 2);
        assert_eq!(second.parse_count(), 2);
        let fresh = AnalysisSession::new();
        assert_eq!(
            fresh.source_text(&alias).unwrap().as_ref(),
            "fn updated() {}"
        );
        assert!(fresh.project(&broken, project).finish().is_ok());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-007"))]
    fn workers_respect_available_slots() {
        for (jobs, remaining) in [(1, 1), (6, 6), (7, 7), (8, 6), (9, 6), (32, 26)] {
            let (available, group) = RustWorkers::reserve(jobs);
            assert_eq!(available, remaining);
            assert_eq!(
                group.pool.as_ref().map_or(0, |pool| pool.threads.len()),
                jobs - remaining
            );
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-009"))]
    fn source_requests_have_bounded_ordered_lookahead() {
        let root = std::env::temp_dir().join(format!("read-ahead-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for i in 0..3 {
            fs::write(root.join(i.to_string()), format!("fn f{i}() {{}}")).unwrap();
        }
        for (jobs, limit) in [(1, 1), (8, 8), (10, 16)] {
            let session = RustWorkers::reserve(jobs).1.session();
            let submitted = std::cell::Cell::new(0);
            let paths = (0..41).map(|i| {
                submitted.set(submitted.get() + 1);
                (i % 3).to_string()
            });
            let sources = session.source_texts(&root, paths);
            for (i, (path, text)) in sources.enumerate() {
                assert_eq!(submitted.get(), (i + limit).min(41));
                assert_eq!(path, (i % 3).to_string());
                assert_eq!(&*text.unwrap(), format!("fn f{}() {{}}", i % 3));
            }
            assert_eq!(submitted.get(), 41);
            assert_eq!(session.parse_count(), 3);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
