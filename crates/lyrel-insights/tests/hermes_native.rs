//! Native Hermes statistics cases that moved with `lyrel-insights`' statistics
//! owner. All three require explicit external fixtures (ignored by default,
//! exactly as they were in `lyrel-core`): a seeded Hermes home, a 502-session
//! Hermes history, or an isolated SSH server argv.

use std::path::{Path, PathBuf};

use lyrel_foundation::core::cli_agent::CLIAgent;
use lyrel_host::local::LocalHost;
use lyrel_host::session_operations::{
    SessionOperation, SessionOperationKind, SessionScope,
};
use lyrel_host::{Host, HostId, NextRemoteHost};
use lyrel_insights::statistics::{self, DateWindow, Source, StatisticsCache};

#[test]
#[ignore = "requires isolated LYREL_TEST_HERMES and LYREL_TEST_HERMES_HOME"]
fn native_hermes_statistics_reads_public_stored_usage() {
    let host = LocalHost::new();
    let home = PathBuf::from(std::env::var("LYREL_TEST_HERMES_HOME").unwrap());
    let launcher = std::env::var("LYREL_TEST_HERMES").unwrap();
    let launch = std::collections::HashMap::from([(
        "hermes".into(),
        format!("HERMES_HOME='{}' '{}'", home.display(), launcher),
    )]);
    let sources = statistics::discover_hermes(&*host, &launch).unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].root(), home.as_path());
    let snapshot = statistics::scan(&*host, &sources, &mut StatisticsCache::default()).unwrap();
    let totals = snapshot.aggregate(&DateWindow::all("UTC"));
    assert_eq!(totals.main_sessions(), 2);
    assert_eq!(totals.tokens().input(), Some(17));
    assert_eq!(totals.tokens().output(), Some(8));
    assert_eq!(totals.recorded_usd(), Some(0.0));
    assert_eq!(totals.estimated_usd(), Some(1.0));
    assert!(!snapshot.is_complete());
    assert_eq!(
        snapshot.issues().len(),
        1,
        "unexpected gateway/runtime failure: {:?}",
        snapshot.issues()
    );
    let mut scope = SessionScope::default();
    scope
        .environment
        .insert("HERMES_HOME".into(), home.to_string_lossy().into_owned());
    let payload = host
        .hermes_statistics(&SessionOperation {
            expected_host: 0,
            agent: CLIAgent::Hermes,
            kind: SessionOperationKind::Resume,
            source_id: String::new(),
            cwd: home.clone(),
            launch_argv: vec![launcher],
            scope,
        })
        .unwrap();
    for row in payload["projects"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|p| p["previewSessions"].as_array().unwrap())
    {
        assert!(
            row.get("preview").is_none(),
            "statistics transport must not carry prompt previews"
        );
        assert!(
            row.get("title").is_none(),
            "statistics transport does not need conversation titles"
        );
    }
    let omp = tempfile::tempdir().unwrap();
    let timestamp = chrono::Utc::now().to_rfc3339();
    std::fs::write(omp.path().join("native.jsonl"), format!(
        "{{\"type\":\"session\",\"id\":\"main\",\"timestamp\":\"{timestamp}\"}}\n{{\"type\":\"model_usage\",\"id\":\"stored:main\",\"timestamp\":\"{timestamp}\",\"usage\":{{\"input\":1,\"output\":1,\"totalTokens\":2,\"cost\":{{\"total\":0}}}}}}\n"
    )).unwrap();
    let mut mixed = sources;
    mixed.push(Source::omp(omp.path().into(), mixed[0].scope().to_owned()));
    let snapshot = statistics::scan(&*host, &mixed, &mut StatisticsCache::default()).unwrap();
    let totals = snapshot.aggregate(&DateWindow::all("UTC"));
    assert_eq!(
        totals.main_sessions(),
        3,
        "same IDs and scope strings from different agents remain independent"
    );
    assert_eq!(totals.tokens().total(), Some(27));
}

#[test]
#[ignore = "requires official LYREL_TEST_HERMES and isolated LYREL_TEST_HERMES_HOME containing 502 native CLI sessions"]
fn native_hermes_statistics_marks_502_session_history_as_windowed() {
    let host = LocalHost::new();
    let home = PathBuf::from(std::env::var("LYREL_TEST_HERMES_HOME").unwrap());
    let launcher = std::env::var("LYREL_TEST_HERMES").unwrap();
    let launch = std::collections::HashMap::from([(
        "hermes".into(),
        format!("HERMES_HOME='{}' '{}'", home.display(), launcher),
    )]);
    let sources = statistics::discover_hermes(&*host, &launch).unwrap();
    let snapshot = statistics::scan(&*host, &sources, &mut StatisticsCache::default()).unwrap();
    let totals = snapshot.aggregate(&DateWindow::all("UTC"));
    assert_eq!(totals.main_sessions(), 501);
    assert_eq!(totals.tokens().total(), Some(0));
    assert!(!snapshot.is_complete());
    assert!(
        snapshot
            .issues()
            .iter()
            .any(|i| i.reason().starts_with("Hermes global 501-session")),
        "{:?}",
        snapshot.issues()
    );
}

#[test]
#[ignore = "requires isolated Next runtime state dir, official native Hermes launcher and seeded work profile in LYREL_HERMES_NEXT_*"]
fn native_hermes_statistics_real_ssh_host_preserves_profile_and_disconnects() {
    let state_dir = PathBuf::from(std::env::var("LYREL_HERMES_NEXT_STATE").unwrap());
    let home = std::env::var("LYREL_HERMES_SSH_HOME").unwrap();
    let launcher = std::env::var("LYREL_HERMES_SSH_LAUNCHER").unwrap();
    assert!(home.ends_with("/profiles/work"));
    let host = NextRemoteHost::connect_runtime(
        HostId::from_connection_key("hermes-isolated-ssh"),
        &state_dir,
    )
    .unwrap();
    assert!(!host.id().is_local());
    let launch = std::collections::HashMap::from([(
        "hermes".into(),
        format!("HERMES_HOME='{home}' '{launcher}'"),
    )]);
    let sources = statistics::discover_hermes(&host, &launch).unwrap();
    assert_eq!(sources[0].root(), Path::new(&home));
    let mut cache = StatisticsCache::default();
    let snapshot = statistics::scan(&host, &sources, &mut cache).unwrap();
    assert_eq!(snapshot.host(), host.id().0);
    let totals = snapshot.aggregate(&DateWindow::all("UTC"));
    assert_eq!(totals.main_sessions(), 2);
    assert_eq!(totals.tokens().total(), Some(25));
    assert_eq!(totals.recorded_usd(), Some(0.0));
    assert_eq!(totals.estimated_usd(), Some(1.0));
    assert!(!snapshot.is_complete());
    assert_eq!(snapshot.issues().len(), 1, "{:?}", snapshot.issues());
    host.mark_disconnected();
    assert!(!host.is_connected());
    match statistics::scan(&host, &sources, &mut cache) {
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotConnected),
        Ok(stale) => {
            assert!(!stale.is_complete());
            assert_eq!(
                stale.aggregate(&DateWindow::all("UTC")).tokens().total(),
                Some(25)
            );
        }
    }
}
