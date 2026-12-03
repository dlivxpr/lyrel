use super::*;

fn run_lyrel_in_home(home: &std::path::Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel"));
    cmd.args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("PI_CONFIG_DIR")
        .env_remove("PI_CODING_AGENT_DIR")
        .env_remove("OMP_PROFILE")
        .env_remove("PI_PROFILE")
        .env_remove("KIMI_CODE_HOME")
        .env_remove("OPENCODE_CONFIG_DIR")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("HERMES_HOME")
        .env_remove("LYREL_PANE")
        .env_remove("LYREL_WS");
    cmd.output().expect("spawn lyrel binary")
}

fn run_json(home: &std::path::Path, args: &[&str]) -> serde_json::Value {
    let out = run_lyrel_in_home(home, args);
    assert!(
        out.status.success(),
        "lyrel {args:?} failed ({}):\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "lyrel {args:?} did not emit valid JSON ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

pub(super) fn skill_cli_setup_status_show_remove_and_protections(_daemon: &Daemon) {
    let temp = tempfile::tempdir().expect("isolated temp dir");
    let home = temp.path().join("home");
    let project = temp.path().join("project");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&project).unwrap();

    // 1. `lyrel skill show` prints the guide embedded in the binary.
    let show = run_lyrel_in_home(&home, &["skill", "show"]);
    assert!(show.status.success(), "skill show failed");
    let show_stdout = String::from_utf8_lossy(&show.stdout);
    assert_eq!(
        show_stdout.trim_end_matches(['\r', '\n']),
        lyrel_protocol::core::lyrel_skill::embedded_guide().trim_end_matches(['\r', '\n'])
    );

    // 2. Initial status is not_installed at ~/.agents/skills/lyrel.
    let st0 = run_json(&home, &["skill", "status", "--json"]);
    assert_eq!(st0["status"], "not_installed");
    assert_eq!(
        PathBuf::from(st0["path"].as_str().unwrap()),
        home.join(".agents").join("skills").join("lyrel")
    );

    // 3. Dry-run setup writes nothing.
    let dry = run_json(&home, &["skill", "setup", "--dry-run", "--json"]);
    assert_eq!(dry["action"], "would_install");
    assert!(!home.join(".agents/skills/lyrel").exists());

    // 4. Real setup + idempotent repeat.
    let s1 = run_json(&home, &["skill", "setup", "--json"]);
    assert_eq!(s1["action"], "installed");
    let s2 = run_json(&home, &["skill", "setup", "--json"]);
    assert_eq!(s2["action"], "already_up_to_date");

    // 5. Install second copy into a supported agent's dedicated directory (OMP).
    let omp = run_json(&home, &["skill", "setup", "--agent", "omp", "--json"]);
    assert_eq!(omp["action"], "installed");
    let omp_path = PathBuf::from(omp["path"].as_str().unwrap());
    assert_eq!(
        omp_path,
        home.join(".omp").join("agent").join("skills").join("lyrel")
    );
    assert!(omp_path.join("SKILL.md").is_file());

    // 6. Removing OMP copy leaves default ~/.agents/skills/lyrel copy untouched.
    let rm_omp = run_json(&home, &["skill", "remove", "--agent", "omp", "--json"]);
    assert_eq!(rm_omp["action"], "removed");
    assert!(!omp_path.exists());
    let shared_after = run_json(&home, &["skill", "status", "--json"]);
    assert_eq!(shared_after["status"], "installed");

    // 7. Foreign same-name skill in project directory is protected from setup & remove.
    let foreign_dir = project.join(".agents/skills/lyrel");
    std::fs::create_dir_all(&foreign_dir).unwrap();
    std::fs::write(foreign_dir.join("SKILL.md"), "# Foreign lyrel skill\n").unwrap();
    let project_str = project.to_string_lossy().into_owned();

    let st_foreign = run_json(
        &home,
        &["skill", "status", "--project", &project_str, "--json"],
    );
    assert_eq!(st_foreign["status"], "foreign");

    let setup_foreign = run_lyrel_in_home(&home, &["skill", "setup", "--project", &project_str]);
    assert!(
        !setup_foreign.status.success(),
        "setup must refuse foreign directory"
    );
    let rm_foreign = run_lyrel_in_home(&home, &["skill", "remove", "--project", &project_str]);
    assert!(
        !rm_foreign.status.success(),
        "remove must refuse foreign directory"
    );
    assert_eq!(
        std::fs::read_to_string(foreign_dir.join("SKILL.md")).unwrap(),
        "# Foreign lyrel skill\n"
    );

    // 8. User modification in shared copy is separated and preserved on remove.
    let shared_dir = home.join(".agents/skills/lyrel");
    std::fs::write(shared_dir.join("SKILL.md"), "# User edited guide\n").unwrap();
    let st_mod = run_json(&home, &["skill", "status", "--json"]);
    assert_eq!(st_mod["status"], "modified");

    let rm_mod = run_json(&home, &["skill", "remove", "--json"]);
    assert_eq!(rm_mod["action"], "removed_managed_only");
    assert!(!shared_dir.join("references/commands.md").exists());
    assert!(!shared_dir.join(".lyrel-skill.json").exists());
    assert_eq!(
        std::fs::read_to_string(shared_dir.join("SKILL.md")).unwrap(),
        "# User edited guide\n"
    );
}
