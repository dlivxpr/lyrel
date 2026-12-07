//! The daemon round trips an [`SftpRoute`] names. The route value lives in
//! `lyrel_ui_base::route` with the other shared route values; this adapter owns
//! the network submission — workspace request when the workspace carries
//! connection details, pane request otherwise — and the wire-error wording
//! the SFTP panel surfaces unchanged.

use crate::legacy_terminal::RemoteTerminal;
use std::sync::{Arc, Mutex};

use lyrel_core::daemon::protocol::{
    DaemonMsg, NativeSshSpec, SftpEntry, SftpJobProgress, SftpOp, SftpOpResult, SftpTransferSpec,
    WorkspaceOp,
};
use lyrel_core::daemon::ssh::{SshConnection, SshManager, sftp::SftpManager};
use lyrel_ui_base::i18n::{L10nKey, t_fmt};
use crate::legacy_terminal::route::SftpRoute;

/// A Files session can use the existing pane transport, or authenticate a
/// file-only connection for a Next SSH terminal.
#[derive(Clone)]
pub enum SftpEndpoint {
    Pane(SftpRoute),
    Bare(Arc<BareSftp>),
}

pub struct BareSftp {
    pane: u64,
    spec: Box<NativeSshSpec>,
    connection: Mutex<Option<Arc<SshConnection>>>,
}

impl From<SftpRoute> for SftpEndpoint {
    fn from(route: SftpRoute) -> Self {
        Self::Pane(route)
    }
}

impl SftpEndpoint {
    pub fn bare(pane: u64, spec: Box<NativeSshSpec>) -> Self {
        Self::Bare(Arc::new(BareSftp {
            pane,
            spec,
            connection: Mutex::new(None),
        }))
    }

    pub fn connection_key(&self) -> String {
        match self {
            Self::Pane(route) => route.connection_key(),
            Self::Bare(bare) => format!("sftp-next:{}", bare.spec.connection_key()),
        }
    }

    pub fn workspace(&self) -> Option<&crate::legacy_terminal::route::PaneWorkspace> {
        match self {
            Self::Pane(route) => route.workspace(),
            Self::Bare(_) => None,
        }
    }

    pub fn list(&self, path: &str) -> Result<Vec<SftpEntry>, String> {
        match self {
            Self::Pane(route) => SftpClient::list(route, path),
            Self::Bare(bare) => SftpManager::global().list(&bare.connection()?, path),
        }
    }

    pub fn op(&self, op: SftpOp) -> SftpOpResult {
        match self {
            Self::Pane(route) => SftpClient::op(route, op),
            Self::Bare(bare) => match bare.connection() {
                Ok(connection) => SftpManager::global().op(&connection, &op),
                Err(error) => SftpOpResult::Error(error),
            },
        }
    }

    pub fn transfer_start(&self, spec: SftpTransferSpec) -> Result<u64, String> {
        match self {
            Self::Pane(route) => SftpClient::transfer_start(route, spec),
            Self::Bare(bare) => SftpManager::global().start_transfer(&bare.connection()?, spec),
        }
    }

    pub fn transfer_list(&self) -> Result<Vec<SftpJobProgress>, String> {
        match self {
            Self::Pane(route) => SftpClient::transfer_list(route),
            Self::Bare(bare) => Ok(SftpManager::global().list_jobs(bare.pane)),
        }
    }

    pub fn cancel(&self, job_id: u64) -> Vec<SftpJobProgress> {
        match self {
            Self::Pane(_) => RemoteTerminal::sftp_transfer_cancel(job_id),
            Self::Bare(_) => SftpManager::global().cancel(job_id),
        }
    }
}

impl BareSftp {
    fn connection(&self) -> Result<Arc<SshConnection>, String> {
        let mut connection = self.connection.lock().unwrap();
        if let Some(active) = connection
            .as_ref()
            .filter(|connection| connection.is_alive())
        {
            return Ok(active.clone());
        }
        let active = SshManager::global()
            .connect_sftp(&self.spec)
            .map_err(|error| format!("{error:#}"))?;
        *connection = Some(active.clone());
        Ok(active)
    }
}

/// Submit SFTP requests for a route.
pub struct SftpClient;

impl SftpClient {
    pub fn list(route: &SftpRoute, path: &str) -> Result<Vec<SftpEntry>, String> {
        let Some(req) = route.workspace_request(WorkspaceOp::SftpList {
            path: path.to_string(),
        }) else {
            return RemoteTerminal::sftp_list(route.pane_id(), path);
        };
        match RemoteTerminal::on_workspace(req) {
            Ok(DaemonMsg::SftpEntries(e)) => Ok(e),
            Ok(other) => Err(t_fmt(
                L10nKey::SftpErrorUnexpectedReply,
                &[("reply", &format!("{other:?}"))],
            )),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn op(route: &SftpRoute, op: SftpOp) -> SftpOpResult {
        let Some(req) = route.workspace_request(WorkspaceOp::SftpOp { op: op.clone() }) else {
            return RemoteTerminal::sftp_op(route.pane_id(), op);
        };
        match RemoteTerminal::on_workspace(req) {
            Ok(DaemonMsg::SftpOpResult(r)) => r,
            Ok(other) => SftpOpResult::Error(t_fmt(
                L10nKey::SftpErrorUnexpectedReply,
                &[("reply", &format!("{other:?}"))],
            )),
            Err(e) => SftpOpResult::Error(e.to_string()),
        }
    }

    pub fn transfer_start(route: &SftpRoute, spec: SftpTransferSpec) -> Result<u64, String> {
        let Some(req) =
            route.workspace_request(WorkspaceOp::SftpTransferStart { spec: spec.clone() })
        else {
            return RemoteTerminal::sftp_transfer_start(spec);
        };
        match RemoteTerminal::on_workspace(req) {
            Ok(DaemonMsg::SftpTransferStarted { job_id }) => Ok(job_id),
            Ok(other) => Err(t_fmt(
                L10nKey::SftpErrorUnexpectedReply,
                &[("reply", &format!("{other:?}"))],
            )),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn transfer_list(route: &SftpRoute) -> Result<Vec<SftpJobProgress>, String> {
        let Some(req) = route.workspace_request(WorkspaceOp::SftpTransferList) else {
            return RemoteTerminal::sftp_transfer_list(route.pane_id());
        };
        match RemoteTerminal::on_workspace(req) {
            Ok(DaemonMsg::SftpTransferProgress(jobs)) => Ok(jobs),
            Ok(other) => Err(t_fmt(
                L10nKey::SftpErrorUnexpectedReply,
                &[("reply", &format!("{other:?}"))],
            )),
            Err(e) => Err(e.to_string()),
        }
    }
}
