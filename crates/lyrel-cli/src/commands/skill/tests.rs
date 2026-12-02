use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lyrel_protocol::core::lyrel_skill;
use lyrel_protocol::host::local::LocalHost;
use lyrel_protocol::host::{
    ContentLimits, ContentQuery, ContentResults, Entry, Host, HostId, Meta, Output, SearchHit,
    ShellInventory, WatchSub,
};

use crate::address::Context;
use crate::cli::Cli;
use crate::commands::test_support::{cli, mock};
use crate::commands::{Outcome, execute};
use clap::Parser as _;

struct IsolatedTestHost {
    inner: Arc<dyn Host>,
    env: BTreeMap<String, String>,
    id: HostId,
}

impl IsolatedTestHost {
    fn local_with_home(home: &Path) -> Arc<dyn Host> {
        let mut env = BTreeMap::new();
        let home_str = home.to_string_lossy().into_owned();
        env.insert("HOME".into(), home_str.clone());
        env.insert("USERPROFILE".into(), home_str);
        env.insert("LYREL_HOST_OS".into(), std::env::consts::OS.into());
        Arc::new(Self {
            inner: LocalHost::new(),
            env,
            id: HostId::LOCAL,
        })
    }
}

impl Host for IsolatedTestHost {
    fn id(&self) -> HostId {
        self.id
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn separator(&self) -> char {
        self.inner.separator()
    }
    fn is_absolute(&self, p: &Path) -> bool {
        self.inner.is_absolute(p)
    }
    fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
        self.inner.read_dir(dir, root)
    }
    fn stat(&self, p: &Path) -> io::Result<Meta> {
        self.inner.stat(p)
    }
    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        self.inner.read_file(p, max_bytes)
    }
    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
        self.inner.write_file(p, bytes)
    }
    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
        self.inner.create_dir(p, recursive)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.inner.rename(from, to)
    }
    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
        self.inner.remove(p, recursive)
    }
    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        self.inner.canonicalize(p)
    }
    fn agent_environment(&self) -> io::Result<BTreeMap<String, String>> {
        Ok(self.env.clone())
    }
    fn search(
        &self,
        roots: &[PathBuf],
        query: &str,
        limit: usize,
        max_dirs: usize,
        show_hidden: bool,
    ) -> io::Result<Vec<SearchHit>> {
        self.inner
            .search(roots, query, limit, max_dirs, show_hidden)
    }
    fn search_content(
        &self,
        roots: &[PathBuf],
        query: &ContentQuery,
        limits: &ContentLimits,
    ) -> io::Result<ContentResults> {
        self.inner.search_content(roots, query, limits)
    }
    fn create_file_new(&self, p: &Path) -> io::Result<()> {
        self.inner.create_file_new(p)
    }
    fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
        self.inner.repo_root(p)
    }
    fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        self.inner.git(cwd, args)
    }
    fn shells(&self) -> io::Result<ShellInventory> {
        self.inner.shells()
    }
    fn watch(&self, dirs: &[PathBuf]) -> io::Result<WatchSub> {
        self.inner.watch(dirs)
    }
}

fn unwrap_report(outcome: Outcome) -> crate::commands::Report {
    match outcome {
        Outcome::Report(r) => r,
        Outcome::Exit(_, r) => r,
    }
}

#[test]
fn skill_show_prints_embedded_guide_without_server() {
    let mut backend = mock();
    backend.unreachable = true;
    let r = unwrap_report(
        execute(
            cli(&["lyrel", "skill", "show"]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(r.human, lyrel_skill::embedded_guide());
    assert_eq!(r.json["name"], "lyrel");
    assert_eq!(r.json["file"], "SKILL.md");

    let r_ref = unwrap_report(
        execute(
            cli(&[
                "lyrel",
                "skill",
                "show",
                "--file",
                "references/delegation.md",
            ]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(
        r_ref.human,
        lyrel_skill::embedded_file("references/delegation.md").unwrap()
    );
}

#[test]
fn skill_rejects_unsupported_agents_and_conflicting_flags() {
    let err = Cli::try_parse_from(["lyrel", "skill", "setup", "--agent", "claude"]).unwrap_err();
    assert_eq!(err.exit_code(), 2);

    let err = Cli::try_parse_from(["lyrel", "skill", "setup", "--agent", "omp", "--project"])
        .unwrap_err();
    assert_eq!(err.exit_code(), 2);
}

#[test]
fn skill_setup_status_remove_lifecycle_and_project_opt_in() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&project).unwrap();

    let mut backend = mock();
    backend.host = Some(IsolatedTestHost::local_with_home(&home));

    // Status before install.
    let st0 = unwrap_report(
        execute(
            cli(&["lyrel", "skill", "status"]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(st0.json["status"], "not_installed");
    assert_eq!(st0.json["target"], "shared");

    // Dry-run setup.
    let dry = unwrap_report(
        execute(
            cli(&["lyrel", "skill", "setup", "--dry-run"]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(dry.json["action"], "would_install");
    assert!(!home.join(".agents/skills/lyrel").exists());

    // Real setup (shared) + idempotent repeat.
    let s1 = unwrap_report(
        execute(
            cli(&["lyrel", "skill", "setup"]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(s1.json["action"], "installed");

    let s2 = unwrap_report(
        execute(
            cli(&["lyrel", "skill", "setup"]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(s2.json["action"], "already_up_to_date");

    // Explicit project-level opt-in.
    let project_str = project.to_string_lossy().into_owned();
    let p_setup = unwrap_report(
        execute(
            cli(&["lyrel", "skill", "setup", "--project", &project_str]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(p_setup.json["action"], "installed");
    assert!(project.join(".agents/skills/lyrel/SKILL.md").is_file());

    // Status --all inspects shared + all 6 agents.
    let all = unwrap_report(
        execute(
            cli(&["lyrel", "skill", "status", "--all"]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(all.json["entries"].as_array().unwrap().len(), 7);

    // Remove shared copy leaves project copy intact.
    let rm = unwrap_report(
        execute(
            cli(&["lyrel", "skill", "remove"]),
            &Context::default(),
            &mut backend,
        )
        .unwrap(),
    );
    assert_eq!(rm.json["action"], "removed");
    assert!(!home.join(".agents/skills/lyrel").exists());
    assert!(project.join(".agents/skills/lyrel/SKILL.md").is_file());
}
