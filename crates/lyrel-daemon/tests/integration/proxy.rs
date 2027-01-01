use lyrel_daemon::atomic_fs::PlatformKind;
use lyrel_daemon::proxy::resolve_proxy_from_env;

#[test]
fn posix_prefers_lowercase_and_forces_loopback_bypass() {
    let env = vec![
        ("HTTP_PROXY", "http://upper.proxy:8080"),
        ("http_proxy", "http://lower.proxy:8080"),
        ("HTTPS_PROXY", "https://upper.secure:8443"),
        ("https_proxy", "https://lower.secure:8443"),
        ("NO_PROXY", "upper.internal"),
        ("no_proxy", "lower.internal"),
    ];
    let resolved = resolve_proxy_from_env(env, PlatformKind::Posix);
    assert!(resolved.ignored.is_empty());
    assert_eq!(
        resolved.config.http_proxy.as_deref(),
        Some("http://lower.proxy:8080/")
    );
    assert_eq!(
        resolved.config.https_proxy.as_deref(),
        Some("https://lower.secure:8443/")
    );
    assert!(resolved.config.should_bypass("http://localhost:6789/ws"));
    assert!(resolved.config.should_bypass("http://127.0.0.1:6789/ws"));
    assert!(resolved.config.should_bypass("http://[::1]:6789/ws"));
    assert!(resolved.config.should_bypass("http://lower.internal/api"));
    assert!(!resolved.config.should_bypass("https://upper.internal/api"));
    assert_eq!(
        resolved.config.proxy_for_url("https://api.example.com/v1"),
        Some("https://lower.secure:8443/")
    );
    assert_eq!(
        resolved.config.proxy_for_url("http://api.example.com/v1"),
        Some("http://lower.proxy:8080/")
    );
}

#[test]
fn windows_is_case_insensitive_and_ignores_invalid_urls_with_redaction() {
    let env = vec![
        ("HtTp_PrOxY", "http://user:super-secret@proxy.corp:3128"),
        ("HtTpS_PrOxY", "socks5://user:top-secret-pw@bad.proxy:1080"),
        ("No_PrOxY", "corp.local, .internal:8443"),
    ];
    let resolved = resolve_proxy_from_env(env, PlatformKind::Windows);
    assert_eq!(
        resolved.config.http_proxy.as_deref(),
        Some("http://user:super-secret@proxy.corp:3128/")
    );
    // Invalid https_proxy falls back to http_proxy, matching Paseo semantics.
    assert_eq!(
        resolved.config.https_proxy.as_deref(),
        Some("http://user:super-secret@proxy.corp:3128/")
    );
    assert_eq!(resolved.ignored.len(), 1);
    let warning = resolved.ignored[0].to_string();
    assert!(warning.to_lowercase().contains("https_proxy"));
    assert!(!warning.contains("top-secret-pw"));
    assert!(!warning.contains("super-secret"));
    // Debug formatting on ProxyConfig must also redact credentials.
    let debug = format!("{:?}", resolved.config);
    assert!(!debug.contains("super-secret"));

    // Loopback always bypassed, plus configured entries (with port scoping).
    assert!(resolved.config.should_bypass("http://127.0.0.1:9999"));
    assert!(resolved.config.should_bypass("http://svc.corp.local/foo"));
    assert!(
        resolved
            .config
            .should_bypass("https://svc.internal:8443/foo")
    );
    assert!(
        !resolved
            .config
            .should_bypass("https://svc.internal:9443/foo")
    );
}

#[test]
fn wildcard_no_proxy_bypasses_all_and_bare_host_defaults_to_http_scheme() {
    let env = vec![("HTTP_PROXY", "proxy.local:8080"), ("NO_PROXY", "*")];
    let resolved = resolve_proxy_from_env(env, PlatformKind::Posix);
    assert_eq!(
        resolved.config.http_proxy.as_deref(),
        Some("http://proxy.local:8080/")
    );
    assert_eq!(
        resolved.config.https_proxy.as_deref(),
        Some("http://proxy.local:8080/")
    );
    assert!(
        resolved
            .config
            .should_bypass("https://anything.example.com/")
    );
    assert_eq!(
        resolved
            .config
            .proxy_for_url("https://anything.example.com/"),
        None
    );
}
