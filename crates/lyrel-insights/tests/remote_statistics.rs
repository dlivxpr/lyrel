//! Insights statistics/skills behavior over a remote [`Host`] seam.
//!
//! Exercises `lyrel_insights::skills::scan` and `lyrel_insights::statistics::scan`
//! above `lyrel_host::Host` with zero legacy `lyrel-core` or `lyrel-protocol`
//! dependencies.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use lyrel_foundation::core::cli_agent::CLIAgent;
use lyrel_host::session_operations::{
    SessionErrorKind, SessionOperation, SessionOperationError, SessionOperationKind, SessionScope,
};
use lyrel_host::{
    ContentLimits, ContentQuery, ContentResults, Entry, Host, HostId, Meta, Output, SearchHit,
    ShellInventory, WatchSub,
};
use lyrel_insights::statistics::{self, DateWindow, Source, StatisticsCache};

type HermesHandler =
    dyn Fn(&SessionOperation) -> Result<serde_json::Value, SessionOperationError> + Send + Sync;

struct RemoteStubHost {
    id: HostId,
    touched_fs: AtomicBool,
    hermes: Option<Box<HermesHandler>>,
}

impl RemoteStubHost {
    fn new(key: &str, hermes: Option<Box<HermesHandler>>) -> Arc<Self> {
        Arc::new(Self {
            id: HostId::from_connection_key(key),
            touched_fs: AtomicBool::new(false),
            hermes,
        })
    }
}

impl Host for RemoteStubHost {
    fn id(&self) -> HostId {
        self.id
    }

    fn separator(&self) -> char {
        '/'
    }

    fn is_absolute(&self, p: &Path) -> bool {
        p.to_string_lossy().starts_with('/')
    }

    fn read_dir(&self, _dir: &Path, _root: Option<&Path>) -> io::Result<Vec<Entry>> {
        self.touched_fs.store(true, Ordering::Relaxed);
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn stat(&self, _p: &Path) -> io::Result<Meta> {
        self.touched_fs.store(true, Ordering::Relaxed);
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn read_file(&self, _p: &Path, _max_bytes: u64) -> io::Result<Vec<u8>> {
        self.touched_fs.store(true, Ordering::Relaxed);
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn canonicalize(&self, _p: &Path) -> io::Result<PathBuf> {
        self.touched_fs.store(true, Ordering::Relaxed);
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn search(
        &self,
        _roots: &[PathBuf],
        _query: &str,
        _limit: usize,
        _max_dirs: usize,
        _show_hidden: bool,
    ) -> io::Result<Vec<SearchHit>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn search_content(
        &self,
        _roots: &[PathBuf],
        _query: &ContentQuery,
        _limits: &ContentLimits,
    ) -> io::Result<ContentResults> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn write_file(&self, _p: &Path, _bytes: &[u8]) -> io::Result<Meta> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn create_file_new(&self, _p: &Path) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn create_dir(&self, _p: &Path, _recursive: bool) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn remove(&self, _p: &Path, _recursive: bool) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn repo_root(&self, _p: &Path) -> io::Result<Option<PathBuf>> {
        Ok(None)
    }

    fn git(&self, _cwd: &Path, _args: &[&str]) -> io::Result<Output> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn shells(&self) -> io::Result<ShellInventory> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn watch(&self, _dirs: &[PathBuf]) -> io::Result<WatchSub> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "stub"))
    }

    fn hermes_statistics(
        &self,
        request: &SessionOperation,
    ) -> Result<serde_json::Value, SessionOperationError> {
        if let Some(handler) = &self.hermes {
            return handler(request);
        }
        Err(SessionOperationError {
            kind: SessionErrorKind::Unsupported,
            message: "unsupported".into(),
            retained: None,
        })
    }
}

fn session_request(host: HostId) -> SessionOperation {
    SessionOperation {
        expected_host: host.0,
        agent: CLIAgent::OhMyPi,
        kind: SessionOperationKind::Fork,
        source_id: "same-id-on-two-hosts".into(),
        cwd: PathBuf::from("/remote/project"),
        launch_argv: vec!["omp".into()],
        scope: SessionScope::default(),
    }
}

#[test]
fn skills_require_selected_peer_environment_before_reading_any_files() {
    let host = RemoteStubHost::new("ssh-alias:testbox", None);
    let error = lyrel_insights::skills::scan(
        &*host,
        &lyrel_insights::skills::ScanRequest::new("/peer/home"),
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(
        !host.touched_fs.load(Ordering::Relaxed),
        "old skill peer must not receive filesystem requests"
    );
}

#[test]
fn hermes_statistics_preserves_cost_kinds_and_window_completeness() {
    let host = RemoteStubHost::new(
        "ssh-alias:hermes",
        Some(Box::new(|request| {
            assert_eq!(request.scope.profile.as_deref(), Some("work"));
            Ok(serde_json::json!({
                "projects": [{
                    "path": "/work",
                    "sessionCount": 3,
                    "sessionIds": ["main", "branch", "continuation"],
                    "previewSessions": [
                        {"id":"main","source":"cli","started_at":100,"last_active":90000,"input_tokens":10,"output_tokens":5,"actual_cost_usd":0,"estimated_cost_usd":0.8,"model":"native"},
                        {"id":"branch","source":"cli","parent_session_id":"main","_lineage_root_id":"main","_lineage_ids":["branch"],"started_at":300,"last_active":400,"input_tokens":7,"output_tokens":3,"estimated_cost_usd":0.2},
                        {"id":"continuation","source":"cli","_lineage_ids":["main","continuation"],"started_at":100,"last_active":90000,"input_tokens":100,"output_tokens":50,"actual_cost_usd":99}
                    ]
                }],
                "scoped_session_ids": ["main", "branch", "continuation"]
            }))
        })),
    );
    let mut request = session_request(host.id());
    request.agent = CLIAgent::Hermes;
    request.scope.profile = Some("work".into());
    let source = Source::hermes(
        PathBuf::from("/remote/hermes/profiles/work"),
        "hermes:work",
        request,
    );
    let snapshot = statistics::scan(&*host, &[source], &mut StatisticsCache::default()).unwrap();
    let totals = snapshot.aggregate(&DateWindow::all("UTC"));
    assert_eq!(totals.main_sessions(), 2);
    assert_eq!(totals.tokens().total(), Some(25));
    assert_eq!(totals.recorded_usd(), Some(0.0));
    assert_eq!(totals.estimated_usd(), Some(1.0));
    assert!(
        !snapshot.is_complete(),
        "public gateway cannot include child usage"
    );
    assert!(
        snapshot
            .issues()
            .iter()
            .any(|i| i.reason().contains("children"))
    );
    use chrono::TimeZone;
    let day = DateWindow::calendar(
        statistics::Period::Today,
        chrono::Utc.with_ymd_and_hms(1970, 1, 2, 12, 0, 0).unwrap(),
        None,
    )
    .unwrap();
    let partial = snapshot.aggregate(&day);
    assert_eq!(
        partial.tokens().total(),
        None,
        "session cumulative totals must not be attributed to its last day"
    );
    assert!(!partial.is_complete());
}

#[test]
fn hermes_statistics_marks_global_preview_and_ambiguous_empty_results() {
    for (value, expected) in [
        (
            serde_json::json!({"projects":[],"active_id":null,"scoped_session_ids":[]}),
            "empty response",
        ),
        (
            serde_json::json!({"projects":[{"sessionCount":502,"previewSessions":[],"sessionIds":[]}],"scoped_session_ids":vec!["stored";501]}),
            "global 501",
        ),
        (
            serde_json::json!({"projects":[{"sessionCount":2,"previewSessions":[],"sessionIds":["a","b"]}],"scoped_session_ids":[]}),
            "preview window",
        ),
    ] {
        let host = RemoteStubHost::new(
            "ssh-alias:hermes-edge",
            Some(Box::new(move |_| Ok(value.clone()))),
        );
        let mut request = session_request(host.id());
        request.agent = CLIAgent::Hermes;
        let source = Source::hermes("/isolated".into(), "scope", request);
        let snapshot =
            statistics::scan(&*host, &[source], &mut StatisticsCache::default()).unwrap();
        assert!(!snapshot.is_complete());
        assert!(
            snapshot
                .issues()
                .iter()
                .any(|i| i.reason().contains(expected)),
            "{:?}",
            snapshot.issues()
        );
    }
}

#[test]
fn hermes_statistics_keeps_known_undated_fields_and_cached_values_on_failure() {
    let calls = AtomicUsize::new(0);
    let host = RemoteStubHost::new(
        "ssh-alias:hermes-cache",
        Some(Box::new(move |_| {
            let attempt = calls.fetch_add(1, Ordering::Relaxed);
            if attempt == 0 {
                Ok(
                    serde_json::json!({"projects":[{"previewSessions":[{"id":"known","source":"cli","input_tokens":9,"actual_cost_usd":1.25}]}],"scoped_session_ids":["known"]}),
                )
            } else if attempt == 1 {
                Err(SessionOperationError {
                    kind: SessionErrorKind::Command,
                    message: "runtime failed".into(),
                    retained: None,
                })
            } else {
                Ok(serde_json::json!({"projects":[],"active_id":null,"scoped_session_ids":[]}))
            }
        })),
    );
    let mut request = session_request(host.id());
    request.agent = CLIAgent::Hermes;
    let source = Source::hermes("/isolated".into(), "scope", request);
    let mut cache = StatisticsCache::default();
    let first = statistics::scan(&*host, std::slice::from_ref(&source), &mut cache).unwrap();
    let totals = first.aggregate(&DateWindow::all("UTC"));
    assert_eq!(totals.main_sessions(), 1);
    assert_eq!(totals.tokens().input(), Some(9));
    assert_eq!(totals.tokens().output(), None);
    assert_eq!(totals.recorded_usd(), Some(1.25));
    use chrono::TimeZone;
    let window = DateWindow::calendar(
        statistics::Period::Today,
        chrono::Utc.with_ymd_and_hms(1970, 1, 1, 12, 0, 0).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(first.aggregate(&window).tokens().input(), None);
    assert_eq!(
        first.aggregate(&window).main_sessions(),
        0,
        "missing timestamps must not fabricate activity on the Unix epoch day"
    );
    let failed = statistics::scan(&*host, std::slice::from_ref(&source), &mut cache).unwrap();
    assert_eq!(
        failed.aggregate(&DateWindow::all("UTC")).recorded_usd(),
        Some(1.25)
    );
    assert_eq!(failed.updated(), first.updated());
    assert!(
        failed
            .issues()
            .iter()
            .any(|i| i.reason().contains("runtime failed"))
    );
    let empty = statistics::scan(&*host, &[source], &mut cache).unwrap();
    assert_eq!(
        empty.aggregate(&DateWindow::all("UTC")).recorded_usd(),
        Some(1.25),
        "ambiguous empty responses must retain dated cached usage, not claim a new zero history"
    );
    assert_eq!(empty.updated(), first.updated());
    assert!(
        empty
            .issues()
            .iter()
            .any(|i| i.reason().contains("empty response"))
    );
}
