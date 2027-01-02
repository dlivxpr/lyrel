use std::io::Write;
pub fn run() {
    let mode = std::env::var("FAKE_OMP_MODE").unwrap_or_else(|_| "ok".to_owned());
    match mode.as_str() {
        "sleep" => {
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
        "big_stdout" => {
            let chunk = vec![b'a'; 64 * 1024];
            let mut out = std::io::stdout();
            for _ in 0..80 {
                if out.write_all(&chunk).is_err() {
                    break;
                }
            }
        }
        _ => {
            println!(
                r#"{{"generatedAt":"2026-12-27T12:00:00Z","reports":[{{"provider":"openai","limits":[{{"id":"5h","label":"5-hour","scope":{{"shared":true}},"amount":{{"usedFraction":0.42}},"window":{{"durationSeconds":18000,"resetsAt":"2026-12-27T17:00:00Z"}}}}]}}],"accountsWithoutUsage":[{{"provider":"demo","email":"a@b.c"}}]}}"#
            );
        }
    }
}
