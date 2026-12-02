use std::sync::Arc;

use lyrel_protocol::client::ControlClient;
use lyrel_protocol::daemon::control::ControlHello;
use lyrel_protocol::host::HostId;
use lyrel_protocol::host::control::ControlHost;
use lyrel_protocol::host::local::LocalHost;
use lyrel_protocol::host::transfer::{
    CancelToken, CopyOptions, CopyPair, TransferOutcome, UnknownVerification, copy_batch,
    strong_etag, verify_unknown_target,
};

use super::*;

pub(super) fn cp_cli_e2e_preflight_atomic_replace_and_json_report(daemon: &Daemon) {
    let temp = tempfile::tempdir().expect("isolated temp dir");
    let src_dir = temp.path().join("src");
    let dst_dir = temp.path().join("dst");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&dst_dir).unwrap();

    let s1 = src_dir.join("alpha.txt");
    let s2 = src_dir.join("beta.bin");
    let alpha_bytes = "你好 Lyrel cp 双向复制测试\n".as_bytes();
    let beta_bytes: Vec<u8> = (0..4096u32).map(|i| ((i * 17) % 256) as u8).collect();
    std::fs::write(&s1, alpha_bytes).unwrap();
    std::fs::write(&s2, &beta_bytes).unwrap();

    let s1_s = s1.to_string_lossy().into_owned();
    let s2_s = s2.to_string_lossy().into_owned();
    let dst_s = dst_dir.to_string_lossy().into_owned();

    // 1. Multi-file copy succeeds and reports per-file completed + digests in --json.
    let ok = daemon.run_json(&["cp", &s1_s, &s2_s, &dst_s]);
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["preflight_ok"], true);
    let files = ok["files"].as_array().expect("files array");
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["outcome"], "completed");
    assert_eq!(files[0]["bytes_transferred"], alpha_bytes.len() as u64);
    assert_eq!(files[0]["etag"], strong_etag(alpha_bytes));
    assert_eq!(files[1]["outcome"], "completed");
    assert_eq!(files[1]["bytes_transferred"], beta_bytes.len() as u64);
    assert_eq!(files[1]["etag"], strong_etag(&beta_bytes));
    assert_eq!(
        std::fs::read(dst_dir.join("alpha.txt")).unwrap(),
        alpha_bytes
    );
    assert_eq!(std::fs::read(dst_dir.join("beta.bin")).unwrap(), beta_bytes);

    // 2. --no-clobber rejects replacing existing targets before writing anything.
    std::fs::write(&s1, b"updated-alpha").unwrap();
    let no_clobber = daemon.run(&["cp", "--no-clobber", "--json", &s1_s, &dst_s]);
    assert!(
        !no_clobber.status.success(),
        "--no-clobber must exit non-zero when target exists"
    );
    let nc_json: serde_json::Value =
        serde_json::from_slice(&no_clobber.stdout).expect("valid JSON on --no-clobber failure");
    assert_eq!(nc_json["ok"], false);
    assert_eq!(nc_json["preflight_ok"], false);
    assert_eq!(
        std::fs::read(dst_dir.join("alpha.txt")).unwrap(),
        alpha_bytes,
        "--no-clobber must leave existing target untouched"
    );

    // 3. Whole-batch preflight conflict: target 1 is an existing file, target 2
    //    is an existing directory of the same name -> reports second path, exits
    //    non-zero, leaves target 1 with original content and target 2 intact.
    let conflict_dst = temp.path().join("conflict_dst");
    std::fs::create_dir_all(&conflict_dst).unwrap();
    let t1 = conflict_dst.join("alpha.txt");
    let t2 = conflict_dst.join("beta.bin");
    std::fs::write(&t1, b"original-target-one").unwrap();
    std::fs::create_dir(&t2).unwrap();
    std::fs::write(t2.join("sentinel.txt"), b"must-stay").unwrap();

    let conflict_dst_s = conflict_dst.to_string_lossy().into_owned();
    let out = daemon.run(&["cp", "--json", &s1_s, &s2_s, &conflict_dst_s]);
    assert!(
        !out.status.success(),
        "preflight directory conflict must exit non-zero"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("valid JSON on preflight conflict");
    assert_eq!(json["ok"], false);
    assert_eq!(json["preflight_ok"], false);
    let conflicts = json["conflicts"].as_array().expect("conflicts array");
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0]["destination"], t2.to_string_lossy().as_ref());
    assert_eq!(json["files"][0]["outcome"], "not_started");
    assert_eq!(json["files"][1]["outcome"], "not_started");

    // Verify human output also names the conflicting second path.
    let human_out = daemon.run(&["cp", &s1_s, &s2_s, &conflict_dst_s]);
    assert!(!human_out.status.success());
    let human_text = String::from_utf8_lossy(&human_out.stdout);
    assert!(
        human_text.contains(&t2.to_string_lossy().into_owned()),
        "human output must report conflicting path {}: {human_text}",
        t2.display()
    );

    // Target 1 still has its original content; target 2 directory is intact.
    assert_eq!(std::fs::read(&t1).unwrap(), b"original-target-one");
    assert!(t2.is_dir());
    assert_eq!(
        std::fs::read(t2.join("sentinel.txt")).unwrap(),
        b"must-stay"
    );
}

pub(super) fn cp_protocol_transfer_over_real_daemon_control_host(daemon: &Daemon) {
    let temp = tempfile::tempdir().expect("isolated temp dir");
    let local_dir = temp.path().join("local");
    let remote_dir = temp.path().join("remote");
    let dl_dir = temp.path().join("download");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::create_dir_all(&remote_dir).unwrap();
    std::fs::create_dir_all(&dl_dir).unwrap();

    let hello = ControlHello::host_rpc("cp-e2e-fixture", "cp-e2e-fixture");
    let client = Arc::new(
        ControlClient::connect_at(&daemon.control_endpoint(), &hello)
            .expect("connect control client to real daemon"),
    );
    let remote = ControlHost::new(
        HostId::from_connection_key("e2e:daemon"),
        Arc::clone(&client),
    )
    .into_shared();
    let local = LocalHost::new();

    // 1. Upload local -> real ControlHost (daemon) in multiple segments.
    let src1 = local_dir.join("one.bin");
    let src2 = local_dir.join("two.txt");
    let payload1: Vec<u8> = (0..10_000u32).map(|i| ((i * 29) % 256) as u8).collect();
    let payload2 = "远端控制通道传输验证 payload\n".as_bytes();
    std::fs::write(&src1, &payload1).unwrap();
    std::fs::write(&src2, payload2).unwrap();

    let rem1 = remote_dir.join("one.bin");
    let rem2 = remote_dir.join("two.txt");

    let upload_report = copy_batch(
        &*local,
        &*remote,
        &[
            CopyPair {
                source_label: src1.to_string_lossy().into_owned(),
                source_path: src1.clone(),
                destination_label: format!("daemon:{}", rem1.display()),
                destination_path: rem1.clone(),
            },
            CopyPair {
                source_label: src2.to_string_lossy().into_owned(),
                source_path: src2.clone(),
                destination_label: format!("daemon:{}", rem2.display()),
                destination_path: rem2.clone(),
            },
        ],
        CopyOptions {
            no_clobber: false,
            segment_bytes: 2048,
        },
        &CancelToken::default(),
        None,
        false,
    );
    assert!(
        upload_report.succeeded(),
        "upload failed: {upload_report:?}"
    );
    assert_eq!(std::fs::read(&rem1).unwrap(), payload1);
    assert_eq!(std::fs::read(&rem2).unwrap(), payload2);

    // 2. Download real ControlHost (daemon) -> local.
    let dl1 = dl_dir.join("one.bin");
    let dl2 = dl_dir.join("two.txt");
    let download_report = copy_batch(
        &*remote,
        &*local,
        &[
            CopyPair {
                source_label: format!("daemon:{}", rem1.display()),
                source_path: rem1.clone(),
                destination_label: dl1.to_string_lossy().into_owned(),
                destination_path: dl1.clone(),
            },
            CopyPair {
                source_label: format!("daemon:{}", rem2.display()),
                source_path: rem2.clone(),
                destination_label: dl2.to_string_lossy().into_owned(),
                destination_path: dl2.clone(),
            },
        ],
        CopyOptions {
            no_clobber: false,
            segment_bytes: 2048,
        },
        &CancelToken::default(),
        None,
        false,
    );
    assert!(
        download_report.succeeded(),
        "download failed: {download_report:?}"
    );
    assert_eq!(std::fs::read(&dl1).unwrap(), payload1);
    assert_eq!(std::fs::read(&dl2).unwrap(), payload2);

    // 3. Post-reconnect ETag verification over real ControlHost (`OpenReadValidated`).
    let expected_etag = strong_etag(&payload1);
    assert_eq!(
        verify_unknown_target(&*remote, &rem1, &expected_etag),
        UnknownVerification::AlreadyApplied {
            etag: expected_etag.clone()
        }
    );
    let stale_etag = strong_etag(b"stale-content");
    assert!(matches!(
        verify_unknown_target(&*remote, &rem1, &stale_etag),
        UnknownVerification::NeedsRetransmit {
            actual_etag: Some(ref actual)
        } if actual == &expected_etag
    ));

    // 4. Whole-batch preflight over real ControlHost leaves target 1 untouched.
    let bad_dir = remote_dir.join("dir_target.txt");
    std::fs::create_dir(&bad_dir).unwrap();
    let preflight_fail = copy_batch(
        &*local,
        &*remote,
        &[
            CopyPair {
                source_label: src2.to_string_lossy().into_owned(),
                source_path: src2.clone(),
                destination_label: format!("daemon:{}", rem1.display()),
                destination_path: rem1.clone(),
            },
            CopyPair {
                source_label: src1.to_string_lossy().into_owned(),
                source_path: src1.clone(),
                destination_label: format!("daemon:{}", bad_dir.display()),
                destination_path: bad_dir.clone(),
            },
        ],
        CopyOptions::default(),
        &CancelToken::default(),
        None,
        false,
    );
    assert!(!preflight_fail.preflight_ok);
    assert_eq!(
        preflight_fail.summary.files[0].outcome,
        TransferOutcome::NotStarted
    );
    assert_eq!(
        preflight_fail.summary.files[1].outcome,
        TransferOutcome::NotStarted
    );
    assert_eq!(
        std::fs::read(&rem1).unwrap(),
        payload1,
        "target 1 must stay untouched when target 2 fails preflight over ControlHost"
    );

    client.close();
}
