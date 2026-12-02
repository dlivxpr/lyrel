pub use lyrel_protocol::core::web::{LoopbackHost, LoopbackUrl, parse_loopback_url};

pub fn loopback_url_span_at(text: &str, col: usize) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    if col >= chars.len() || chars[col].is_whitespace() {
        return None;
    }

    let mut start = col;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < chars.len() && !chars[end + 1].is_whitespace() {
        end += 1;
    }

    let (start, end, token) = trim_wrapped_token(start, end, &chars);
    let parsed = parse_loopback_url(&token)?;
    (start..=end)
        .contains(&col)
        .then(|| (start, end, parsed.normalized()))
}

fn trim_wrapped_token(start: usize, end: usize, chars: &[char]) -> (usize, usize, String) {
    let mut start = start;
    let mut end = end;
    while start <= end && matches!(chars[end], ')' | ']' | '>' | '\'' | '"' | '}' | ',' | ';') {
        end = end.saturating_sub(1);
    }
    while start <= end && matches!(chars[start], '(' | '[' | '<' | '\'' | '"' | '{') {
        if chars[start] == '['
            && start + 4 <= end
            && chars[start..=start + 4] == ['[', ':', ':', '1', ']']
        {
            break;
        }
        start += 1;
    }
    let token = if start <= end {
        chars[start..=end].iter().collect()
    } else {
        String::new()
    };
    (start, end, token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scheme_loopback_urls() {
        let url = parse_loopback_url("https://localhost:3000/a?b=1#c").unwrap();
        assert_eq!(url.host, LoopbackHost::Localhost);
        assert_eq!(url.port, 3000);
        assert_eq!(url.normalized(), "https://localhost:3000/a?b=1#c");
        assert_eq!(url.origin(), "https://localhost:3000");
        assert_eq!(url.forwarded_origin(49152), "https://127.0.0.1:49152");
        assert_eq!(url.forwarded_url(49152), "https://127.0.0.1:49152/a?b=1#c");

        assert_eq!(
            parse_loopback_url("http://127.0.0.1:8080")
                .unwrap()
                .forward_host(),
            "127.0.0.1"
        );
        assert_eq!(
            parse_loopback_url("http://localhost:8080")
                .unwrap()
                .forward_host(),
            "localhost"
        );
        assert_eq!(
            parse_loopback_url("http://[::1]:5173")
                .unwrap()
                .forward_host(),
            "::1"
        );
    }

    #[test]
    fn parses_bare_loopback_hosts_as_http() {
        assert_eq!(
            parse_loopback_url("localhost:3000/path")
                .unwrap()
                .normalized(),
            "http://localhost:3000/path"
        );
        assert_eq!(
            parse_loopback_url("127.0.0.1:8080?q=1")
                .unwrap()
                .normalized(),
            "http://127.0.0.1:8080?q=1"
        );
    }

    #[test]
    fn rejects_non_loopback_or_ambiguous_tokens() {
        assert!(parse_loopback_url("https://example.com:443").is_none());
        assert!(parse_loopback_url("localhost").is_none());
        assert!(parse_loopback_url("localhost:99999").is_none());
        assert!(parse_loopback_url("ftp://localhost:21").is_none());
        assert!(parse_loopback_url("localhost:3000abc").is_none());
    }

    #[test]
    fn detects_loopback_url_span_in_text() {
        let text = "open (localhost:3000/path), ([::1]:5173) [::1]:5173 now";
        let (start, end, url) = loopback_url_span_at(text, 8).unwrap();
        assert_eq!((start, end), (6, 24));
        assert_eq!(url, "http://localhost:3000/path");
        assert!(loopback_url_span_at(text, 5).is_none());

        let (v6_wrap_start, v6_wrap_end, v6_wrap_url) = loopback_url_span_at(text, 29).unwrap();
        assert_eq!((v6_wrap_start, v6_wrap_end), (29, 38));
        assert_eq!(v6_wrap_url, "http://[::1]:5173");

        let (v6_start, v6_end, v6_url) = loopback_url_span_at(text, 41).unwrap();
        assert_eq!((v6_start, v6_end), (41, 50));
        assert_eq!(v6_url, "http://[::1]:5173");
    }
}
