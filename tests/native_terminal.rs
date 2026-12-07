#[cfg(any(target_os = "macos", target_os = "windows"))]
#[path = "native_terminal/cases.rs"]
mod cases;

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn main() -> std::process::ExitCode {
    cases::run_fixture().unwrap_or_else(|| lyrel::run_native_terminal_tests(cases::native_cases()))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn main() {}
