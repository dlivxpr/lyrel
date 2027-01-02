//! Local owner IPC client over POSIX Unix domain sockets or Windows Named Pipes.

#![cfg(not(target_arch = "wasm32"))]

use serde_json::Value;

/// Sends a newline-delimited JSON request to a local owner IPC endpoint (UDS or Named Pipe).
pub fn send_local_ipc_json(endpoint: &str, request: &Value) -> Result<Value, String> {
    use std::io::{BufRead, BufReader, Write};

    let payload = serde_json::to_vec(request)
        .map_err(|err| format!("failed to serialize local IPC request: {err}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(endpoint)
            .map_err(|err| format!("failed to connect to UDS '{endpoint}': {err}"))?;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
        stream
            .write_all(&payload)
            .and_then(|()| stream.write_all(b"\n"))
            .and_then(|()| stream.flush())
            .map_err(|err| format!("failed to write UDS request: {err}"))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|err| format!("failed to read UDS response: {err}"))?;
        if line.trim().is_empty() {
            return Err("local UDS closed before replying".to_owned());
        }
        serde_json::from_str(line.trim_end())
            .map_err(|err| format!("invalid UDS JSON response: {err}"))
    }

    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::time::{Duration, Instant};

        fn is_transient_pipe_err(err: &std::io::Error) -> bool {
            matches!(err.raw_os_error(), Some(2 | 109 | 231 | 232 | 233))
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut file = match OpenOptions::new().read(true).write(true).open(endpoint) {
                Ok(f) => f,
                Err(err) if is_transient_pipe_err(&err) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                Err(err) => {
                    return Err(format!(
                        "failed to connect to named pipe '{endpoint}': {err}"
                    ));
                }
            };
            if let Err(err) = file
                .write_all(&payload)
                .and_then(|()| file.write_all(b"\n"))
                .and_then(|()| file.flush())
            {
                if is_transient_pipe_err(&err) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                return Err(format!("failed to write named pipe request: {err}"));
            }
            let mut reader = BufReader::new(file);
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(_) if line.trim().is_empty() && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                Ok(_) if line.trim().is_empty() => {
                    return Err("local named pipe closed before replying".to_owned());
                }
                Ok(_) => {
                    return serde_json::from_str(line.trim_end())
                        .map_err(|err| format!("invalid named pipe JSON response: {err}"));
                }
                Err(err) if is_transient_pipe_err(&err) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                Err(err) => {
                    return Err(format!("failed to read named pipe response: {err}"));
                }
            }
        }
    }
}
