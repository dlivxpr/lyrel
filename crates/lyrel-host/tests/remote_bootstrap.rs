//! Real-process integration tests for automated remote deployment & bootstrap
//! of `lyrel-runtime + lyrel-holder` (including Windows ConPTY unpacking and
//! WSL bundled musl discovery) and connecting [`NextRemoteHost`] to the
//! bootstrapped Runtime.

use std::io::Write as _;

use lyrel_host::install::{asset, checksums, wsl};

/// Builds a valid uncompressed (STORED) ZIP archive from `(name, bytes)` pairs
/// so `package::unpack_flat` (`async_zip`) exercises real ZIP parsing without
/// needing external tools.
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let len = data.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;

        // Local file header
        out.write_all(&0x0403_4b50u32.to_le_bytes()).unwrap();
        out.write_all(&20u16.to_le_bytes()).unwrap(); // version needed
        out.write_all(&0u16.to_le_bytes()).unwrap(); // flags
        out.write_all(&0u16.to_le_bytes()).unwrap(); // method = STORED
        out.write_all(&0u16.to_le_bytes()).unwrap(); // mod time
        out.write_all(&0u16.to_le_bytes()).unwrap(); // mod date
        out.write_all(&crc.to_le_bytes()).unwrap();
        out.write_all(&len.to_le_bytes()).unwrap();
        out.write_all(&len.to_le_bytes()).unwrap();
        out.write_all(&name_len.to_le_bytes()).unwrap();
        out.write_all(&0u16.to_le_bytes()).unwrap(); // extra len
        out.write_all(name_bytes).unwrap();
        out.write_all(data).unwrap();

        // Central directory header
        central.write_all(&0x0201_4b50u32.to_le_bytes()).unwrap();
        central.write_all(&20u16.to_le_bytes()).unwrap(); // version made by
        central.write_all(&20u16.to_le_bytes()).unwrap(); // version needed
        central.write_all(&0u16.to_le_bytes()).unwrap(); // flags
        central.write_all(&0u16.to_le_bytes()).unwrap(); // method = STORED
        central.write_all(&0u16.to_le_bytes()).unwrap(); // mod time
        central.write_all(&0u16.to_le_bytes()).unwrap(); // mod date
        central.write_all(&crc.to_le_bytes()).unwrap();
        central.write_all(&len.to_le_bytes()).unwrap();
        central.write_all(&len.to_le_bytes()).unwrap();
        central.write_all(&name_len.to_le_bytes()).unwrap();
        central.write_all(&0u16.to_le_bytes()).unwrap(); // extra len
        central.write_all(&0u16.to_le_bytes()).unwrap(); // comment len
        central.write_all(&0u16.to_le_bytes()).unwrap(); // disk start
        central.write_all(&0u16.to_le_bytes()).unwrap(); // internal attrs
        central.write_all(&0u32.to_le_bytes()).unwrap(); // external attrs
        central.write_all(&offset.to_le_bytes()).unwrap();
        central.write_all(name_bytes).unwrap();
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    // End of central directory
    out.write_all(&0x0605_4b50u32.to_le_bytes()).unwrap();
    out.write_all(&0u16.to_le_bytes()).unwrap();
    out.write_all(&0u16.to_le_bytes()).unwrap();
    out.write_all(&count.to_le_bytes()).unwrap();
    out.write_all(&count.to_le_bytes()).unwrap();
    out.write_all(&cd_size.to_le_bytes()).unwrap();
    out.write_all(&cd_offset.to_le_bytes()).unwrap();
    out.write_all(&0u16.to_le_bytes()).unwrap();
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[test]
fn wsl_bundled_musl_discovery_and_validation() {
    assert!(wsl::validate_distro("Ubuntu-24.04").is_ok());
    assert!(wsl::validate_distro("").is_err());
    assert!(wsl::validate_distro("-bad").is_err());

    let dir = tempfile::tempdir().unwrap();
    let asset_name = asset::next_runtime_asset(asset::ASSET_LINUX_X86_64).unwrap();
    let zip_bytes = build_stored_zip(&[
        ("lyrel-runtime", b"elf-runtime"),
        ("lyrel-holder", b"elf-holder"),
        ("LICENSE.txt", b"Apache-2.0"),
    ]);
    let manifest = format!(
        "{}  {asset_name}\n",
        checksums::hex(&checksums::sha256(&zip_bytes))
    );
    std::fs::write(dir.path().join(asset_name), &zip_bytes).unwrap();
    std::fs::write(dir.path().join(asset::CHECKSUMS_ASSET), &manifest).unwrap();

    let bundled = wsl::BundledNextBinary::in_dirs(vec![dir.path().to_path_buf()]);
    let found = bundled.locate(asset_name).expect("locate bundled musl zip");
    assert_eq!(found, dir.path().join(asset_name));
}

#[cfg(windows)]
mod windows_bootstrap {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use lyrel_host::install::{
        AssetFetcher, ExecOutput, NextDeployer, RemoteOps, RemotePlatform, RemoteStat,
        WINDOWS_NAMES, asset, checksums, wsl,
    };
    use lyrel_host::{Host, HostId, NextRemoteHost};

    use super::build_stored_zip;

    fn sibling_bin(name: &str) -> PathBuf {
        let bin_name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        if let Ok(exe) = std::env::current_exe() {
            for ancestor in exe.ancestors().skip(1) {
                let candidate = ancestor.join(&bin_name);
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        for profile in ["debug", "release"] {
            if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
                let candidate = Path::new(&target_dir).join(profile).join(&bin_name);
                if candidate.is_file() {
                    return candidate;
                }
            }
            let candidate = workspace_root.join("target").join(profile).join(&bin_name);
            if candidate.is_file() {
                return candidate;
            }
        }
        panic!("expected {name} binary (build with `-p lyrel-runtime -p lyrel-holder` first)");
    }

    struct MapFetcher {
        files: HashMap<String, Vec<u8>>,
    }

    impl AssetFetcher for MapFetcher {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            self.files
                .get(url)
                .cloned()
                .ok_or_else(|| format!("404 {url}"))
        }
    }

    /// Real-process `RemoteOps` backed by the local OS filesystem and real shell
    /// execution (simulating an authenticated SSH host's SFTP + exec channels).
    struct LocalProcessRemoteOps {
        home_sftp: String,
    }

    impl LocalProcessRemoteOps {
        fn new(home_dir: &Path) -> Self {
            let s = home_dir.to_string_lossy().replace('\\', "/");
            let sftp = if s.starts_with('/') {
                s
            } else {
                format!("/{s}")
            };
            Self { home_sftp: sftp }
        }

        fn to_native(&self, sftp_path: &str) -> PathBuf {
            PathBuf::from(
                asset::windows_native_path(sftp_path).unwrap_or_else(|| sftp_path.to_string()),
            )
        }

        fn exec_shell(cmd: &str) -> Result<ExecOutput, String> {
            let out = Command::new("cmd.exe")
                .args(["/d", "/s", "/c", cmd])
                .stdin(Stdio::null())
                .output()
                .map_err(|e| e.to_string())?;
            Ok(ExecOutput {
                status: out.status.code().map(|c| c as u32),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            })
        }
    }

    impl RemoteOps for LocalProcessRemoteOps {
        fn home_dir(&self) -> Result<String, String> {
            Ok(self.home_sftp.clone())
        }

        fn run(&self, cmd: &str) -> Result<ExecOutput, String> {
            Self::exec_shell(cmd)
        }

        fn spawn_detached(&self, cmd: &str) -> Result<(), String> {
            let out = Self::exec_shell(cmd)?;
            if !out.success() {
                return Err(out.failure_reason());
            }
            Ok(())
        }

        fn stat(&self, path: &str) -> Result<Option<RemoteStat>, String> {
            let native = self.to_native(path);
            match std::fs::metadata(&native) {
                Ok(meta) => Ok(Some(RemoteStat {
                    size: meta.len(),
                    mode: if meta.is_dir() { 0o040755 } else { 0o100755 },
                    is_dir: meta.is_dir(),
                })),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        }

        fn mkdir(&self, path: &str) -> Result<(), String> {
            let native = self.to_native(path);
            std::fs::create_dir_all(&native).map_err(|e| e.to_string())
        }

        fn chmod(&self, _path: &str, _mode: u32) -> Result<(), String> {
            Ok(())
        }

        fn put(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
            let native = self.to_native(path);
            if let Some(parent) = native.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&native, bytes).map_err(|e| e.to_string())
        }

        fn rename(&self, from: &str, to: &str) -> Result<(), String> {
            let from_native = self.to_native(from);
            let to_native = self.to_native(to);
            std::fs::rename(from_native, to_native).map_err(|e| e.to_string())
        }

        fn remove_file(&self, path: &str) -> Result<(), String> {
            std::fs::remove_file(self.to_native(path)).map_err(|e| e.to_string())
        }

        fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>, String> {
            let native = self.to_native(path);
            let rd = match std::fs::read_dir(&native) {
                Ok(rd) => rd,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            let mut names = Vec::new();
            for entry in rd {
                let entry = entry.map_err(|e| e.to_string())?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            Ok(Some(names))
        }
    }

    #[test]
    fn remote_next_bootstrap_unpacks_conpty_launches_runtime_and_serves_next_remote_host() {
        let runtime_bin = sibling_bin("lyrel-runtime");
        let holder_bin = sibling_bin("lyrel-holder");
        let runtime_bytes = std::fs::read(&runtime_bin).unwrap();
        let holder_bytes = std::fs::read(&holder_bin).unwrap();

        // Locate pinned ConPTY files beside target/debug or in .conpty/
        let conpty_src = lyrel_conpty::runtime_directory(runtime_bin.parent().unwrap());
        let conpty_dll = std::fs::read(conpty_src.join("conpty.dll"))
            .or_else(|_| {
                let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap();
                std::fs::read(root.join(".conpty/build/native/runtimes/win-x64/native/conpty.dll"))
            })
            .unwrap_or_else(|_| b"conpty-dll-placeholder".to_vec());
        let open_console = std::fs::read(conpty_src.join("OpenConsole.exe"))
            .or_else(|_| {
                let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap();
                std::fs::read(
                    root.join(".conpty/build/native/runtimes/win-x64/native/OpenConsole.exe"),
                )
            })
            .unwrap_or_else(|_| b"openconsole-placeholder".to_vec());
        let license_conpty = b"MIT ConPTY License".to_vec();
        let license_txt = b"Apache-2.0".to_vec();

        let zip_bytes = build_stored_zip(&[
            (WINDOWS_NAMES[0], &runtime_bytes),
            (WINDOWS_NAMES[1], &holder_bytes),
            (WINDOWS_NAMES[2], &license_txt),
            (WINDOWS_NAMES[3], &conpty_dll),
            (WINDOWS_NAMES[4], &open_console),
            (WINDOWS_NAMES[5], &license_conpty),
        ]);

        let version = "0.5.6-test";
        let next_asset = asset::next_runtime_asset(asset::ASSET_WINDOWS_X86_64).unwrap();
        let checksums_txt = format!(
            "{}  {next_asset}\n",
            checksums::hex(&checksums::sha256(&zip_bytes))
        );

        let mut files = HashMap::new();
        files.insert(
            asset::download_url(version, asset::CHECKSUMS_ASSET),
            checksums_txt.into_bytes(),
        );
        files.insert(asset::download_url(version, next_asset), zip_bytes);
        let fetcher = MapFetcher { files };

        let fake_home = tempfile::tempdir().unwrap();
        let ops = LocalProcessRemoteOps::new(fake_home.path());
        let deployer = NextDeployer::new(&ops, "win-remote-test")
            .with_version(version)
            .with_bundled(wsl::BundledNextBinary::in_dirs(Vec::new()));

        let deployed = deployer
            .ensure(&fetcher)
            .expect("bootstrap Next Runtime + Holder + ConPTY");
        assert_eq!(deployed.platform, RemotePlatform::Windows);
        assert!(deployed.installed_fresh);
        assert!(Path::new(&deployed.runtime_path).is_file());
        assert!(Path::new(&deployed.holder_path).is_file());
        let release_dir = Path::new(&deployed.runtime_path).parent().unwrap();
        let conpty_deployed = lyrel_conpty::runtime_directory(release_dir);
        assert!(conpty_deployed.join("conpty.dll").is_file());
        assert!(conpty_deployed.join("OpenConsole.exe").is_file());
        assert!(conpty_deployed.join("LICENSE-ConPTY.txt").is_file());

        // Connect NextRemoteHost directly to the freshly bootstrapped Runtime!
        let state_path = PathBuf::from(&deployed.state_dir);
        let host = NextRemoteHost::connect_runtime(
            HostId::from_connection_key("bootstrapped-win"),
            &state_path,
        )
        .expect("connect NextRemoteHost to bootstrapped runtime");

        let probe_file = fake_home.path().join("bootstrapped.txt");
        host.write_file(&probe_file, b"bootstrapped-ok").unwrap();
        assert_eq!(
            host.read_file(&probe_file, 1024).unwrap(),
            b"bootstrapped-ok"
        );

        // Re-running ensure() is idempotent (already installed & running)
        let second = deployer.ensure(&fetcher).expect("idempotent ensure");
        assert!(!second.installed_fresh);
        assert_eq!(second.runtime_path, deployed.runtime_path);

        // Gracefully shut down the bootstrapped runtime so temp dir cleans up cleanly.
        let mut client = lyrel_client::PushClient::connect(&state_path).unwrap();
        let _ = client.request(lyrel_wire::terminal::ClientRequest::Shutdown);
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}
