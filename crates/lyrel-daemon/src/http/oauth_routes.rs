//! OAuth 2.1 + PKCE discovery and authorization HTTP routes.

use axum::extract::{Request, State};
use axum::response::Response;

use super::AppContext;

pub(crate) fn is_oauth_path(path: &str) -> bool {
    matches!(
        path,
        "/.well-known/oauth-protected-resource"
            | "/.well-known/oauth-protected-resource/mcp"
            | "/.well-known/oauth-authorization-server"
    ) || path == "/oauth"
        || path.starts_with("/oauth/")
}

pub(crate) async fn oauth_http_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    ctx.state
        .mcp_server
        .handle_oauth_http(req, None, false)
        .await
}
