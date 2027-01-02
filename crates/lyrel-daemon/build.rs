//! Build script embedding a prebuilt self-hosted Web bundle when `LYREL_EMBED_WEB_DIR` is set,
//! or generating a minimal valid self-hosted SPA shell fallback so `lyrel daemon` serves a real
//! `200` web interface out of the box without requiring Node.js at runtime.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=LYREL_EMBED_WEB_DIR");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set"));
    let out_file = out_dir.join("embedded_web_assets.rs");

    let configured = env::var("LYREL_EMBED_WEB_DIR")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let code = if let Some(dir_str) = configured {
        let dir = PathBuf::from(&dir_str);
        if !dir.is_dir() {
            panic!(
                "LYREL_EMBED_WEB_DIR '{}' is not an existing directory",
                dir.display()
            );
        }
        let index_path = dir.join("index.html");
        if !index_path.is_file() {
            panic!(
                "LYREL_EMBED_WEB_DIR '{}' must contain index.html",
                dir.display()
            );
        }
        let canon_root = fs::canonicalize(&dir).expect("canonicalize LYREL_EMBED_WEB_DIR");
        let mut files = Vec::new();
        collect_files(&canon_root, &canon_root, &mut files);
        files.sort_by(|a, b| a.0.cmp(&b.0));

        let mut buf = String::new();
        buf.push_str("pub const EMBEDDED_WEB_IS_FALLBACK: bool = false;\n");
        buf.push_str("pub static EMBEDDED_WEB_FILES: &[(&str, &[u8])] = &[\n");
        for (rel, abs) in files {
            println!("cargo:rerun-if-changed={}", abs.display());
            let _ = writeln!(buf, "    ({rel:?}, include_bytes!({:?})),", abs.as_os_str());
        }
        buf.push_str("];\n");
        buf
    } else {
        generate_fallback_assets()
    };

    fs::write(&out_file, code).expect("write embedded_web_assets.rs");
}

fn collect_files(root: &Path, current: &Path, out: &mut Vec<(String, PathBuf)>) {
    let entries = match fs::read_dir(current) {
        Ok(e) => e,
        Err(err) => panic!("failed to read {}: {err}", current.display()),
    };
    for entry in entries {
        let entry = entry.expect("dir entry");
        let file_type = entry.file_type().expect("file_type");
        // Never follow symlinks while embedding build assets.
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_files(root, &path, out);
        } else if file_type.is_file() {
            // Skip precompressed siblings when the corresponding uncompressed asset exists.
            if let Some(file_name) = path.file_name().and_then(|n| n.to_str())
                && let Some(uncompressed) = file_name
                    .strip_suffix(".br")
                    .or_else(|| file_name.strip_suffix(".gz"))
                && !uncompressed.is_empty()
                && path.with_file_name(uncompressed).is_file()
            {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .expect("path inside root")
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel, path));
        }
    }
}

fn generate_fallback_assets() -> String {
    let index_html = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Lyrel</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  <link rel="stylesheet" href="/assets/app.css" />
</head>
<body>
  <main id="app" class="shell">
    <section class="card">
      <h1>Lyrel Daemon</h1>
      <p>Self-hosted web interface fallback is running. Provide <code>--web-dir</code> or build with <code>LYREL_EMBED_WEB_DIR</code> to serve the full NSH web bundle.</p>
      <p id="status" class="status">Checking daemon health...</p>
    </section>
  </main>
  <script type="module" src="/assets/app.js"></script>
</body>
</html>
"#;

    let app_css = r#":root { color-scheme: light dark; font-family: system-ui, -apple-system, sans-serif; }
body { margin: 0; min-height: 100vh; display: grid; place-items: center; background: #0f1115; color: #f3f4f6; }
.shell { width: min(36rem, calc(100vw - 2rem)); }
.card { border: 1px solid #2b303b; border-radius: 12px; padding: 1.5rem; background: #161920; }
h1 { margin: 0 0 0.75rem; font-size: 1.375rem; }
p { margin: 0.5rem 0; line-height: 1.5; color: #c7ccd6; }
code { background: #232833; padding: 0.1rem 0.35rem; border-radius: 4px; color: #e5e7eb; }
.status { margin-top: 1rem; font-size: 0.9rem; color: #f2927a; }
"#;

    let app_js = r#"const el = document.getElementById("status");
if (el) {
  fetch("/healthz")
    .then((r) => (r.ok ? r.json() : Promise.reject(new Error(`HTTP ${r.status}`))))
    .then((data) => { el.textContent = `Healthy (serverId: ${data.serverId ?? "unknown"})`; })
    .catch((err) => { el.textContent = `Health check failed: ${err.message}`; });
}
"#;

    let favicon_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><defs><linearGradient id="bg" x1="0" y1="0" x2="32" y2="32" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#FF6E4A"/><stop offset="55%" stop-color="#D93E46"/><stop offset="100%" stop-color="#9E223F"/></linearGradient></defs><rect width="32" height="32" rx="7" fill="url(#bg)"/><path d="M7.5 23.2 C11.2 25 15.8 21.8 18.2 15.8 C19.8 11.4 19.6 7.8 17.2 6.8 C14.8 5.8 12.2 8 11.8 12 C11.2 17.2 13.8 22.8 18.2 24.4 C20.8 25.4 23.2 24.6 24.6 22.8" stroke="#FFFDF9" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/></svg>"##;

    format!(
        "pub const EMBEDDED_WEB_IS_FALLBACK: bool = true;\n\
         pub static EMBEDDED_WEB_FILES: &[(&str, &[u8])] = &[\n\
             (\"index.html\", {index_html:?}.as_bytes()),\n\
             (\"assets/app.css\", {app_css:?}.as_bytes()),\n\
             (\"assets/app.js\", {app_js:?}.as_bytes()),\n\
             (\"favicon.svg\", {favicon_svg:?}.as_bytes()),\n\
         ];\n"
    )
}
