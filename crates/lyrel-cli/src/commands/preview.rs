use std::path::Path;

use anyhow::{Result, bail};
use lyrel_foundation::core::web::{self, PreviewTarget};
use serde_json::json;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::PreviewArgs;
use crate::runtime_client;

/// Request a Side Panel preview via Next v4 `lyrel-runtime` (`Command::Preview`).
pub(super) fn preview(
    args: PreviewArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let target = web::parse_preview_target(&args.url).map_err(anyhow::Error::msg)?;
    let (req_url, req_file, target_label) = match &target {
        PreviewTarget::Url(url) => (url.clone(), None, url.clone()),
        PreviewTarget::HtmlFile(path) => (String::new(), Some(path.clone()), path.clone()),
    };

    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let block = args
        .pane
        .as_deref()
        .and_then(|raw| uuid::Uuid::parse_str(raw.trim()).ok())
        .or_else(|| runtime_client::resolve_block_id(None).ok());
    let workspace = runtime_client::resolve_workspace_id(&mut client, None, ctx.ws.as_deref()).ok();

    let delivered = client.preview(workspace, block, req_url, req_file)?;
    if !delivered {
        bail!("no lyrel window is attached to show the preview — open a desktop window and retry");
    }

    let payload = match target {
        PreviewTarget::Url(url) => json!({
            "workspace": workspace,
            "block": block,
            "url": url,
            "delivered": true,
        }),
        PreviewTarget::HtmlFile(file) => json!({
            "workspace": workspace,
            "block": block,
            "file": file,
            "delivered": true,
        }),
    };
    report(format!("preview requested — {target_label}"), payload)
}

#[cfg(test)]
mod tests {
    use lyrel_foundation::core::web::{PreviewTarget, parse_preview_target};

    #[test]
    fn preview_rejects_non_html_and_unsafe_schemes() {
        for rejected in [
            "file:///etc/passwd",
            ".env",
            "src/main.rs",
            "javascript:alert(1)",
            "data:text/html,<h1>hi</h1>",
        ] {
            assert!(parse_preview_target(rejected).is_err(), "{rejected}");
        }
        assert!(matches!(
            parse_preview_target("http://localhost:5173/app").unwrap(),
            PreviewTarget::Url(_)
        ));
        assert!(matches!(
            parse_preview_target("dist/index.html").unwrap(),
            PreviewTarget::HtmlFile(_)
        ));
    }
}
