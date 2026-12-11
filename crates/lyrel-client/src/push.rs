use std::collections::VecDeque;
use std::io;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use lyrel_transport::{Endpoint, Mux};
use lyrel_wire::agent::{
    AgentRequest, AgentResponse, BlockActivityState, BlockLifecycleSnapshot, InboxSnapshot,
    MAX_AGENT_WAIT_SLICE_MS, PtyTokenGrant, PtyTokenScope, ResumeStatus, SendMode, SendOutcome,
    SenderIdentity, WaitFilter, WaitResult,
};
use lyrel_wire::file::{Baseline, Reply, Target, Version};
use lyrel_wire::frame::decode_payload;
use lyrel_wire::methods::{ApiCatalog, MethodDescriptor, PermissionScope};
use lyrel_wire::patch::{PatchApplyRequest, PatchApplyResult};
use lyrel_wire::push::{
    Attachment, BULK, BULK_WINDOW, CONTROL, Command, Control, DISPLAY, Display, DisplayAck, EVENTS,
    Event, EventCursor, FRAGMENT_BYTES, HistoryPage, HistoryRequest, HostRpcError, ImageHeader,
    MAX_STREAMED_FILE, SURFACE, SurfaceEnvironment, SurfaceFrame, VERSION, WORKSPACE_EVENTS,
    WorkspaceEvent,
};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Frame, ImageRef, ManagedSsh, ResourceContent, Row, Screen, Size,
    Terminal, ViewportResources,
};
use lyrel_wire::workspace::{
    BlockId, OpReceipt, WorkspaceId, WorkspaceLayout, WorkspaceMutation, WorkspaceRequest,
    WorkspaceResponse, WorkspaceSummary,
};

use crate::{Tunnel, apply_frame, draining_endpoint, managed_endpoint, render};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(12);
const INPUT_WINDOW: usize = 256 * 1024;
const INPUT_QUANTUM: usize = 4 * FRAGMENT_BYTES;

/// Error prefix refusing any further use of a poisoned connection. CONTROL
/// frames are FIFO without request IDs (ADR-0016), so once a reply timed out
/// every late frame would misalign the next call: reconnect instead.
const POISONED: &str =
    "lyrel client connection poisoned: a previous control reply timed out; reconnect required";

/// Which Block lifecycle snapshots [`PushClient::list_agents`] returns (#652).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentListing {
    /// Active Blocks only.
    Active,
    /// Active Blocks plus the bounded retained closed tombstones.
    IncludeClosed,
}

impl AgentListing {
    pub(crate) fn include_closed(self) -> bool {
        match self {
            Self::Active => false,
            Self::IncludeClosed => true,
        }
    }
}

pub enum PushNotice {
    Display {
        base_revision: Option<u64>,
    },
    Event(Event),
    Input(ClientResponse),
    Save {
        id: uuid::Uuid,
        outcome: Result<Reply>,
        peak_in_flight: usize,
    },
    Image {
        image: ImageRef,
        outcome: Result<ResourceContent>,
    },
    MappingWithdrawn(uuid::Uuid),
    Surface(SurfaceFrame),
    WorkspaceEvent(WorkspaceEvent),
}

enum BulkKind {
    SurfaceSnapshot { seq: u64 },
    Blob { mime: Option<String> },
    HostPayload,
}

struct BytesDownload {
    kind: BulkKind,
    total_bytes: usize,
    data: Vec<u8>,
    acknowledged: usize,
}

enum Incoming {
    Control(Control),
    Display(Display),
    Event(Event),
    Surface(SurfaceFrame),
    WorkspaceEvent(WorkspaceEvent),
    Input(ClientResponse),
    Image(ImageRef, Result<ResourceContent>),
    ImageProgress,
    BulkDone(BulkKind, Vec<u8>),
}

struct Upload {
    id: uuid::Uuid,
    source: Box<dyn Read + Send>,
    length: u64,
    sent: u64,
    confirmed: Option<u64>,
    peak: usize,
    finished: bool,
    next_fragment: Instant,
}

struct Download {
    image: ImageRef,
    header: Option<ImageHeader>,
    pixels: Vec<u8>,
    acknowledged: usize,
}

/// The renderer consumes notices on the same connection as its input.
/// Display credit is returned explicitly after paint. Reliable events use a
/// separate continuous cursor and can be acknowledged without painting.
pub struct PushClient {
    wire: Mux,
    notices: VecDeque<Incoming>,
    screen: Option<Screen>,
    rows: Vec<Row>,
    resources: ViewportResources,
    received_frame: Option<u64>,
    confirmed_event: Option<EventCursor>,
    delivered_event: Option<EventCursor>,
    recovering: bool,
    logical_history: bool,
    input_requests: usize,
    pending_input: VecDeque<Vec<u8>>,
    pending_input_bytes: usize,
    input_deficit: usize,
    upload: Option<Upload>,
    download: Option<Download>,
    bytes_download: Option<BytesDownload>,
    _tunnel: Option<Tunnel>,
    attachment_id: Option<uuid::Uuid>,
    server_capabilities: Vec<String>,
    poisoned: bool,
    response_timeout: Duration,
}

impl PushClient {
    pub fn connect(state: &Path) -> Result<Self> {
        Self::dial(&Endpoint::push_runtime(state)?, None)
    }

    pub fn protocol_version(&self) -> u16 {
        self.wire.version()
    }

    pub fn server_capabilities(&self) -> &[String] {
        &self.server_capabilities
    }

    /// A control reply timed out on this connection and the socket was closed.
    /// Every further call fails fast; build a fresh client instead.
    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    pub fn hello(&mut self, capabilities: Vec<String>) -> Result<(u16, Vec<String>)> {
        self.request_send(&Command::Hello { capabilities })?;
        match self.control()? {
            Control::Hello {
                protocol_version,
                capabilities,
            } => {
                self.server_capabilities = capabilities.clone();
                Ok((protocol_version, capabilities))
            }
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected Hello reply")
            }
            _ => bail!("expected Hello reply"),
        }
    }

    pub fn send_surface(&mut self, frame: &SurfaceFrame) -> Result<()> {
        Ok(self.wire.send(SURFACE, frame)?)
    }

    pub fn send_surface_paint_ack(&mut self, surface_id: String, seq: u64) -> Result<()> {
        self.send_surface(&SurfaceFrame::PaintAck { surface_id, seq })
    }

    pub fn send_surface_event(
        &mut self,
        surface_id: String,
        event: serde_json::Value,
    ) -> Result<()> {
        self.send_surface(&SurfaceFrame::Event { surface_id, event })
    }

    pub fn set_surface_visibility(&mut self, visible: bool) -> Result<()> {
        self.set_surface_environment(visible, SurfaceEnvironment::default())
    }

    /// Reports the window's visibility together with optional controller
    /// environment metadata (`cell`, `dark`, `hour12`). Read-only observers'
    /// environment fields are ignored by the runtime.
    pub fn set_surface_environment(
        &mut self,
        visible: bool,
        environment: SurfaceEnvironment,
    ) -> Result<()> {
        self.send_surface(&SurfaceFrame::Visibility {
            visible,
            environment,
        })
    }

    /// Streams a surface recovery snapshot (up to 64 MiB) over 16 KiB `BULK` fragments.
    pub fn read_surface_snapshot(&mut self, surface_id: String) -> Result<(u64, Vec<u8>)> {
        if self.download.is_some() || self.bytes_download.is_some() {
            bail!("another bulk download is already active");
        }
        self.request_send(&Command::ReadSurfaceSnapshot {
            surface_id: surface_id.clone(),
        })?;
        let header = match self.control()? {
            Control::SurfaceSnapshot {
                surface_id: got,
                result,
            } if got == surface_id => result.map_err(anyhow::Error::msg)?,
            _ => bail!("expected surface snapshot header"),
        };
        if header.bytes == 0 {
            return Ok((header.seq, Vec::new()));
        }
        if header.bytes > lyrel_wire::push::RUNTIME_STAGING_BYTES {
            bail!("surface snapshot exceeds 64 MiB limit");
        }
        self.bytes_download = Some(BytesDownload {
            kind: BulkKind::SurfaceSnapshot { seq: header.seq },
            total_bytes: header.bytes,
            data: Vec::with_capacity(header.bytes),
            acknowledged: 0,
        });
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        while let Some(incoming) = self.receive(deadline)? {
            match incoming {
                Incoming::ImageProgress => continue,
                Incoming::BulkDone(BulkKind::SurfaceSnapshot { seq, .. }, data) => {
                    return Ok((seq, data));
                }
                other => self.notices.push_back(other),
            }
        }
        self.bytes_download = None;
        self.poison();
        bail!("surface snapshot bulk transfer timed out")
    }

    /// Streams a TSP Blob (up to 16 MiB) over 16 KiB `BULK` fragments.
    pub fn read_blob(&mut self, blob_id: String) -> Result<(Option<String>, Vec<u8>)> {
        if self.download.is_some() || self.bytes_download.is_some() {
            bail!("another bulk download is already active");
        }
        self.request_send(&Command::ReadBlob {
            blob_id: blob_id.clone(),
        })?;
        let header = match self.control()? {
            Control::Blob {
                blob_id: got,
                result,
            } if got == blob_id => result.map_err(anyhow::Error::msg)?,
            _ => bail!("expected blob header"),
        };
        if header.bytes == 0 {
            return Ok((header.mime, Vec::new()));
        }
        if header.bytes > lyrel_wire::push::MAX_STREAMED_FILE {
            bail!("blob exceeds 16 MiB limit");
        }
        self.bytes_download = Some(BytesDownload {
            kind: BulkKind::Blob { mime: header.mime },
            total_bytes: header.bytes,
            data: Vec::with_capacity(header.bytes),
            acknowledged: 0,
        });
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        while let Some(incoming) = self.receive(deadline)? {
            match incoming {
                Incoming::ImageProgress => continue,
                Incoming::BulkDone(BulkKind::Blob { mime, .. }, data) => {
                    return Ok((mime, data));
                }
                other => self.notices.push_back(other),
            }
        }
        self.bytes_download = None;
        self.poison();
        bail!("blob bulk transfer timed out")
    }

    /// Executes a strongly typed v4 Host RPC over `CONTROL` and, when the reply
    /// declares a `bulk_bytes` payload, streams those bytes over 16 KiB `BULK`
    /// fragments with `BulkCredit` flow control.
    pub fn host_rpc(
        &mut self,
        request: lyrel_wire::host::HostRequest,
    ) -> Result<Result<(lyrel_wire::host::HostResponse, Option<Vec<u8>>), HostRpcError>> {
        if self.download.is_some() || self.bytes_download.is_some() {
            bail!("another bulk download is already active");
        }
        self.request_send(&Command::Host(request))?;
        let (result, bulk_bytes) = match self.control()? {
            Control::Host { result, bulk_bytes } => (result, bulk_bytes),
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected host RPC reply")
            }
            _ => bail!("expected host RPC reply"),
        };
        let response = match result {
            Ok(v) => v,
            Err(err) => return Ok(Err(err)),
        };
        let Some(total_bytes) = bulk_bytes else {
            return Ok(Ok((response, None)));
        };
        if total_bytes == 0 {
            return Ok(Ok((response, Some(Vec::new()))));
        }
        if total_bytes > lyrel_wire::push::RUNTIME_STAGING_BYTES {
            bail!("host RPC bulk payload exceeds 64 MiB limit");
        }
        self.bytes_download = Some(BytesDownload {
            kind: BulkKind::HostPayload,
            total_bytes,
            data: Vec::with_capacity(total_bytes),
            acknowledged: 0,
        });
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        while let Some(incoming) = self.receive(deadline)? {
            match incoming {
                Incoming::ImageProgress => continue,
                Incoming::BulkDone(BulkKind::HostPayload, data) => {
                    return Ok(Ok((response, Some(data))));
                }
                other => self.notices.push_back(other),
            }
        }
        self.bytes_download = None;
        self.poison();
        bail!("host RPC bulk transfer timed out")
    }

    /// Streams a conditional document save over 16 KiB `BULK` fragments and
    /// waits for the Runtime commit reply.
    pub fn save_document_streamed(
        &mut self,
        target: Target,
        baseline: Baseline,
        bytes: Vec<u8>,
    ) -> Result<Reply> {
        let id = uuid::Uuid::new_v4();
        let candidate = Version::of(&bytes);
        self.start_save(id, target, baseline, candidate, std::io::Cursor::new(bytes))?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        let result = (|| {
            while Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if let Some(notice) = self.next(remaining.min(Duration::from_millis(200)))?
                    && let PushNotice::Save {
                        id: got, outcome, ..
                    } = notice
                    && got == id
                {
                    let reply = outcome?;
                    let _ = self.request(ClientRequest::File(
                        lyrel_wire::file::Request::Acknowledge { id },
                    ));
                    return Ok(reply);
                }
            }
            bail!("streamed document save timed out")
        })();
        if result.is_err() && self.upload.as_ref().is_some_and(|upload| upload.id == id) {
            self.upload = None;
        }
        result
    }

    pub fn api_list(&mut self) -> Result<ApiCatalog> {
        self.request_send(&Command::ApiList)?;
        match self.control()? {
            Control::ApiList(catalog) => Ok(catalog),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected runtime API catalog")
            }
            _ => bail!("expected runtime API catalog"),
        }
    }

    pub fn list_host_blocks(&mut self) -> Result<Vec<lyrel_wire::push::HostBlockInfo>> {
        self.request_send(&Command::ListHostBlocks)?;
        match self.control()? {
            Control::HostBlocks(blocks) => Ok(blocks),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected host blocks list")
            }
            _ => bail!("expected host blocks list"),
        }
    }

    pub fn api_describe(&mut self, method: impl Into<String>) -> Result<Option<MethodDescriptor>> {
        self.request_send(&Command::ApiDescribe {
            method: method.into(),
        })?;
        match self.control()? {
            Control::ApiDescribe(descriptor) => Ok(descriptor),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected runtime method descriptor")
            }
            _ => bail!("expected runtime method descriptor"),
        }
    }

    pub fn workspace_request(&mut self, request: WorkspaceRequest) -> Result<WorkspaceResponse> {
        self.request_send(&Command::Workspace(request))?;
        match self.control()? {
            Control::Workspace(response) => Ok(response),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected workspace response")
            }
            _ => bail!("expected workspace response"),
        }
    }

    pub fn list_workspaces(&mut self) -> Result<Vec<WorkspaceSummary>> {
        match self.workspace_request(WorkspaceRequest::List)? {
            WorkspaceResponse::Listed { workspaces } => Ok(workspaces),
            _ => bail!("expected workspace list"),
        }
    }

    pub fn workspace_snapshot(&mut self, workspace_id: WorkspaceId) -> Result<WorkspaceLayout> {
        match self.workspace_request(WorkspaceRequest::Snapshot { workspace_id })? {
            WorkspaceResponse::Snapshot { layout } => Ok(layout),
            _ => bail!("expected workspace snapshot"),
        }
    }

    pub fn mutate_workspace(&mut self, mutation: WorkspaceMutation) -> Result<OpReceipt> {
        match self.workspace_request(WorkspaceRequest::Mutate { mutation })? {
            WorkspaceResponse::Receipt { receipt } => Ok(receipt),
            _ => bail!("expected workspace receipt"),
        }
    }

    pub fn workspace_receipt(
        &mut self,
        workspace_id: WorkspaceId,
        op_id: uuid::Uuid,
    ) -> Result<Option<OpReceipt>> {
        match self.workspace_request(WorkspaceRequest::GetReceipt {
            workspace_id,
            op_id,
        })? {
            WorkspaceResponse::ReceiptLookup { receipt } => Ok(receipt),
            _ => bail!("expected workspace receipt lookup"),
        }
    }

    /// Subscribe to live workspace-level layout events (v4+, decoupled from per-terminal journals).
    pub fn subscribe_workspace(&mut self, workspace_id: WorkspaceId) -> Result<WorkspaceLayout> {
        self.request_send(&Command::SubscribeWorkspace { workspace_id })?;
        match self.control()? {
            Control::WorkspaceSubscribed {
                workspace_id: got,
                layout,
            } if got == workspace_id => Ok(layout),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected workspace subscription reply")
            }
            _ => bail!("expected workspace subscription reply"),
        }
    }

    /// Unsubscribe from live workspace-level layout events (v4+).
    pub fn unsubscribe_workspace(&mut self, workspace_id: WorkspaceId) -> Result<()> {
        self.request_send(&Command::UnsubscribeWorkspace { workspace_id })?;
        match self.control()? {
            Control::WorkspaceUnsubscribed { workspace_id: got } if got == workspace_id => Ok(()),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected workspace unsubscription reply")
            }
            _ => bail!("expected workspace unsubscription reply"),
        }
    }

    /// Execute a `CONTROL`-channel `MutateWorkspace`-gated Patch Approval Card on the runtime.
    pub fn apply_patch(&mut self, request: PatchApplyRequest) -> Result<PatchApplyResult> {
        self.request_send(&Command::ApplyPatch(request))?;
        match self.control()? {
            Control::PatchApplied(result) => Ok(result),
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected PatchApplied response")
            }
            _ => bail!("expected PatchApplied response"),
        }
    }

    /// Subscribe to desktop app callbacks (`GuiOpen`, `BrowserOpen`, `Preview`) on `WORKSPACE_EVENTS` (v4+).
    pub fn subscribe_app_events(&mut self) -> Result<()> {
        self.request_send(&Command::SubscribeAppEvents)?;
        match self.control()? {
            Control::AppEventsSubscribed => Ok(()),
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected AppEventsSubscribed reply")
            }
            _ => bail!("expected AppEventsSubscribed reply"),
        }
    }

    /// Unsubscribe from desktop app callbacks (v4+).
    pub fn unsubscribe_app_events(&mut self) -> Result<()> {
        self.request_send(&Command::UnsubscribeAppEvents)?;
        match self.control()? {
            Control::AppEventsUnsubscribed => Ok(()),
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected AppEventsUnsubscribed reply")
            }
            _ => bail!("expected AppEventsUnsubscribed reply"),
        }
    }

    /// Deliver a single-instance desktop open/activate request (`GuiOpen`) through `lyrel-runtime`.
    pub fn gui_open(
        &mut self,
        path: Option<String>,
        workspace: Option<WorkspaceId>,
        machine: Option<String>,
    ) -> Result<bool> {
        self.request_send(&Command::GuiOpen {
            path,
            workspace,
            machine,
        })?;
        match self.control()? {
            Control::AppEventDelivered { delivered } => Ok(delivered),
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected AppEventDelivered reply")
            }
            _ => bail!("expected AppEventDelivered reply"),
        }
    }

    /// Deliver a `$BROWSER` / `forward open` URL hand-off to an attached desktop client.
    pub fn browser_open(
        &mut self,
        workspace: Option<WorkspaceId>,
        block: Option<BlockId>,
        url: impl Into<String>,
    ) -> Result<bool> {
        self.request_send(&Command::BrowserOpen {
            workspace,
            block,
            url: url.into(),
        })?;
        match self.control()? {
            Control::AppEventDelivered { delivered } => Ok(delivered),
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected AppEventDelivered reply")
            }
            _ => bail!("expected AppEventDelivered reply"),
        }
    }

    /// Deliver a Side Panel preview request (`lyrel preview`) to an attached desktop client.
    pub fn preview(
        &mut self,
        workspace: Option<WorkspaceId>,
        block: Option<BlockId>,
        url: impl Into<String>,
        file: Option<String>,
    ) -> Result<bool> {
        self.request_send(&Command::Preview {
            workspace,
            block,
            url: url.into(),
            file,
        })?;
        match self.control()? {
            Control::AppEventDelivered { delivered } => Ok(delivered),
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected AppEventDelivered reply")
            }
            _ => bail!("expected AppEventDelivered reply"),
        }
    }

    /// Query runtime process status and diagnostics (`lyrel status` / `lyrel doctor`).
    pub fn runtime_status(&mut self) -> Result<lyrel_wire::push::RuntimeStatusInfo> {
        self.request_send(&Command::RuntimeStatus)?;
        match self.control()? {
            Control::RuntimeStatus(info) => Ok(info),
            Control::Error { code, message } => bail!("{code}: {message}"),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected RuntimeStatus reply")
            }
            _ => bail!("expected RuntimeStatus reply"),
        }
    }

    /// Gracefully shut down the connected `lyrel-runtime` process.
    ///
    /// Reuses the existing `ClientRequest::Shutdown` control operation so the
    /// runtime closes active terminals, flushes `ClientResponse::Done`, sets
    /// its `stopping` flag, removes `push-endpoint`, drains workspace
    /// persistence, and exits cleanly.
    pub fn shutdown_runtime(&mut self) -> Result<()> {
        match self.request(ClientRequest::Shutdown)? {
            ClientResponse::Done => Ok(()),
            other => bail!("expected Done reply for runtime shutdown, got {other:?}"),
        }
    }

    pub fn agent_request(&mut self, request: AgentRequest) -> Result<AgentResponse> {
        self.request_send(&Command::Agent(request))?;
        match self.control()? {
            Control::Agent(response) => Ok(response),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected agent response")
            }
            _ => bail!("expected agent response"),
        }
    }

    pub fn inbox_deliver(
        &mut self,
        target_block: BlockId,
        body: impl Into<String>,
        kind: Option<String>,
        metadata: Option<serde_json::Value>,
    ) -> Result<(u64, u64, SenderIdentity)> {
        match self.agent_request(AgentRequest::InboxDeliver {
            target_block,
            body: body.into(),
            kind,
            metadata,
        })? {
            AgentResponse::InboxDelivered {
                message_id,
                dropped_count,
                sender,
            } => Ok((message_id, dropped_count, sender)),
            _ => bail!("expected InboxDelivered response"),
        }
    }

    pub fn inbox_read(
        &mut self,
        block_id: BlockId,
        consume: bool,
        limit: Option<usize>,
    ) -> Result<InboxSnapshot> {
        match self.agent_request(AgentRequest::InboxRead {
            block_id,
            consume,
            limit,
        })? {
            AgentResponse::Inbox(snapshot) => Ok(snapshot),
            _ => bail!("expected Inbox response"),
        }
    }

    pub fn inbox_ack(
        &mut self,
        block_id: BlockId,
        message_ids: Vec<u64>,
        up_to_id: Option<u64>,
    ) -> Result<(usize, usize)> {
        match self.agent_request(AgentRequest::InboxAck {
            block_id,
            message_ids,
            up_to_id,
        })? {
            AgentResponse::InboxAcked { acked, remaining } => Ok((acked, remaining)),
            _ => bail!("expected InboxAcked response"),
        }
    }

    pub fn agent_send(
        &mut self,
        target_block: BlockId,
        text: impl Into<String>,
        mode: SendMode,
    ) -> Result<SendOutcome> {
        match self.agent_request(AgentRequest::Send {
            target_block,
            text: text.into(),
            mode,
        })? {
            AgentResponse::Sent(outcome) => Ok(outcome),
            _ => bail!("expected Sent response"),
        }
    }

    pub fn grant_pty_token(
        &mut self,
        scope: PtyTokenScope,
        ttl_secs: Option<u64>,
    ) -> Result<PtyTokenGrant> {
        match self.agent_request(AgentRequest::GrantPtyToken { scope, ttl_secs })? {
            AgentResponse::PtyTokenGranted(grant) => Ok(grant),
            _ => bail!("expected PtyTokenGranted response"),
        }
    }

    pub fn revoke_pty_token(&mut self, token_id: uuid::Uuid) -> Result<bool> {
        match self.agent_request(AgentRequest::RevokePtyToken { token_id })? {
            AgentResponse::PtyTokenRevoked { revoked } => Ok(revoked),
            _ => bail!("expected PtyTokenRevoked response"),
        }
    }

    pub fn request_pty_confirm(
        &mut self,
        target_block: BlockId,
        submit: bool,
        preview: impl Into<String>,
    ) -> Result<uuid::Uuid> {
        match self.agent_request(AgentRequest::RequestPtyConfirm {
            target_block,
            submit,
            preview: preview.into(),
        })? {
            AgentResponse::PtyConfirmRequested { confirm_id } => Ok(confirm_id),
            _ => bail!("expected PtyConfirmRequested response"),
        }
    }

    pub fn respond_pty_confirm(&mut self, confirm_id: uuid::Uuid, approved: bool) -> Result<bool> {
        match self.agent_request(AgentRequest::RespondPtyConfirm {
            confirm_id,
            approved,
        })? {
            AgentResponse::PtyConfirmResponded { approved, .. } => Ok(approved),
            _ => bail!("expected PtyConfirmResponded response"),
        }
    }

    pub fn register_editable_draft(&mut self, block_id: BlockId) -> Result<()> {
        match self.agent_request(AgentRequest::RegisterEditableDraft { block_id })? {
            AgentResponse::EditableDraftRegistered { .. } => Ok(()),
            _ => bail!("expected EditableDraftRegistered response"),
        }
    }

    pub fn read_editable_draft(&mut self, block_id: BlockId) -> Result<(String, bool)> {
        match self.agent_request(AgentRequest::ReadEditableDraft { block_id })? {
            AgentResponse::EditableDraft {
                text, submitted, ..
            } => Ok((text, submitted)),
            _ => bail!("expected EditableDraft response"),
        }
    }

    pub fn report_hook(
        &mut self,
        block_id: BlockId,
        state: BlockActivityState,
        message: Option<String>,
        exit_code: Option<i32>,
        turn_completed: bool,
    ) -> Result<BlockLifecycleSnapshot> {
        match self.agent_request(AgentRequest::ReportHook {
            block_id,
            state,
            message,
            exit_code,
            turn_completed,
        })? {
            AgentResponse::HookRecorded(snap) => Ok(snap),
            _ => bail!("expected HookRecorded response"),
        }
    }

    /// Wait for a Block lifecycle event, looping across atomic `since_cursor`
    /// slices of at most [`lyrel_wire::agent::MAX_AGENT_WAIT_SLICE_MS`] so a
    /// long wait never blocks the FIFO `CONTROL` reply path past the transport
    /// timeout (ADR-0016). `timeout` is the *total* budget; `None` waits
    /// indefinitely. Every timed-out slice chains its returned cursor into the
    /// next request, so no event is observed twice or missed.
    pub fn agent_wait(
        &mut self,
        block_id: BlockId,
        since_cursor: Option<u64>,
        timeout: Option<Duration>,
        filter: Vec<WaitFilter>,
    ) -> Result<WaitResult> {
        let started = Instant::now();
        let total_ms = timeout.map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let elapsed_ms = |total_ms: u64| {
            u64::try_from(started.elapsed().as_millis())
                .unwrap_or(u64::MAX)
                .min(total_ms)
        };
        let mut cursor = since_cursor;
        loop {
            let remaining = match total_ms {
                None => MAX_AGENT_WAIT_SLICE_MS,
                Some(total_ms) => total_ms - elapsed_ms(total_ms),
            };
            let result = self.agent_wait_slice(
                block_id,
                cursor,
                remaining.min(MAX_AGENT_WAIT_SLICE_MS),
                filter.clone(),
            )?;
            if !result.timed_out {
                return Ok(result);
            }
            match total_ms {
                None => cursor = Some(result.cursor),
                Some(total_ms) => {
                    if elapsed_ms(total_ms) >= total_ms {
                        return Ok(result);
                    }
                    cursor = Some(result.cursor);
                }
            }
        }
    }

    /// One atomic `agent.wait` round trip: a single `timeout_ms` slice with no
    /// client-side looping. The server caps one blocking slice at
    /// [`lyrel_wire::agent::MAX_AGENT_WAIT_SLICE_MS`]; callers wanting a total
    /// budget use [`PushClient::agent_wait`].
    pub fn agent_wait_slice(
        &mut self,
        block_id: BlockId,
        since_cursor: Option<u64>,
        timeout_ms: u64,
        filter: Vec<WaitFilter>,
    ) -> Result<WaitResult> {
        match self.agent_request(AgentRequest::Wait {
            block_id,
            since_cursor,
            timeout_ms,
            filter,
        })? {
            AgentResponse::Wait(result) => Ok(result),
            _ => bail!("expected Wait response"),
        }
    }

    pub fn restrict_scopes(&mut self, scopes: &[PermissionScope]) -> Result<Vec<PermissionScope>> {
        self.request_send(&Command::RestrictScopes {
            scopes: scopes.to_vec(),
        })?;
        match self.control()? {
            Control::ScopesRestricted { scopes } => Ok(scopes),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected ScopesRestricted response")
            }
            _ => bail!("expected ScopesRestricted response"),
        }
    }

    /// Lifecycle snapshots for tracked Blocks: [`AgentListing::Active`] lists
    /// active Blocks only, [`AgentListing::IncludeClosed`] adds the bounded
    /// retained closed tombstones (#652).
    pub fn list_agents(&mut self, listing: AgentListing) -> Result<Vec<BlockLifecycleSnapshot>> {
        match self.agent_request(AgentRequest::ListAgents {
            include_closed: listing.include_closed(),
        })? {
            AgentResponse::Agents { agents } => Ok(agents),
            _ => bail!("expected Agents response"),
        }
    }

    pub fn resume_status(&mut self, terminal: Terminal) -> Result<ResumeStatus> {
        match self.agent_request(AgentRequest::ResumeStatus { terminal })? {
            AgentResponse::ResumeStatus(status) => Ok(status),
            _ => bail!("expected ResumeStatus response"),
        }
    }

    pub fn prefer_local(state: &Path, terminal: Terminal) -> Result<Option<Self>> {
        if draining_endpoint(state, terminal)?.is_some() {
            return Ok(None);
        }
        Self::prefer_current(state)
    }

    pub fn prefer_current(state: &Path) -> Result<Option<Self>> {
        match Self::connect(state) {
            Ok(client) => Ok(Some(client)),
            Err(error)
                if error.downcast_ref::<io::Error>().is_some_and(|error| {
                    matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    )
                }) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn prefer_managed(runtime: &Path, spec: &ManagedSsh) -> Result<Option<Self>> {
        Self::prefer_managed_with_options(runtime, spec, false, None)
    }

    pub fn prefer_managed_bootstrap(
        runtime: &Path,
        spec: &ManagedSsh,
        holder: Option<&str>,
    ) -> Result<Option<Self>> {
        Self::prefer_managed_with_options(runtime, spec, true, holder)
    }

    fn prefer_managed_with_options(
        runtime: &Path,
        spec: &ManagedSsh,
        bootstrap: bool,
        holder: Option<&str>,
    ) -> Result<Option<Self>> {
        let (endpoints, tunnel) = managed_endpoint(runtime, spec, true, bootstrap, holder)?;
        let value: serde_json::Value = serde_json::from_slice(&endpoints)
            .context("managed Runtime endpoint unavailable or incompatible")?;
        let endpoint: Endpoint = if let Some(push) = value.get("push").filter(|v| !v.is_null()) {
            serde_json::from_value(push.clone())
                .context("managed Runtime endpoint unavailable or incompatible")?
        } else {
            serde_json::from_value(value)
                .context("managed Runtime endpoint unavailable or incompatible")?
        };
        Self::dial(&endpoint, Some(tunnel)).map(Some)
    }

    fn dial(endpoint: &Endpoint, tunnel: Option<Tunnel>) -> Result<Self> {
        let wire = endpoint
            .connect_push()
            .context("Next Runtime endpoint unavailable, unauthenticated, or incompatible")?;
        let mut client = Self::from_wire(wire, tunnel);
        if client.protocol_version() >= VERSION {
            client.hello(lyrel_wire::methods::default_capabilities())?;
        }
        Ok(client)
    }

    fn from_wire(wire: Mux, tunnel: Option<Tunnel>) -> Self {
        Self {
            wire,
            notices: VecDeque::new(),
            screen: None,
            rows: Vec::new(),
            resources: ViewportResources::default(),
            received_frame: None,
            confirmed_event: None,
            delivered_event: None,
            recovering: false,
            logical_history: false,
            input_requests: 0,
            pending_input: VecDeque::new(),
            pending_input_bytes: 0,
            input_deficit: 0,
            upload: None,
            download: None,
            bytes_download: None,
            _tunnel: tunnel,
            attachment_id: None,
            server_capabilities: Vec::new(),
            poisoned: false,
            response_timeout: RESPONSE_TIMEOUT,
        }
    }

    pub fn attach(
        &mut self,
        terminal: Terminal,
        viewport: Size,
        resume: Option<EventCursor>,
    ) -> Result<Attachment> {
        self.request_send(&Command::Attach {
            terminal,
            viewport,
            resume,
        })?;
        match self.control()? {
            Control::Attached(info) => {
                self.confirmed_event = Some(info.cursor);
                self.delivered_event = Some(info.cursor);
                self.logical_history = info.logical_history;
                self.attachment_id = Some(info.client);
                Ok(info)
            }
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected a terminal subscription")
            }
            _ => bail!("expected a terminal subscription"),
        }
    }

    pub fn attachment_id(&self) -> Option<uuid::Uuid> {
        self.attachment_id
    }

    pub fn request(&mut self, request: ClientRequest) -> Result<ClientResponse> {
        self.flush_input(usize::MAX)?;
        self.request_send(&Command::Request(request))?;
        match self.control()? {
            Control::Reply(response) => check_response(response),
            _ => bail!("expected a terminal operation reply"),
        }
    }

    /// Send structured pointer/mouse bytes bound to `Screen::geometry_rev`.
    /// Runtimes silently drop stale packets without blocking keyboard input.
    pub fn pointer_input(&mut self, geometry_rev: u64, bytes: Vec<u8>) -> Result<ClientResponse> {
        self.request(ClientRequest::PointerInput {
            geometry_rev,
            bytes,
        })
    }

    pub fn supports_logical_history(&self) -> bool {
        self.logical_history
    }

    pub fn history_page(&mut self, request: HistoryRequest) -> Result<HistoryPage> {
        if !self.logical_history {
            bail!("this Runtime does not support logical history");
        }
        self.request_send(&Command::History(request))?;
        match self.control()? {
            Control::History(page) if page.terminal == request.terminal => Ok(page),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected a history page")
            }
            _ => bail!("expected a history page for the attached terminal"),
        }
    }

    pub fn send_input(&mut self, bytes: Vec<u8>) -> Result<()> {
        if self.input_requests + self.pending_input.len() >= 64
            || self.pending_input_bytes.saturating_add(bytes.len()) > INPUT_WINDOW
        {
            bail!("Terminal input queue is full");
        }
        self.pending_input_bytes += bytes.len();
        self.pending_input.push_back(bytes);
        Ok(())
    }

    fn flush_input(&mut self, mut deficit: usize) -> Result<usize> {
        while let Some(bytes) = self.pending_input.front() {
            let cost = bytes.len().max(1);
            if deficit < cost {
                break;
            }
            let bytes = self.pending_input.pop_front().unwrap();
            deficit -= cost;
            self.pending_input_bytes -= bytes.len();
            self.request_send(&Command::Request(ClientRequest::Input(bytes)))?;
            self.input_requests += 1;
        }
        Ok(if self.pending_input.is_empty() {
            0
        } else {
            deficit
        })
    }

    pub fn start_save(
        &mut self,
        id: uuid::Uuid,
        target: Target,
        baseline: Baseline,
        candidate: Version,
        source: impl Read + Send + 'static,
    ) -> Result<()> {
        if candidate.len > MAX_STREAMED_FILE as u64 || self.upload.is_some() {
            bail!("Streamed save exceeds the limit or another save is active");
        }
        self.request_send(&Command::StartSave {
            id,
            target,
            baseline,
            candidate,
        })?;
        self.upload = Some(Upload {
            id,
            source: Box::new(source),
            length: candidate.len,
            sent: 0,
            confirmed: None,
            peak: 0,
            finished: false,
            next_fragment: Instant::now(),
        });
        Ok(())
    }

    fn send_bulk(&mut self) -> Result<bool> {
        let Some(upload) = self.upload.as_mut() else {
            return Ok(false);
        };
        let Some(confirmed) = upload.confirmed else {
            return Ok(false);
        };
        if upload.finished {
            return Ok(false);
        }
        if Instant::now() < upload.next_fragment {
            return Ok(false);
        }
        if upload.sent == upload.length {
            let id = upload.id;
            self.request_send(&Command::FinishSave(id))?;
            if let Some(upload) = self.upload.as_mut() {
                upload.finished = true;
            }
            return Ok(true);
        }
        let size = (upload.length - upload.sent).min(FRAGMENT_BYTES as u64) as usize;
        if upload.sent - confirmed + size as u64 > BULK_WINDOW as u64 {
            return Ok(false);
        }
        let mut fragment = [0; FRAGMENT_BYTES];
        upload.source.read_exact(&mut fragment[..size])?;
        self.wire.queue_bytes(BULK, &fragment[..size])?;
        if !self.wire.flush()? {
            bail!("v2 terminal bulk write timed out");
        }
        upload.sent += size as u64;
        upload.peak = upload.peak.max((upload.sent - confirmed) as usize);
        upload.next_fragment = Instant::now() + Duration::from_millis(4);
        Ok(true)
    }

    fn save_notice(&mut self, control: Control) -> Result<Option<PushNotice>> {
        match control {
            Control::SaveProgress { id, received } => {
                let upload = self
                    .upload
                    .as_mut()
                    .filter(|upload| upload.id == id)
                    .context("unexpected save progress")?;
                if received > upload.sent
                    || upload
                        .confirmed
                        .is_some_and(|previous| received <= previous)
                {
                    bail!("invalid streamed save acknowledgement");
                }
                upload.confirmed = Some(received);
                Ok(None)
            }
            Control::SaveFinished { id, response } => {
                let upload = self
                    .upload
                    .take()
                    .filter(|upload| upload.id == id)
                    .context("unexpected save receipt")?;
                let outcome = check_response(response).and_then(|response| match response {
                    ClientResponse::File(reply) => Ok(reply),
                    _ => bail!("invalid streamed save receipt"),
                });
                Ok(Some(PushNotice::Save {
                    id,
                    outcome,
                    peak_in_flight: upload.peak,
                }))
            }
            Control::Reply(response) if self.upload.is_some() => {
                let upload = self.upload.take().unwrap();
                let outcome = check_response(response).and_then(|response| match response {
                    ClientResponse::File(reply) => Ok(reply),
                    _ => bail!("invalid streamed save receipt"),
                });
                Ok(Some(PushNotice::Save {
                    id: upload.id,
                    outcome,
                    peak_in_flight: upload.peak,
                }))
            }
            _ => bail!("unsolicited terminal control response"),
        }
    }

    pub fn next(&mut self, timeout: Duration) -> Result<Option<PushNotice>> {
        let deadline = Instant::now() + timeout;
        // Each round apportions bytes four to one between input and file data.
        // Input can carry its remaining deficit into the next round. The bulk
        // quantum equals one full fragment, so a ready fragment fits in one round.
        self.input_deficit = self.flush_input(self.input_deficit + INPUT_QUANTUM)?;
        let pumped = self.send_bulk()?;
        let deadline = if pumped {
            deadline.min(Instant::now() + Duration::from_millis(1))
        } else {
            deadline
        };
        loop {
            let incoming = match self.notices.pop_front() {
                Some(incoming) => incoming,
                None => match self.receive(deadline)? {
                    Some(incoming) => incoming,
                    None => return Ok(None),
                },
            };
            match incoming {
                Incoming::Input(response) => return Ok(Some(PushNotice::Input(response))),
                Incoming::Image(image, outcome) => {
                    return Ok(Some(PushNotice::Image { image, outcome }));
                }
                Incoming::ImageProgress => continue,
                Incoming::BulkDone(_, _) => continue,
                Incoming::Event(event) => {
                    let previous = self.delivered_event.context("event before attachment")?;
                    if event.cursor.stream != previous.stream
                        || event.cursor.sequence != previous.sequence + 1
                    {
                        bail!("noncontinuous reliable event stream");
                    }
                    self.delivered_event = Some(event.cursor);
                    return Ok(Some(PushNotice::Event(event)));
                }
                Incoming::Surface(surface) => return Ok(Some(PushNotice::Surface(surface))),
                Incoming::WorkspaceEvent(event) => {
                    return Ok(Some(PushNotice::WorkspaceEvent(event)));
                }
                Incoming::Display(display) => {
                    let base_revision = display.base_rev;
                    let revision = display.screen.rev;
                    self.received_frame = Some(revision);
                    if let Some(base) = base_revision
                        && (self.recovering
                            || self.screen.as_ref().is_none_or(|screen| {
                                (screen.rev, screen.geometry_rev, screen.viewport)
                                    != (base, display.screen.geometry_rev, display.screen.viewport)
                            }))
                    {
                        if self.recovering {
                            self.wire.send(DISPLAY, &DisplayAck::Applied(revision))?;
                        } else {
                            self.resynchronize_display()?;
                        }
                        continue;
                    }
                    let frame = Frame::try_from(display)?;
                    apply_frame(&mut self.screen, &mut self.rows, &mut self.resources, frame)?;
                    self.recovering = false;
                    return Ok(Some(PushNotice::Display { base_revision }));
                }
                Incoming::Control(Control::Probe(nonce)) => {
                    self.wire.send(CONTROL, &Command::Pong(nonce))?
                }
                Incoming::Control(Control::MappingWithdrawn(lease)) => {
                    return Ok(Some(PushNotice::MappingWithdrawn(lease)));
                }
                Incoming::Control(Control::Reply(response)) if self.input_requests > 0 => {
                    self.input_requests -= 1;
                    return Ok(Some(PushNotice::Input(response)));
                }
                Incoming::Control(control) => {
                    if let Some(notice) = self.save_notice(control)? {
                        return Ok(Some(notice));
                    }
                }
            }
        }
    }

    /// Confirm the latest painted frame, including all earlier painted frames.
    pub fn acknowledge_display(&mut self) -> Result<()> {
        let revision = self.screen.as_ref().context("no display baseline")?.rev;
        self.acknowledge_painted(revision)
    }

    pub fn acknowledge_painted(&mut self, revision: u64) -> Result<()> {
        Ok(self.wire.send(DISPLAY, &DisplayAck::Applied(revision))?)
    }

    pub fn resynchronize_display(&mut self) -> Result<()> {
        self.wire
            .send(DISPLAY, &DisplayAck::Resync(self.received_frame))?;
        self.recovering = true;
        Ok(())
    }

    pub fn acknowledge_event(&mut self, cursor: EventCursor) -> Result<()> {
        let previous = self
            .confirmed_event
            .context("event acknowledgement before attachment")?;
        let delivered = self.delivered_event.expect("attached event cursor");
        if cursor.stream != previous.stream
            || cursor.sequence != previous.sequence + 1
            || cursor.sequence > delivered.sequence
        {
            bail!("noncontinuous reliable event acknowledgement");
        }
        self.wire.send(EVENTS, &cursor)?;
        self.confirmed_event = Some(cursor);
        Ok(())
    }

    pub fn screen(&self) -> Option<&Screen> {
        self.screen.as_ref()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn resources(&self) -> &ViewportResources {
        &self.resources
    }

    pub fn start_image(&mut self, image: ImageRef) -> Result<bool> {
        if self.download.is_some() {
            return Ok(false);
        }
        self.request_send(&Command::ReadImage(image))?;
        self.download = Some(Download {
            image,
            header: None,
            pixels: Vec::new(),
            acknowledged: 0,
        });
        Ok(true)
    }

    /// Reads an eligible local image before releasing its mapping. The caller
    /// can start streaming if the platform or attachment cannot map it.
    pub fn with_local_image<T>(
        &mut self,
        image: ImageRef,
        read: impl FnOnce(ImageHeader, &[u8]) -> T,
    ) -> Result<Option<T>> {
        #[cfg(any(target_os = "linux", windows))]
        {
            if self.download.is_some() {
                return Ok(None);
            }
            let Some(offer) = self.offer_mapping(image)? else {
                return Ok(None);
            };
            let Some(mapping) = self.accept_mapping(offer)? else {
                return Ok(None);
            };
            let image = read(mapping.header(), mapping.pixels());
            self.release_mapping(mapping)?;
            Ok(Some(image))
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (image, read);
            Ok(None)
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    pub fn offer_mapping(&mut self, image: ImageRef) -> Result<Option<lyrel_wire::push::MapOffer>> {
        if self._tunnel.is_some() {
            return Ok(None);
        }
        let (_challenge, proof) = crate::image_mapping::proof()?;
        self.request_send(&Command::OfferMapping { image, proof })?;
        match self.control()? {
            Control::Mapping(offer) => Ok(offer),
            _ => bail!("expected a terminal image mapping offer"),
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    pub fn accept_mapping(
        &mut self,
        offer: lyrel_wire::push::MapOffer,
    ) -> Result<Option<crate::ImageMapping>> {
        self.request_send(&Command::AcceptMapping(offer.id))?;
        match self.control()? {
            Control::MappingAccepted { id, file } if id == offer.id => {
                let Some(file) = file else {
                    return Ok(None);
                };
                match crate::ImageMapping::open(offer, file) {
                    Ok(mapping) => Ok(Some(mapping)),
                    Err(error) => {
                        self.request_send(&Command::Unmap(id))?;
                        Err(error)
                    }
                }
            }
            _ => bail!("expected terminal image mapping acceptance"),
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    pub fn release_mapping(&mut self, mapping: crate::ImageMapping) -> Result<()> {
        let id = mapping.lease;
        drop(mapping);
        self.request_send(&Command::Unmap(id))
    }

    pub fn resource(
        &mut self,
        resource: lyrel_wire::terminal::ResourceId,
    ) -> Result<lyrel_wire::terminal::ResourceContent> {
        let screen_rev = self.screen.as_ref().map_or(0, |screen| screen.rev);
        match self.request(ClientRequest::ReadResource {
            resource,
            screen_rev,
        })? {
            ClientResponse::Resource(content) => Ok(content),
            _ => bail!("expected a terminal resource"),
        }
    }

    pub fn text(&self) -> String {
        render(self.rows(), false)
    }

    fn receive(&mut self, deadline: Instant) -> Result<Option<Incoming>> {
        let timeout = deadline.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Ok(None);
        }
        self.wire
            .read_timeout(timeout.max(Duration::from_millis(1)))?;
        let Some((channel, payload)) = self.wire.receive()? else {
            return Ok(None);
        };
        Ok(Some(match channel {
            CONTROL => match decode_payload(payload)? {
                Control::Image { image, result } => {
                    let download = self
                        .download
                        .as_mut()
                        .filter(|download| download.image == image)
                        .context("unsolicited terminal image")?;
                    match result {
                        Ok(header) => {
                            if download.header.is_some()
                                || !matches!(header.channels, 3 | 4)
                                || header.bytes == 0
                                || header.bytes > lyrel_wire::holder::CHECKPOINT_BYTES
                                || header
                                    .width
                                    .checked_mul(header.height)
                                    .and_then(|px| px.checked_mul(header.channels as usize))
                                    != Some(header.bytes)
                            {
                                bail!("invalid image dimensions or length");
                            }
                            download.pixels = Vec::with_capacity(header.bytes);
                            download.header = Some(header);
                            Incoming::ImageProgress
                        }
                        Err(error) => {
                            self.download = None;
                            Incoming::Image(image, Err(anyhow::anyhow!(error)))
                        }
                    }
                }
                control => Incoming::Control(control),
            },
            DISPLAY => Incoming::Display(decode_payload(payload)?),
            EVENTS => Incoming::Event(decode_payload(payload)?),
            SURFACE => Incoming::Surface(decode_payload(payload)?),
            WORKSPACE_EVENTS => Incoming::WorkspaceEvent(decode_payload(payload)?),
            BULK => {
                if let Some(dl) = self.bytes_download.as_mut() {
                    if payload.is_empty() || dl.data.len() + payload.len() > dl.total_bytes {
                        bail!("invalid bulk fragment length");
                    }
                    dl.data.extend_from_slice(payload);
                    let received = dl.data.len();
                    if received == dl.total_bytes
                        || received - dl.acknowledged >= lyrel_wire::push::BULK_ACK_BYTES
                    {
                        self.wire.send(CONTROL, &Command::BulkCredit { received })?;
                        dl.acknowledged = received;
                    }
                    if received == dl.total_bytes {
                        let done = self.bytes_download.take().unwrap();
                        Incoming::BulkDone(done.kind, done.data)
                    } else {
                        Incoming::ImageProgress
                    }
                } else {
                    let download = self
                        .download
                        .as_mut()
                        .context("unsolicited terminal image fragment")?;
                    let header = download
                        .header
                        .context("image fragment before its header")?;
                    if payload.is_empty() || download.pixels.len() + payload.len() > header.bytes {
                        bail!("invalid terminal image fragment length");
                    }
                    download.pixels.extend_from_slice(payload);
                    let received = download.pixels.len();
                    if received == header.bytes
                        || received - download.acknowledged >= lyrel_wire::push::BULK_ACK_BYTES
                    {
                        self.wire
                            .send(CONTROL, &Command::ImageCredit { received })?;
                        download.acknowledged = received;
                    }
                    if received == header.bytes {
                        let download = self.download.take().unwrap();
                        Incoming::Image(
                            download.image,
                            Ok(ResourceContent::Pixels {
                                width: header.width,
                                height: header.height,
                                channels: header.channels,
                                bytes: download.pixels,
                            }),
                        )
                    } else {
                        Incoming::ImageProgress
                    }
                }
            }
            _ => bail!("unknown terminal channel {channel}"),
        }))
    }

    fn poison(&mut self) {
        self.poisoned = true;
        let _ = self.wire.close();
    }

    /// Send a CONTROL request frame, refusing to write anything on a poisoned
    /// connection so reuse fails with the poisoned error rather than a bare
    /// broken-pipe write failure.
    fn request_send(&mut self, message: &Command) -> Result<()> {
        if self.poisoned {
            bail!(POISONED);
        }
        Ok(self.wire.send(CONTROL, message)?)
    }

    fn control(&mut self) -> Result<Control> {
        if self.poisoned {
            bail!(POISONED);
        }
        let deadline = Instant::now() + self.response_timeout;
        while let Some(incoming) = self.receive(deadline)? {
            if matches!(incoming, Incoming::ImageProgress) {
                continue;
            }
            match incoming {
                Incoming::Control(Control::Probe(nonce)) => {
                    self.wire.send(CONTROL, &Command::Pong(nonce))?
                }
                Incoming::Control(control @ Control::MappingWithdrawn(_)) => {
                    self.notices.push_back(Incoming::Control(control));
                }
                Incoming::Control(Control::Reply(response)) if self.input_requests > 0 => {
                    self.input_requests -= 1;
                    self.notices.push_back(Incoming::Input(response));
                }
                Incoming::Control(
                    control @ (Control::SaveProgress { .. } | Control::SaveFinished { .. }),
                ) => {
                    self.notices.push_back(Incoming::Control(control));
                }
                Incoming::Control(Control::Error { code, message }) => {
                    bail!("{code}: {message}")
                }
                Incoming::Control(reply) => return Ok(reply),
                notice => self.notices.push_back(notice),
            }
        }
        // CONTROL frames carry no request IDs: after a timed-out reply the
        // stream is permanently misaligned, so poison this client and drop the
        // socket instead of letting the next call read a stale late frame.
        self.poison();
        bail!("terminal control reply timed out")
    }
}

fn check_response(response: ClientResponse) -> Result<ClientResponse> {
    match response {
        ClientResponse::Error { code, message } if code == "PermissionDenied" => {
            Err(anyhow::Error::new(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{code}: {message}"),
            )))
        }
        ClientResponse::Error { code, message } => bail!("{code}: {message}"),
        response => Ok(response),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use lyrel_transport::Endpoint;
    use lyrel_wire::agent::{
        AgentRequest, AgentResponse, BlockActivityState, BlockLifecycleSnapshot, Freshness,
        SignalSource, WaitResult,
    };
    use lyrel_wire::frame;
    use lyrel_wire::push::Control;

    use super::*;

    /// Handshake a real loopback connection pair through the public `Endpoint`
    /// machinery so tests exercise the true `Mux` framing path.
    fn handshaken_pair() -> (PushClient, Mux) {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind loopback test listener");
        let endpoint = Endpoint::new(listener.local_addr().unwrap());
        let server_endpoint = endpoint.clone();
        let accept = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept test connection");
            server_endpoint
                .accept_push(stream)
                .expect("server handshake")
        });
        let client_wire = endpoint.connect_push().expect("client handshake");
        let server_wire = accept.join().expect("server thread");
        (PushClient::from_wire(client_wire, None), server_wire)
    }

    fn fake_snapshot(block: uuid::Uuid, cursor: u64) -> BlockLifecycleSnapshot {
        BlockLifecycleSnapshot {
            block_id: block,
            state: BlockActivityState::Idle,
            task_gen: 0,
            source: SignalSource::Runtime,
            observed_at: 0,
            freshness: Freshness::Unknown,
            cursor,
            exit_code: None,
            message: None,
        }
    }

    fn recv_command(wire: &mut Mux) -> Option<Command> {
        loop {
            match wire.receive() {
                Ok(Some((_channel, payload))) => {
                    if let Ok(command) = frame::decode_payload::<Command>(payload) {
                        return Some(command);
                    }
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                Err(_) => return None,
            }
        }
    }

    /// One silent server that never answers CONTROL requests: the client's
    /// reply wait must hit its (shortened) timeout.
    #[test]
    fn control_reply_timeout_poisons_client_closes_socket_and_refuses_reuse() {
        let (mut client, mut server) = handshaken_pair();
        client.response_timeout = Duration::from_millis(60);

        let err = client
            .api_list()
            .expect_err("silent server must time out the control reply");
        assert!(
            format!("{err:#}").contains("timed out"),
            "unexpected error: {err:#}"
        );
        assert!(client.is_poisoned(), "timeout must poison the client");

        // The dropped frame is still readable, but the socket must then be at
        // EOF: the poisoned client closed its side for good.
        let (_channel, _payload) = server
            .receive()
            .expect("server reads the in-flight request")
            .expect("request frame");
        assert!(
            server.receive().is_err(),
            "server must observe the closed socket after poison"
        );

        let started = Instant::now();
        let again = client
            .api_list()
            .expect_err("poisoned client must refuse reuse");
        assert!(
            format!("{again:#}").contains("poisoned"),
            "reuse error must name the poisoned state: {again:#}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "poisoned refusal must fail fast, took {:?}",
            started.elapsed()
        );
        // Every CONTROL helper must honor the poisoned circuit breaker too.
        let desc_err = client
            .api_describe("workspace.snapshot")
            .expect_err("api_describe must refuse poisoned client");
        assert!(format!("{desc_err:#}").contains("poisoned"));
        let sub_err = client
            .subscribe_workspace(uuid::Uuid::new_v4())
            .expect_err("subscribe_workspace must refuse poisoned client");
        assert!(format!("{sub_err:#}").contains("poisoned"));
    }

    /// Drive `agent_wait` against a scripted server: every slice must respect
    /// `MAX_AGENT_WAIT_SLICE_MS`, the loop must keep consuming the total
    /// budget, and each request must chain the previous cursor.
    #[test]
    fn agent_wait_chunks_total_timeout_into_atomic_cursor_slices() {
        let (mut client, mut server) = handshaken_pair();
        let block = uuid::Uuid::new_v4();
        let seen: Arc<Mutex<Vec<(u64, Option<u64>)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_server = seen.clone();
        let server_thread = std::thread::spawn(move || {
            let mut seq = 0u64;
            while let Some(command) = recv_command(&mut server) {
                match command {
                    Command::Agent(AgentRequest::Wait {
                        timeout_ms,
                        since_cursor,
                        ..
                    }) => {
                        seen_server.lock().unwrap().push((timeout_ms, since_cursor));
                        server
                            .send(
                                CONTROL,
                                &Control::Agent(AgentResponse::Wait(WaitResult {
                                    snapshot: fake_snapshot(block, seq + 1),
                                    events: Vec::new(),
                                    cursor: seq + 1,
                                    timed_out: true,
                                })),
                            )
                            .expect("server reply");
                        seq += 1;
                    }
                    other => panic!("unexpected test request: {other:?}"),
                }
            }
        });

        let result = client
            .agent_wait(block, None, Some(Duration::from_millis(30)), Vec::new())
            .expect("chunked wait");
        assert!(result.timed_out);
        let requests = seen.lock().unwrap().clone();
        drop(client);
        server_thread.join().expect("server thread");

        assert!(
            requests.len() > 1,
            "a 30 ms total budget must slice more than once: {requests:?}"
        );
        for (slice_ms, _) in &requests {
            assert!(
                *slice_ms <= lyrel_wire::agent::MAX_AGENT_WAIT_SLICE_MS,
                "no slice may exceed the server-side cap: {requests:?}"
            );
        }
        // Cursors chain atomically: each request resumes where the last replied.
        let mut expected_cursor = None;
        for (_, since_cursor) in &requests {
            assert_eq!(since_cursor, &expected_cursor, "cursor chain: {requests:?}");
            expected_cursor = Some(expected_cursor.unwrap_or(0) + 1);
        }
    }

    /// With no total timeout the wait loops across 5-second slices until an
    /// event finally arrives, chaining cursors the whole way.
    #[test]
    fn agent_wait_without_budget_loops_until_event_and_chains_cursor() {
        let (mut client, mut server) = handshaken_pair();
        let block = uuid::Uuid::new_v4();
        let server_thread = std::thread::spawn(move || {
            for seq in 0u64.. {
                match recv_command(&mut server) {
                    Some(Command::Agent(AgentRequest::Wait {
                        timeout_ms,
                        since_cursor,
                        ..
                    })) => {
                        assert_eq!(
                            timeout_ms,
                            lyrel_wire::agent::MAX_AGENT_WAIT_SLICE_MS,
                            "indefinite waits use the full server slice"
                        );
                        // The very first slice starts from the caller's cursor
                        // (None here); every later slice chains the last reply.
                        assert_eq!(
                            since_cursor,
                            if seq == 0 { None } else { Some(seq) },
                            "cursor chain broken at {seq}"
                        );
                        let timed_out = seq < 2;
                        server
                            .send(
                                CONTROL,
                                &Control::Agent(AgentResponse::Wait(WaitResult {
                                    snapshot: fake_snapshot(block, seq + 1),
                                    events: Vec::new(),
                                    cursor: seq + 1,
                                    timed_out,
                                })),
                            )
                            .expect("server reply");
                        if !timed_out {
                            return;
                        }
                    }
                    other => panic!("unexpected test request: {other:?}"),
                }
            }
        });

        let result = client
            .agent_wait(block, None, None, Vec::new())
            .expect("indefinite wait ends on event");
        assert!(!result.timed_out, "event arrival ends the loop");
        assert_eq!(result.cursor, 3);
        drop(client);
        server_thread.join().expect("server thread");
    }
}
