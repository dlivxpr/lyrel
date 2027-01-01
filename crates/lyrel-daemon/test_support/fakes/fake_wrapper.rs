use std::env;
use std::process::{Command, Stdio};

pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        std::process::exit(2);
    }
    let mut cmd = Command::new(&args[0]);
    cmd.args(&args[1..])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let status = cmd.status().expect("wrapper exec failed");
    std::process::exit(status.code().unwrap_or(1));
}
