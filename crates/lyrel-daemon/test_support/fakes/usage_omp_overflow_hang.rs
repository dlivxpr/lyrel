use std::io::Write;
pub fn run() {
    let mut out = std::io::stdout();
    let buf = vec![b'x'; 65536];
    let _ = out.write_all(&buf);
    let _ = out.flush();
    std::thread::sleep(std::time::Duration::from_secs(30));
}
