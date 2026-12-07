#[cfg(any(target_os = "macos", target_os = "windows"))]
#[path = "native_markdown/cases.rs"]
mod cases;

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn main() -> std::process::ExitCode {
    lyrel::run_native_markdown_tests(cases::native_cases())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn main() {}
