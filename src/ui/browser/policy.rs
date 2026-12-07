//! Where one browser address may go (#391). The policy is a pure function of
//! the URL string — no surface, no platform — so the allow/deny rules that
//! keep the preview inside the app flow are testable on their own and shared
//! by every host.
//!
//! Supported top-level routes are HTTP, HTTPS and the built-in blank page
//! (#382). Local file and executable URL schemes, and anything else the app
//! does not route, are denied before a host ever sees them; an external
//! protocol request reaches the OS only through the explicit user action on
//! the page chrome, never through navigation.

/// What one address is allowed to do inside the Side Panel preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// An ordinary page load — `http:`, `https:`.
    Load,
    /// The built-in blank page. Hosts treat it specially where the platform
    /// needs a spelled page (a static host HTML on macOS); `about:blank`
    /// answers on both.
    Blank,
    /// Not a route the preview takes. The navigation is cancelled and the
    /// reason is logged; nothing leaves the app.
    Deny,
}

/// The scheme separator every absolute URL spells; anything without it is
/// typed input, not a scheme claim.
const SCHEME_SEP: &str = "://";

/// Classifies one address for the browser surface.
///
/// The route itself is [`lyrel_foundation::core::web::classify`], shared with
/// the CLI and runtime that validate an agent's preview request; this wrapper
/// only names the GUI's own type.
pub(crate) fn classify(address: &str) -> Route {
    match lyrel_foundation::core::web::classify(address) {
        lyrel_foundation::core::web::WebRoute::Load => Route::Load,
        lyrel_foundation::core::web::WebRoute::Blank => Route::Blank,
        lyrel_foundation::core::web::WebRoute::Deny => Route::Deny,
    }
}

/// Canonical loopback origin, including the effective port. Native engines
/// normalize the hostname before making requests, so the guard must too.
pub(crate) fn loopback_origin(address: &str) -> Option<String> {
    let url = url::Url::parse(address).ok()?;
    let port = match url.scheme() {
        "http" => url.port().unwrap_or(80),
        "https" => url.port().unwrap_or(443),
        _ => return None,
    };
    let host = url.host()?;
    let local = match host {
        url::Host::Domain(host) => {
            let host = host.trim_end_matches('.');
            host == "localhost" || host.ends_with(".localhost")
        }
        url::Host::Ipv4(ip) => ip.is_loopback() || ip.is_unspecified(),
        url::Host::Ipv6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|ip| ip.is_loopback() || ip.is_unspecified())
        }
    };
    local.then(|| format!("{}://{host}:{port}", url.scheme()))
}

/// Whether `address` spells the built-in blank page.
pub(crate) fn is_blank(address: &str) -> bool {
    lyrel_foundation::core::web::is_blank(address)
}

/// Completes what the user typed into an absolute URL the surface can load.
/// A bare host or host:port becomes `http://…`; an allowed absolute URL is
/// returned as typed; an explicit denied scheme returns `None`; ordinary
/// search text falls back to Bing search.
pub(crate) fn complete_typed(input: &str) -> Option<String> {
    let typed = input.trim();
    if typed.is_empty() {
        return None;
    }
    if is_blank(typed) {
        return Some("about:blank".to_string());
    }
    match classify(typed) {
        Route::Load => Some(typed.to_string()),
        Route::Blank => Some("about:blank".to_string()),
        Route::Deny => {
            // Explicit schemes rejected by policy (file://, ftp://, vscode://,
            // javascript:, data:, etc.) stay denied rather than turning into a
            // web search.
            if typed.contains(SCHEME_SEP) || has_denied_colon_scheme(typed) {
                return None;
            }
            let candidate = typed.strip_prefix("//").unwrap_or(typed);
            if looks_like_url_host(candidate) {
                return Some(format!("http://{candidate}"));
            }
            Some(bing_search_url(typed))
        }
    }
}

fn has_denied_colon_scheme(typed: &str) -> bool {
    let Some((scheme, _)) = typed.split_once(':') else {
        return false;
    };
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "file"
            | "ftp"
            | "data"
            | "javascript"
            | "blob"
            | "about"
            | "mailto"
            | "tel"
            | "chrome"
            | "edge"
    )
}

fn looks_like_url_host(candidate: &str) -> bool {
    if candidate.is_empty() || candidate.chars().any(char::is_whitespace) {
        return false;
    }
    let authority = candidate.split(['/', '?', '#']).next().unwrap_or(candidate);
    if authority.is_empty() {
        return false;
    }
    let host = if authority.starts_with('[') {
        authority.split(']').next().unwrap_or(authority)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    if host.eq_ignore_ascii_case("localhost") || host.starts_with('[') {
        return true;
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
}

fn bing_search_url(query: &str) -> String {
    let mut url = url::Url::parse("https://www.bing.com/search").expect("valid static Bing URL");
    url.query_pairs_mut().append_pair("q", query);
    url.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_and_https_load() {
        assert_eq!(classify("http://example.com"), Route::Load);
        assert_eq!(classify("https://example.com/x?y=1"), Route::Load);
        assert_eq!(classify("HTTP://EXAMPLE.COM"), Route::Load);
    }

    #[test]
    fn blank_is_the_builtin_page() {
        assert_eq!(classify("about:blank"), Route::Blank);
        assert_eq!(classify(""), Route::Blank);
        assert_eq!(classify("   "), Route::Blank);
    }

    #[test]
    fn file_executable_and_custom_schemes_are_denied() {
        for denied in [
            "file:///etc/passwd",
            "file:///C:/Windows/system32/cmd.exe",
            "ftp://example.com/x",
            "data:text/html,<script>1</script>",
            "javascript:alert(1)",
            "vscode://file/x",
            "lyrel://anything",
            "http://",
        ] {
            assert_eq!(classify(denied), Route::Deny, "{denied} must not load");
        }
    }

    #[test]
    fn schemeless_input_is_denied_at_the_surface() {
        // The address bar completes these before the surface sees them.
        assert_eq!(classify("localhost:3000"), Route::Deny);
        assert_eq!(classify("example.com/path"), Route::Deny);
    }

    #[test]
    fn typed_input_completes_to_http() {
        assert_eq!(
            complete_typed("localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            complete_typed("example.com/path").as_deref(),
            Some("http://example.com/path")
        );
        assert_eq!(
            complete_typed("https://example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            complete_typed("about:blank").as_deref(),
            Some("about:blank")
        );
        assert_eq!(complete_typed(""), None);
        assert_eq!(complete_typed("file:///etc/passwd"), None);
        assert_eq!(complete_typed("javascript:alert(1)"), None);
        assert_eq!(complete_typed("data:text/html,hi"), None);
        assert_eq!(
            complete_typed("a b").as_deref(),
            Some("https://www.bing.com/search?q=a+b")
        );
        assert_eq!(
            complete_typed("rust gpui").as_deref(),
            Some("https://www.bing.com/search?q=rust+gpui")
        );
        assert_eq!(
            complete_typed("前端 调试").as_deref(),
            Some("https://www.bing.com/search?q=%E5%89%8D%E7%AB%AF+%E8%B0%83%E8%AF%95")
        );
    }
}
