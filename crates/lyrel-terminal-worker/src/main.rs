//! Standalone entrypoint for `lyrel-terminal-worker` (`--launch` and `--serve --record-id`).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(msg) = lyrel_terminal_worker::dispatch_cli(&args) {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}
