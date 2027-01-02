use std::io::{BufRead, Write};
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    assert_eq!(args.get(1).map(String::as_str), Some("serve"));
    let stdin = std::io::stdin();
    let mut line = String::new();
    let _ = stdin.lock().read_line(&mut line);
    assert!(
        line.contains("usage/read"),
        "expected usage/read request, got {}",
        line
    );
    let mut out = std::io::stdout();
    writeln!(out, r#"{{"jsonrpc":"2.0","id":1,"result":{{"usage":{{"observedAtMs":1760000000000,"tier":"muse-cli","window":{{"resetsAtMs":1760018000000,"usedPercent":33.0,"windowDurationMins":180}},"weekly":{{"resetsAtMs":1760600000000,"usedPercent":11.0}}}}}}}}"#).unwrap();
    out.flush().unwrap();
}
