//! Parses Nix internal-json build logs into Bloomery derivation progress.

use bloomery_check_progress::{DerivationEvent, ProgressEvent, ProgressSink, TestTiming};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

const BUILD_ACTIVITY: u64 = 105;
const SUBSTITUTE_ACTIVITY: u64 = 108;
const COPY_PATH_ACTIVITY: u64 = 100;
const BUILD_LOG_LINE: u64 = 101;
const MAX_TEST_BYTES: usize = 64 * 1024;
const BUILD_RESULT: u64 = 110;
/// Nix 3.25 reports the same result as the `nix.build.result` payload of a
/// tracing record of this type, which also carries other events.
const TRACE_RESULT: u64 = 10114;
const BUILD_RESULT_KEY: &str = "nix.build.result";
/// A build held back because no build user is free.
const BUILD_WAITING_ACTIVITY: u64 = 111;
static NEXT_SOURCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
const MAX_RECORD_BYTES: usize = 1 << 20;

/// Structured activity kinds that carry no derivation realization work. A
/// `start` record whose kind is absent from both this list and the recognized
/// work kinds makes collection unsupported instead of proving zero work.
// Type 10113 wraps tracing spans (including BuildInstallables and
// QueryMissing). The corresponding work still has its own activity records.
const IGNORED_ACTIVITY_TYPES: &[u64] =
    &[0, 101, 102, 103, 104, 106, 107, 109, 110, 111, 112, 10113];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AssignedWork {
    Build,
    Substitute,
}

/// One structured activity frame extracted from Nix's `internal-json` log
/// format. Only the fields used for metric normalization are retained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NixRecord {
    pub(crate) action: String,
    pub(crate) id: Option<u64>,
    pub(crate) parent: Option<u64>,
    pub(crate) kind: Option<u64>,
    pub(crate) fields: Vec<Value>,
    pub(crate) payload: Option<Value>,
}

impl NixRecord {
    fn first_string(&self) -> Option<&str> {
        self.fields.first().and_then(Value::as_str)
    }
}

/// Incremental newline-framed parser for `@nix {...}` records. It tolerates
/// split frames, malformed JSON, unknown records, and oversized garbage.
#[derive(Debug, Default)]
pub(crate) struct InternalJsonParser {
    buffer: Vec<u8>,
}

impl InternalJsonParser {
    /// Feed bytes and collect complete records. Returns `true` when a non-empty
    /// line could not be parsed, which leaves metric availability incomplete.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<NixRecord>) -> bool {
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() > MAX_RECORD_BYTES && !self.buffer.contains(&b'\n') {
            self.buffer.clear();
            return true;
        }
        let mut malformed = false;
        let mut start = 0;
        while let Some(offset) = self.buffer[start..].iter().position(|byte| *byte == b'\n') {
            let end = start + offset;
            let line = self.buffer[start..end].to_vec();
            start = end + 1;
            match parse_record(&line) {
                Some(record) => out.push(record),
                None if !line.iter().all(u8::is_ascii_whitespace) => malformed = true,
                None => {}
            }
        }
        if start > 0 {
            self.buffer.drain(..start);
        }
        malformed
    }

    /// A final record without a newline terminator was never parsed; its
    /// absence from the record list must not be read as proven zero work.
    pub fn has_pending(&self) -> bool {
        !self.buffer.is_empty()
    }
}

fn parse_record(line: &[u8]) -> Option<NixRecord> {
    let line = std::str::from_utf8(line).ok()?;
    let payload = line.strip_prefix("@nix ")?;
    let value: Value = serde_json::from_str(payload).ok()?;
    let action = value.get("action")?.as_str()?.to_owned();
    let id = value.get("id").and_then(Value::as_u64);
    let kind = value.get("type").and_then(Value::as_u64);
    let fields = value
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let payload = value.get("payload").cloned();
    Some(NixRecord {
        action,
        id,
        parent: value.get("parent").and_then(Value::as_u64),
        kind,
        fields,
        payload,
    })
}

#[derive(Clone)]
pub struct NixProgressCollector {
    inner: Arc<Mutex<CollectorState>>,
}

struct CollectorState {
    starts: BTreeMap<String, (Option<u64>, std::time::Instant)>,
    sink: ProgressSink,
    parser: InternalJsonParser,
    output_to_drv: BTreeMap<String, String>,
    assigned: BTreeMap<String, AssignedWork>,
    /// Activity ID to canonical derivation path, so per-derivation completion
    /// results can be attributed without re-parsing prose.
    activity_work: BTreeMap<u64, String>,
    saw_activity: bool,
    /// Identifies this client in activity levels; clients add up.
    source: u64,
    waiting: BTreeSet<u64>,
    reported: (usize, usize),
    incomplete: bool,
    incomplete_reported: bool,
    defer_substitutions: bool,
    deferred_substitutions: Vec<NixRecord>,
}

impl NixProgressCollector {
    pub fn new(sink: ProgressSink) -> Self {
        Self {
            inner: Arc::new(Mutex::new(CollectorState {
                sink,
                starts: BTreeMap::new(),
                parser: InternalJsonParser::default(),
                output_to_drv: BTreeMap::new(),
                assigned: BTreeMap::new(),
                activity_work: BTreeMap::new(),
                saw_activity: false,
                source: NEXT_SOURCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                waiting: BTreeSet::new(),
                reported: (0, 0),
                incomplete: false,
                incomplete_reported: false,
                defer_substitutions: false,
                deferred_substitutions: Vec::new(),
            })),
        }
    }

    pub fn is_active(&self) -> bool {
        self.inner
            .lock()
            .map(|state| state.sink.collects_activity())
            .unwrap_or(false)
    }

    /// Register structured output-path to derivation-path metadata so
    /// substitution activities can be attributed to derivations. Failure to
    /// obtain metadata leaves substitution metrics unavailable without failing
    /// the check.
    pub fn set_output_metadata(&self, metadata: BTreeMap<String, String>) {
        if let Ok(mut state) = self.inner.lock() {
            state.output_to_drv.extend(metadata);
            state.defer_substitutions = false;
            let deferred = std::mem::take(&mut state.deferred_substitutions);
            for record in deferred {
                observe_start(&mut state, record);
            }
        }
    }

    pub fn defer_unmapped_substitutions(&self) {
        if let Ok(mut state) = self.inner.lock() {
            state.defer_substitutions = true;
        }
    }

    pub fn needs_output_metadata(&self) -> bool {
        self.inner
            .lock()
            .is_ok_and(|state| !state.deferred_substitutions.is_empty())
    }

    pub fn consume(&self, bytes: &[u8]) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        if !state.sink.collects_activity() {
            return;
        }
        let mut records = Vec::new();
        if state.parser.push(bytes, &mut records) {
            mark_incomplete(&mut state);
        }
        for record in records {
            match record.action.as_str() {
                "start" => observe_start(&mut state, record),
                "result" => observe_result(&mut state, record),
                // Stop records alone do not establish success, and message or
                // phase records carry no work information.
                "stop" => {
                    if let Some(id) = record.id {
                        state.waiting.remove(&id);
                    }
                    if let Some(id) = record.id
                        && let Some(drv) = state.activity_work.get(&id)
                        && matches!(state.starts.get(drv), Some((Some(build_id), _)) if *build_id == id)
                    {
                        let drv = drv.clone();
                        finish_build(&mut state, drv);
                    }
                }
                "msg" | "setPhase" => {}
                _ => mark_incomplete(&mut state),
            }
        }
        report_activity(&mut state);
    }

    pub fn finish_success(&self) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        finish(&mut state, Finish::Success);
    }

    pub fn finish_failure(&self) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        // A failed batch can end without closing a test build's activity.
        // Keep results already attributed to that build without inferring success.
        for (drv, (_, start)) in std::mem::take(&mut state.starts) {
            if state.sink.has_test_results(&drv) {
                state.sink.record_build(drv, start);
            }
        }
        finish(&mut state, Finish::Failure);
    }

    pub fn finish_canceled(&self) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        finish(&mut state, Finish::Canceled);
    }
}

fn observe_start(state: &mut CollectorState, record: NixRecord) {
    match record.kind {
        Some(BUILD_ACTIVITY) => {
            let Some(path) = record.first_string().map(str::to_owned) else {
                mark_incomplete(state);
                return;
            };
            if !path.ends_with(".drv") {
                mark_incomplete(state);
                return;
            }
            state.saw_activity = true;
            if let Some(id) = record.id {
                state.activity_work.insert(id, path.clone());
            }
            state
                .starts
                .insert(path.clone(), (record.id, std::time::Instant::now()));
            // A build for a derivation that was previously assigned to
            // substitution is a cache fallback.
            if state.assigned.get(&path) == Some(&AssignedWork::Substitute) {
                state
                    .sink
                    .work(DerivationEvent::SubstituteFallback { drv: path.clone() });
            }
            state.sink.forget_tests(&path);
            state.assigned.insert(path.clone(), AssignedWork::Build);
            state.sink.work(DerivationEvent::BuildStarted { drv: path });
        }
        Some(SUBSTITUTE_ACTIVITY) | Some(COPY_PATH_ACTIVITY) => {
            let Some(path) = record.first_string().map(str::to_owned) else {
                mark_incomplete(state);
                return;
            };
            let Some(drv) = state.output_to_drv.get(&path).cloned() else {
                if state.defer_substitutions {
                    state.deferred_substitutions.push(record);
                    return;
                }
                // Without structured metadata the substitution cannot be
                // attributed to a derivation; metrics stay unavailable.
                mark_incomplete(state);
                return;
            };
            // A substituted output was never built: what an earlier build of it
            // reported is partial. Copying a remote build back is not this.
            if record.kind == Some(SUBSTITUTE_ACTIVITY) {
                state.sink.forget_tests(&drv);
            }
            state.saw_activity = true;
            if let Some(id) = record.id {
                state.activity_work.insert(id, drv.clone());
            }
            if state.assigned.get(&drv) == Some(&AssignedWork::Build) {
                return;
            }
            state.assigned.insert(drv.clone(), AssignedWork::Substitute);
            state.sink.work(DerivationEvent::SubstituteStarted {
                drv,
                outstanding: 1,
            });
        }
        Some(BUILD_WAITING_ACTIVITY) => {
            if let Some(id) = record.id {
                state.waiting.insert(id);
            }
        }
        Some(kind) if IGNORED_ACTIVITY_TYPES.contains(&kind) => {}
        _ => mark_incomplete(state),
    }
}

fn finish_build(state: &mut CollectorState, drv: String) {
    if let Some((_, start)) = state.starts.remove(&drv) {
        state.sink.record_build(drv, start);
    }
}

/// Test timings a replayed build reported through its internal JSON log.
pub fn replay_timings(stderr: &[u8]) -> Result<Vec<TestTiming>, String> {
    let mut rows = Vec::new();
    for line in String::from_utf8_lossy(stderr).lines() {
        let Some(json) = line.strip_prefix("@nix ") else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<Value>(json) else {
            continue;
        };
        if event["type"] != 101 {
            continue;
        }
        let Some((tag, payload)) = event["fields"][0].as_str().and_then(|s| s.split_once(' '))
        else {
            continue;
        };
        if matches!(tag, "@bloomery-test" | "@bloomery-test-binary") {
            rows.push(
                parse_test(payload, tag.ends_with("-binary")).ok_or("malformed replay timing")?,
            );
        }
    }
    Ok(rows)
}

pub fn parse_test(payload: &str, binary: bool) -> Option<TestTiming> {
    let value: Value = serde_json::from_str(payload).ok()?;
    let field = |key: &str| {
        value
            .get(key)?
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let kind = field("kind")?;
    let (source, test, duration) = match kind.as_str() {
        "unit" | "integration" if binary => (field("binary")?, None, "wall_time_ms"),
        "unit" | "integration" => (field("binary")?, Some(field("test")?), "exec_time_ms"),
        "playwright" if !binary => (field("file")?, Some(field("title")?), "duration_ms"),
        "playwright-suite" => (
            field("suite")
                .or_else(|| field("file"))
                .or_else(|| field("title"))
                .unwrap_or_else(|| "Playwright".to_owned()),
            None,
            "duration_ms",
        ),
        _ => return None,
    };
    let duration_ms = value.get(duration)?.as_f64()?;
    if !duration_ms.is_finite() || duration_ms < 0.0 {
        return None;
    }
    let tags = if kind == "playwright" {
        value
            .get("tags")?
            .as_array()?
            .iter()
            .map(|tag| tag.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let status = match field("status") {
        Some(status) => status,
        None if kind == "playwright-suite" && value.get("status").is_none() => "unknown".into(),
        None => return None,
    };
    Some(TestTiming {
        plain_runner: value["plain_runner"] == true,
        cpu_time_ms: value.get("cpu_time_ms").and_then(Value::as_u64),
        kind,
        source,
        test,
        tags,
        status,
        duration_ms,
    })
}

fn observe_log_line(state: &CollectorState, record: &NixRecord) {
    let (Some(id), Some(line)) = (record.id, record.first_string()) else {
        return;
    };
    let Some(drv) = state.activity_work.get(&id) else {
        return;
    };
    if !matches!(state.starts.get(drv), Some((Some(active), _)) if *active == id) {
        return;
    }
    let (prefix, payload) = line.split_once(' ').unwrap_or((line, ""));
    let binary = match prefix {
        "@bloomery-test" => false,
        "@bloomery-test-binary" => true,
        _ => return,
    };
    let timing = if line.len() <= MAX_TEST_BYTES {
        parse_test(payload, binary)
    } else {
        None
    };
    state.sink.record_test(drv, timing);
}

fn observe_result(state: &mut CollectorState, record: NixRecord) {
    if record.kind == Some(BUILD_LOG_LINE) {
        observe_log_line(state, &record);
        return;
    }
    let payload = match record.kind {
        Some(BUILD_RESULT) => record.payload,
        // Other events of this type (such as HTTP answers) are not build results.
        Some(TRACE_RESULT) => match record
            .payload
            .as_ref()
            .and_then(|p| p.get(BUILD_RESULT_KEY))
        {
            Some(result) => Some(result.clone()),
            None => return,
        },
        _ => return,
    };
    let Some(payload) = payload else {
        mark_incomplete(state);
        return;
    };
    let success = payload.get("success").and_then(Value::as_bool);
    let status = payload.get("status").and_then(Value::as_str);
    let derivation = result_derivation(state, &payload, record.id);
    if let Some(drv) = &derivation {
        match status {
            Some("Substituted" | "AlreadyValid" | "ResolvesToAlreadyValid") => {
                state.starts.remove(drv);
            }
            _ => finish_build(state, drv.clone()),
        }
    }
    let (Some(true), Some(status)) = (success, status) else {
        // Failure evidence leaves unfinished work outstanding; it does not
        // establish success or repair incomplete collection.
        if success.is_none() || status.is_none() {
            mark_incomplete(state);
        }
        return;
    };
    let Some(drv) = derivation else {
        mark_incomplete(state);
        return;
    };
    match status {
        "Built" => state.sink.work(DerivationEvent::BuildSucceeded { drv }),
        "Substituted" => state
            .sink
            .work(DerivationEvent::SubstituteSucceeded { drv }),
        "AlreadyValid" | "ResolvesToAlreadyValid" => {
            state.sink.work(DerivationEvent::StoreReused { drv })
        }
        _ => mark_incomplete(state),
    }
}

/// Resolve a `resBuildResult` payload to the canonical derivation path of the
/// successful build, substitution, or store reuse it describes.
fn result_derivation(state: &CollectorState, payload: &Value, id: Option<u64>) -> Option<String> {
    if let Some(drv) = payload_drv_path(payload) {
        return Some(qualified(state, &drv));
    }
    if let Some(path) = payload.get("path").and_then(Value::as_str)
        && let Some(drv) = state
            .output_to_drv
            .get(path)
            .or_else(|| state.output_to_drv.get(&qualified(state, path)))
    {
        return Some(drv.clone());
    }
    id.and_then(|id| state.activity_work.get(&id).cloned())
}

/// A derived-path payload is an object only for build results; its `drvPath`
/// may itself be a nested derived path.
fn payload_drv_path(payload: &Value) -> Option<String> {
    fn leaf(value: &Value) -> Option<&str> {
        match value {
            Value::String(path) => Some(path),
            Value::Object(object) => object.get("drvPath").and_then(leaf),
            _ => None,
        }
    }
    match payload.get("path")? {
        Value::Object(_) => leaf(payload.get("path")?).map(str::to_owned),
        _ => None,
    }
}

/// Nix 3.25 names store paths in results without the store directory; the
/// directory is taken from any path seen so far.
fn qualified(state: &CollectorState, path: &str) -> String {
    if path.starts_with('/') || state.starts.contains_key(path) || state.assigned.contains_key(path)
    {
        return path.to_owned();
    }
    let known = state
        .starts
        .keys()
        .chain(state.assigned.keys())
        .chain(state.output_to_drv.values())
        .find_map(|known| known.rsplit_once('/').map(|(dir, _)| dir));
    format!("{}/{path}", known.unwrap_or("/nix/store"))
}

/// Publish this client's running and waiting build counts when they change.
fn report_activity(state: &mut CollectorState) {
    let level = (state.starts.len(), state.waiting.len());
    if level != state.reported {
        state.reported = level;
        state.sink.emit(ProgressEvent::Activity {
            source: state.source,
            running: level.0,
            waiting: level.1,
        });
    }
}

fn mark_incomplete(state: &mut CollectorState) {
    state.incomplete = true;
    if !state.incomplete_reported {
        state.incomplete_reported = true;
        state.sink.emit(ProgressEvent::DerivationMetricsIncomplete);
    }
}

enum Finish {
    Success,
    Failure,
    Canceled,
}

fn finish(state: &mut CollectorState, outcome: Finish) {
    if !state.sink.collects_activity() {
        return;
    }
    state.starts.clear();
    state.waiting.clear();
    report_activity(state);
    if state.incomplete || state.parser.has_pending() || !state.deferred_substitutions.is_empty() {
        if !state.incomplete_reported {
            state.incomplete_reported = true;
            state.sink.emit(ProgressEvent::DerivationMetricsIncomplete);
        }
        finish_assigned(state, outcome);
        return;
    }
    if !state.saw_activity {
        // The request completed with complete structured output and no
        // realization activity, which proves all outputs were already in the
        // store. Derivation metrics are known to be zero.
        state.sink.emit(ProgressEvent::DerivationMetadataAvailable);
        return;
    }
    finish_assigned(state, outcome);
}

fn finish_assigned(state: &CollectorState, outcome: Finish) {
    match outcome {
        // A successful top-level request proves every derivation it actually
        // built or substituted finished successfully. Per-derivation results
        // already published during the run are deduplicated by the reducer.
        Finish::Success => {
            for (drv, work) in &state.assigned {
                match work {
                    AssignedWork::Build => state
                        .sink
                        .work(DerivationEvent::BuildSucceeded { drv: drv.clone() }),
                    AssignedWork::Substitute => state
                        .sink
                        .work(DerivationEvent::SubstituteSucceeded { drv: drv.clone() }),
                }
            }
        }
        // Failed and canceled work stays outstanding; no success is invented.
        Finish::Failure | Finish::Canceled => {}
    }
}

pub enum BuilderOutput {
    PlainText,
    MissingActivity,
    Captured(String),
}

/// Distinguish a silent builder from a batch without its activity.
pub fn builder_output(bytes: &[u8], derivation: &str) -> BuilderOutput {
    let mut active = std::collections::BTreeSet::new();
    let mut captured = None;
    let mut structured = false;
    for line in bytes.split(|byte| *byte == b'\n') {
        structured |= line.starts_with(b"@nix ");
        let Some(record) = parse_record(line) else {
            continue;
        };
        let Some(id) = record.id else {
            continue;
        };
        match record.action.as_str() {
            "start"
                if record.kind == Some(BUILD_ACTIVITY)
                    && record.first_string() == Some(derivation) =>
            {
                active.insert(id);
                captured.get_or_insert_with(String::new);
            }
            "start" if record.parent.is_some_and(|parent| active.contains(&parent)) => {
                active.insert(id);
            }
            "start" | "stop" => {
                active.remove(&id);
            }
            "result" if record.kind == Some(BUILD_LOG_LINE) && active.contains(&id) => {
                if let (Some(text), Some(line)) = (&mut captured, record.first_string()) {
                    text.push_str(line);
                    text.push('\n');
                }
            }
            _ => {}
        }
    }
    match captured {
        Some(text) => BuilderOutput::Captured(text),
        None if structured => BuilderOutput::MissingActivity,
        None => BuilderOutput::PlainText,
    }
}

#[cfg(test)]
mod tests {
    use super::{AssignedWork, InternalJsonParser, NixProgressCollector, NixRecord, parse_record};
    use bloomery_check_progress::{DerivationEvent, ProgressEvent, ProgressSink};
    use std::collections::BTreeMap;
    use std::sync::mpsc::{self, Receiver};

    fn sink() -> (ProgressSink, Receiver<ProgressEvent>) {
        let (sender, receiver) = mpsc::channel();
        (ProgressSink::new(sender, true), receiver)
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-015"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-033"))]
    fn dependency_metadata_is_requested_only_after_unmapped_substitution_work() {
        let (sink, events) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.defer_unmapped_substitutions();
        assert!(!collector.needs_output_metadata());
        collector.consume(frame(108, "/nix/store/dependency-out").as_bytes());
        assert!(collector.needs_output_metadata());
        assert!(events.try_recv().is_err());
        collector.set_output_metadata(BTreeMap::from([(
            "/nix/store/dependency-out".to_owned(),
            "/nix/store/dependency.drv".to_owned(),
        )]));
        assert!(!collector.needs_output_metadata());
        collector.finish_success();
        let events = collected(&events);
        assert!(
            events.contains(&ProgressEvent::Work(DerivationEvent::SubstituteSucceeded {
                drv: "/nix/store/dependency.drv".to_owned()
            }))
        );
        assert!(!events.contains(&ProgressEvent::DerivationMetricsIncomplete));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-001"))]
    fn hidden_progress_times_overlapping_builds_by_activity() {
        let (sender, receiver) = mpsc::channel();
        let start = std::time::Instant::now() - std::time::Duration::from_millis(10);
        let sink = ProgressSink::new(sender, false).with_run_start(start);
        let collector = NixProgressCollector::new(sink.clone());
        assert!(collector.is_active());
        collector.consume(frame(105, "a.drv").as_bytes());
        collector.consume(
            frame(105, "b.drv")
                .replace("\"id\":1", "\"id\":2")
                .as_bytes(),
        );
        collector.consume(b"@nix {\"action\":\"stop\",\"id\":2}\n");
        assert!(sink.timing("b.drv").unwrap().started_ms >= 10);
        assert!(sink.timing("a.drv").is_none());
        collector.consume(build_result(1, "a.drv", "Built").as_bytes());
        collector.consume(build_result(3, "c.drv", "Substituted").as_bytes());
        assert!(sink.timing("a.drv").is_some());
        assert!(sink.timing("c.drv").is_none());
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-067"))]
    fn only_a_substitution_drops_what_a_build_reported() {
        let (sink, _) = sink();
        let sink = sink
            .with_run_start(std::time::Instant::now())
            .with_metadata(
                BTreeMap::from([("a.drv".to_owned(), vec!["a".to_owned()])]),
                BTreeMap::new(),
            );
        let collector = NixProgressCollector::new(sink.clone());
        collector.set_output_metadata(BTreeMap::from([("out".to_owned(), "a.drv".to_owned())]));
        collector.consume(frame(105, "a.drv").as_bytes());
        let line = r#"@nix {"action":"result","id":1,"type":101,"fields":["@bloomery-test {\"kind\":\"unit\",\"binary\":\"b\",\"test\":\"t\",\"status\":\"ok\",\"exec_time_ms\":1}"]}"#;
        collector.consume(format!("{line}\n").as_bytes());
        // A remote builder's output being copied back keeps them.
        collector.consume(frame(100, "out").as_bytes());
        assert!(sink.has_test_results("a.drv"));
        collector.consume(frame(108, "out").as_bytes());
        assert!(!sink.has_test_results("a.drv"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-067"))]
    fn a_build_started_again_counts_its_tests_once() {
        let (sink, _) = sink();
        let sink = sink
            .with_run_start(std::time::Instant::now())
            .with_metadata(
                BTreeMap::from([("a.drv".to_owned(), vec!["a".to_owned()])]),
                BTreeMap::new(),
            );
        let collector = NixProgressCollector::new(sink.clone());
        let line = r#"@nix {"action":"result","id":1,"type":101,"fields":["@bloomery-test {\"kind\":\"unit\",\"binary\":\"b\",\"test\":\"t\",\"status\":\"ok\",\"exec_time_ms\":1}"]}"#;
        // The first attempt is cut off after the test reported.
        for id in [1, 2] {
            let id = format!("\"id\":{id}");
            collector.consume(frame(105, "a.drv").replace("\"id\":1", &id).as_bytes());
            collector.consume(format!("{}\n", line.replace("\"id\":1", &id)).as_bytes());
        }
        let tests = sink.take_test_timings();
        assert_eq!(tests.by_derivation["a.drv"].len(), 1);
        assert!(!tests.incomplete);
    }

    fn frame(kind: u64, path: &str) -> String {
        format!("@nix {{\"action\":\"start\",\"id\":1,\"type\":{kind},\"fields\":[\"{path}\"]}}\n")
    }

    fn build_result(id: u64, drv: &str, status: &str) -> String {
        format!(
            "@nix {{\"action\":\"result\",\"id\":{id},\"type\":110,\"payload\":{{\"success\":true,\"status\":\"{status}\",\"builtOutputs\":{{}},\"path\":{{\"drvPath\":\"{drv}\",\"outputs\":[\"out\"]}}}}}}\n"
        )
    }

    fn store_reuse_result(id: u64, drv: &str, output: &str, status: &str) -> String {
        format!(
            "@nix {{\"action\":\"result\",\"id\":{id},\"type\":110,\"payload\":{{\"success\":true,\"status\":\"{status}\",\"builtOutputs\":{{}},\"path\":{{\"drvPath\":\"{drv}\",\"outputs\":[\"{output}\"]}}}}}}\n"
        )
    }

    fn substitute_result(id: u64, path: &str) -> String {
        format!(
            "@nix {{\"action\":\"result\",\"id\":{id},\"type\":110,\"payload\":{{\"success\":true,\"status\":\"Substituted\",\"path\":\"{path}\"}}}}\n"
        )
    }

    fn collected(receiver: &Receiver<ProgressEvent>) -> Vec<ProgressEvent> {
        let mut events = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            // Load levels are checked by their own test.
            if !matches!(event, ProgressEvent::Activity { .. }) {
                events.push(event);
            }
        }
        events
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-022"))]
    fn build_activities_normalize_to_derivation_events() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.consume(frame(105, "/nix/store/abc-check.drv").as_bytes());
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::BuildStarted {
                drv: "/nix/store/abc-check.drv".to_owned(),
            })]
        );
        collector.finish_success();
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::BuildSucceeded {
                drv: "/nix/store/abc-check.drv".to_owned(),
            })]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-022"))]
    fn substitution_activities_use_structured_output_metadata() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.set_output_metadata(BTreeMap::from([(
            "/nix/store/abc-out".to_owned(),
            "/nix/store/abc-dep.drv".to_owned(),
        )]));
        collector.consume(frame(108, "/nix/store/abc-out").as_bytes());
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::SubstituteStarted {
                drv: "/nix/store/abc-dep.drv".to_owned(),
                outstanding: 1,
            })]
        );
        collector.finish_success();
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::SubstituteSucceeded {
                drv: "/nix/store/abc-dep.drv".to_owned(),
            })]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-020"))]
    fn unattributable_substitutions_leave_metrics_unknown() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.consume(frame(108, "/nix/store/unknown-out").as_bytes());
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::DerivationMetricsIncomplete]
        );
        collector.finish_success();
        // The incomplete classification is latched; it is neither repeated nor
        // replaced with fabricated zero work.
        assert!(collected(&receiver).is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-020"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-023"))]
    fn malformed_and_unknown_records_leave_metrics_unknown() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.consume(b"not a nix record\n");
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::DerivationMetricsIncomplete]
        );
        collector.consume(b"@nix {not json}\n");
        collector.consume(b"@nix {\"action\":\"start\",\"type\":999,\"fields\":[\"x\"]}\n");
        collector.consume(b"@nix {\"action\":\"stop\",\"id\":1}\n");
        assert!(collected(&receiver).is_empty());
        collector.finish_success();
        assert!(collected(&receiver).is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-020"))]
    fn an_incomplete_final_record_keeps_metrics_unknown() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector
            .consume(b"@nix {\"action\":\"start\",\"type\":105,\"fields\":[\"/nix/store/a.drv\"]}");
        assert!(collected(&receiver).is_empty());
        collector.finish_success();
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::DerivationMetricsIncomplete]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-013"))]
    fn per_derivation_build_results_advance_success_during_the_request() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.consume(frame(105, "/nix/store/a.drv").as_bytes());
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::BuildStarted {
                drv: "/nix/store/a.drv".to_owned(),
            })]
        );
        // A success-bearing result for the running activity is published
        // immediately, before the enclosing request exits.
        collector.consume(build_result(1, "/nix/store/a.drv", "Built").as_bytes());
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::BuildSucceeded {
                drv: "/nix/store/a.drv".to_owned(),
            })]
        );
        collector.finish_success();
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::BuildSucceeded {
                drv: "/nix/store/a.drv".to_owned(),
            })]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-013"))]
    fn activity_stops_alone_do_not_establish_build_success() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.consume(frame(105, "/nix/store/a.drv").as_bytes());
        let _ = collected(&receiver);
        // The protocol cannot establish success from a stop record, so the
        // derivation stays outstanding until request-level success.
        collector.consume(b"@nix {\"action\":\"stop\",\"id\":1}\n");
        assert!(collected(&receiver).is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-015"))]
    fn per_derivation_substitution_results_advance_cached_work() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.set_output_metadata(BTreeMap::from([(
            "/nix/store/abc-out".to_owned(),
            "/nix/store/abc-dep.drv".to_owned(),
        )]));
        collector.consume(frame(108, "/nix/store/abc-out").as_bytes());
        let _ = collected(&receiver);
        collector.consume(substitute_result(1, "/nix/store/abc-out").as_bytes());
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::SubstituteSucceeded {
                drv: "/nix/store/abc-dep.drv".to_owned(),
            })]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-019"))]
    fn already_valid_results_emit_store_reuse_for_each_output() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.consume(b"@nix {\"action\":\"start\",\"type\":10113,\"name\":\"BuildInstallables\",\"payload\":{}}\n");
        assert!(collected(&receiver).is_empty());
        collector.consume(frame(105, "/nix/store/a.drv").as_bytes());
        let _ = collected(&receiver);
        collector
            .consume(store_reuse_result(1, "/nix/store/a.drv", "out", "AlreadyValid").as_bytes());
        collector.consume(
            store_reuse_result(2, "/nix/store/a.drv", "doc", "ResolvesToAlreadyValid").as_bytes(),
        );
        assert_eq!(
            collected(&receiver),
            vec![
                ProgressEvent::Work(DerivationEvent::StoreReused {
                    drv: "/nix/store/a.drv".to_owned(),
                }),
                ProgressEvent::Work(DerivationEvent::StoreReused {
                    drv: "/nix/store/a.drv".to_owned(),
                }),
            ]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-023"))]
    fn split_and_truncated_frames_are_reassembled_without_losing_records() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        let record = frame(105, "/nix/store/split.drv");
        let (first, second) = record.split_at(10);
        collector.consume(first.as_bytes());
        assert!(collected(&receiver).is_empty());
        collector.consume(second.as_bytes());
        assert_eq!(
            collected(&receiver),
            vec![ProgressEvent::Work(DerivationEvent::BuildStarted {
                drv: "/nix/store/split.drv".to_owned(),
            })]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-023"))]
    fn fallback_builds_reclassify_a_substituted_derivation() {
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        collector.set_output_metadata(BTreeMap::from([(
            "/nix/store/out".to_owned(),
            "/nix/store/dep.drv".to_owned(),
        )]));
        collector.consume(frame(108, "/nix/store/out").as_bytes());
        collector.consume(frame(105, "/nix/store/dep.drv").as_bytes());
        let events = collected(&receiver);
        assert!(
            events.contains(&ProgressEvent::Work(DerivationEvent::SubstituteFallback {
                drv: "/nix/store/dep.drv".to_owned(),
            }))
        );
        assert_eq!(
            events.last(),
            Some(&ProgressEvent::Work(DerivationEvent::BuildStarted {
                drv: "/nix/store/dep.drv".to_owned(),
            }))
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-001"))]
    fn substitution_stop_does_not_finish_a_fallback_build() {
        let (sink, _) = sink();
        let sink = sink.with_run_start(std::time::Instant::now());
        let collector = NixProgressCollector::new(sink.clone());
        collector.set_output_metadata(BTreeMap::from([("out".to_owned(), "a.drv".to_owned())]));
        collector.consume(frame(108, "out").as_bytes());
        collector.consume(
            frame(105, "a.drv")
                .replace("\"id\":1", "\"id\":2")
                .as_bytes(),
        );
        collector.consume(b"@nix {\"action\":\"stop\",\"id\":1}\n");
        assert!(sink.timing("a.drv").is_none());
        collector.consume(b"@nix {\"action\":\"stop\",\"id\":2}\n");
        assert!(sink.timing("a.drv").is_some());
    }

    #[test]
    fn parser_extracts_only_well_formed_records() {
        let mut parser = InternalJsonParser::default();
        let mut records = Vec::new();
        let malformed = parser.push(
            b"@nix {\"action\":\"start\",\"id\":7,\"type\":105,\"fields\":[\"/nix/store/a.drv\"]}\n",
            &mut records,
        );
        assert!(!malformed);
        assert!(!parser.has_pending());
        assert_eq!(
            records,
            vec![NixRecord {
                action: "start".to_owned(),
                id: Some(7),
                parent: None,
                kind: Some(105),
                fields: vec![serde_json::Value::String("/nix/store/a.drv".to_owned())],
                payload: None,
            }]
        );
        assert!(parse_record(b"plain log line").is_none());
        assert!(parse_record(b"@nix garbage").is_none());
    }

    #[test]
    fn parser_reports_malformed_and_pending_records() {
        let mut parser = InternalJsonParser::default();
        let mut records = Vec::new();
        let malformed = parser.push(b"plain log line\n", &mut records);
        assert!(malformed);
        assert!(records.is_empty());
        parser.push(b"@nix {\"action\":\"start\"}", &mut records);
        assert!(parser.has_pending());
    }

    #[test]
    fn assigned_work_is_equatable() {
        assert_eq!(AssignedWork::Build, AssignedWork::Build);
        assert_ne!(AssignedWork::Build, AssignedWork::Substitute);
    }

    fn nix_start(id: u64, kind: u64, fields: &str, text: &str) -> String {
        format!(
            "@nix {{\"action\":\"start\",\"fields\":[{fields}],\"id\":{id},\"level\":1,\"parent\":0,\"text\":\"{text}\",\"type\":{kind}}}\n"
        )
    }

    /// Nix 3.25 form: a type 10114 record, the result under `nix.build.result`
    /// and a store path without the store directory.
    fn trace_result(drv: &str, status: &str, success: bool) -> String {
        format!(
            "@nix {{\"action\":\"result\",\"id\":0,\"payload\":{{\"nix.build.result\":{{\"builtOutputs\":{{}},\"path\":{{\"drvPath\":\"{drv}\",\"outputs\":[\"*\"]}},\"startTime\":0,\"status\":\"{status}\",\"stopTime\":0,\"success\":{success},\"timesBuilt\":0}}}},\"sid\":\"s\",\"type\":10114}}\n"
        )
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-047"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-048"))]
    fn nix_3_25_results_count_while_the_batch_is_open() {
        use bloomery_check_progress::ProgressReducer;
        let (sink, receiver) = sink();
        let collector = NixProgressCollector::new(sink);
        let mut log = String::new();
        for i in 0..50 {
            let drv = format!("\"/nix/store/h{i}-unit{i}.drv\"");
            log += &nix_start(100 + i, 105, &drv, "building");
        }
        // Seven more builds wait for a build user.
        for i in 0..7 {
            log += &nix_start(900 + i, 111, "", "waiting for a free build user ID");
        }
        // Thirty builds succeed; five other derivations are found valid.
        for i in 0..30 {
            log += &trace_result(&format!("h{i}-unit{i}.drv"), "Built", true);
        }
        for i in 60..65 {
            log += &trace_result(&format!("h{i}-unit{i}.drv"), "AlreadyValid", true);
        }
        // Other records of the same type are not build results.
        log += "@nix {\"action\":\"result\",\"id\":5,\"payload\":{\"error.message\":\"HTTP error 404\",\"error.type\":\"404\"},\"type\":10114}\n";
        log += &trace_result("h70-unit70.drv", "NoSubstituters", false);
        // The batch stays open: no finish call.
        collector.consume(log.as_bytes());
        let mut reducer = ProgressReducer::new(70, true);
        let events = receiver.try_iter().collect::<Vec<_>>();
        assert!(!events.contains(&ProgressEvent::DerivationMetricsIncomplete));
        for event in events {
            reducer.apply(event);
        }
        let snapshot = reducer.snapshot();
        assert_eq!(snapshot.built, Some(30));
        assert_eq!(snapshot.cached, Some(5));
        assert_eq!((snapshot.running, snapshot.waiting), (20, 7));
        // A stopped waiting activity leaves the count.
        collector.consume(b"@nix {\"action\":\"stop\",\"id\":900}\n");
        for event in receiver.try_iter() {
            reducer.apply(event);
        }
        assert_eq!(reducer.snapshot().waiting, 6);
    }
}
