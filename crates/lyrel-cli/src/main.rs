//! Single multi-role `lyrel` binary entrypoint.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(lyrel_cli::run_cli(&args));
}
