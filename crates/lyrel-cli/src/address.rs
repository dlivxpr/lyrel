pub const ENV_PANE: &str = "LYREL_PANE";
pub const ENV_WS: &str = "LYREL_WS";
/// The server's config dir, not a socket path — the server publishes the
/// directory so both endpoints resolve through lyrel_protocol's own derivation
/// rather than a second one here. Inherited by this process, so
/// `ControlClient::connect` / `PaneClient::local` already land on the right
/// server without the CLI touching a path at all.
pub const ENV_CONFIG_DIR: &str = "LYREL_CONFIG_DIR";

#[derive(Debug, Clone, Default)]
pub struct Context {
    pub pane: Option<String>,
    pub ws: Option<String>,
    pub config_dir: Option<String>,
}

impl Context {
    pub fn from_env() -> Context {
        Context {
            pane: std::env::var(ENV_PANE).ok().filter(|v| !v.is_empty()),
            ws: std::env::var(ENV_WS).ok().filter(|v| !v.is_empty()),
            config_dir: std::env::var(ENV_CONFIG_DIR).ok().filter(|v| !v.is_empty()),
        }
    }

    /// Context scoped to the target machine. When `-m <machine>` is set,
    /// `$LYREL_PANE` and `$LYREL_WS` belong to the local terminal shell rather
    /// than the remote daemon, so they must not supply implicit targets or
    /// own-pane identity. `$LYREL_CONFIG_DIR` still locates the local router.
    pub fn for_machine(&self, machine: Option<&str>) -> Context {
        match machine {
            Some(_) => Context {
                pane: None,
                ws: None,
                config_dir: self.config_dir.clone(),
            },
            None => self.clone(),
        }
    }
}
