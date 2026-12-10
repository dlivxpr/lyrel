//! Pure-state TSP v1 protocol engine driven by `lyrel-runtime`.
//!
//! `lyrel-vt` stays completely unaware of TSP semantics; all document trees,
//! chunk reassembly, Blob storage, resource budgets, and `ev: ack` state live
//! here.

pub mod budget;
pub mod framing;
pub mod protocol;
pub mod tree;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub use budget::{
    BLOB_CAP_BYTES, CHUNK_STAGING_MAX_BYTES, CHUNK_TIMEOUT, DEFAULT_GLOBAL_BUDGET_BYTES,
    GlobalBudget, Limits, MAX_ACTIVE_NODES, SETTLED_BUDGET_BYTES,
};
pub use framing::{
    ReverseFraming, encode_event, encode_reply, encode_reverse, escape_c1_for_osc877,
};
pub use protocol::{
    CloseMsg, DEFAULT_APC_LIMIT, DEFAULT_CREDITS, Font, FrameMsg, MAX_BLOB_BYTES, Mode, OpenMsg,
    PROTOCOL_VERSION, ParsedApc, Region, SAFE_KINDS, SheetMsg, TERMINAL_FEATURES, WireNode,
    blob_sha256_hex, parse_apc_content,
};
pub use tree::{Surface, SurfaceNode, SurfaceSnapshot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TspIntegrityError {
    MissingSurface,
    MissingBlob,
}

/// Complete parser-safe snapshot of `TspEngine` state for in-memory Holder handover.
/// Open chunk reassembly buffers are intentionally excluded; handover freezes at the
/// last parser-safe cut before any open APC/chunk and replays the pinned tail.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TspStateSnapshot {
    pub surfaces: BTreeMap<String, Surface>,
    pub live_surface_id: Option<String>,
    pub blobs: Vec<StoredBlob>,
    pub settled_seq: u64,
    pub program_features: Vec<String>,
    pub revision: u64,
    #[serde(default)]
    pub environment: TspEnvironment,
}

/// Live terminal environment reported by the controlling window.
///
/// Defaults preserve the historical hardcoded handshake values so older
/// clients that omit environment metadata keep working unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TspEnvironment {
    pub cell_width: u32,
    pub cell_height: u32,
    pub dark: bool,
    pub hour12: bool,
    pub visible: bool,
}

impl Default for TspEnvironment {
    fn default() -> Self {
        Self {
            cell_width: 8,
            cell_height: 17,
            dark: true,
            hour12: false,
            visible: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredBlob {
    pub id: String,
    pub mime: Option<String>,
    pub data: Vec<u8>,
}

struct ChunkBuffer {
    verb: String,
    params: Vec<(String, String)>,
    body: Vec<u8>,
    started: Instant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceUpdate {
    pub surface_id: String,
    pub seq: u64,
    pub payload: Value,
}

#[derive(Clone, Debug, Default)]
pub struct ApcOutcome {
    /// Synchronous reply (`hello` or `blobs`) to write via Holder `Request::Reply`
    /// keyed by the APC end offset before trailing bytes (such as `DA1`) are fed.
    pub sync_reply: Option<Vec<u8>>,
    /// Incremental surface updates to forward to attached v3 clients.
    pub updates: Vec<SurfaceUpdate>,
    /// Optional error/gone events to emit back to the program.
    pub events: Vec<Vec<u8>>,
}

pub struct TspEngine {
    framing: ReverseFraming,
    limits: Limits,
    global_budget: Arc<GlobalBudget>,
    term_version: String,
    surfaces: BTreeMap<String, Surface>,
    live_surface_id: Option<String>,
    blobs: HashMap<String, StoredBlob>,
    blob_order: Vec<String>,
    blob_bytes: usize,
    settled_bytes: usize,
    global_reserved: usize,
    settled_seq: u64,
    chunks: HashMap<String, ChunkBuffer>,
    visible_windows: HashSet<Uuid>,
    environment: TspEnvironment,
    environment_owner: Option<Uuid>,
    program_features: Vec<String>,
    revision: u64,
}

impl TspEngine {
    pub fn new(framing: ReverseFraming, global_budget: Arc<GlobalBudget>) -> Self {
        Self::with_limits(framing, Limits::default(), global_budget)
    }

    pub fn with_limits(
        framing: ReverseFraming,
        limits: Limits,
        global_budget: Arc<GlobalBudget>,
    ) -> Self {
        Self {
            framing,
            limits,
            global_budget,
            term_version: env!("CARGO_PKG_VERSION").to_owned(),
            surfaces: BTreeMap::new(),
            live_surface_id: None,
            blobs: HashMap::new(),
            blob_order: Vec::new(),
            blob_bytes: 0,
            settled_bytes: 0,
            global_reserved: 0,
            settled_seq: 0,
            chunks: HashMap::new(),
            visible_windows: HashSet::new(),
            environment: TspEnvironment::default(),
            environment_owner: None,
            program_features: Vec::new(),
            revision: 0,
        }
    }

    pub fn environment(&self) -> TspEnvironment {
        self.environment
    }

    pub fn framing(&self) -> ReverseFraming {
        self.framing
    }

    pub fn set_framing(&mut self, framing: ReverseFraming) {
        self.framing = framing;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn has_open_chunk(&self) -> bool {
        !self.chunks.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty() && self.blobs.is_empty() && self.chunks.is_empty()
    }

    /// Real integrity verification of all TSP surfaces and Blobs.
    pub fn verify_integrity(&self) -> Result<(), TspIntegrityError> {
        for (id, blob) in &self.blobs {
            if blob_sha256_hex(&blob.data) != *id {
                return Err(TspIntegrityError::MissingBlob);
            }
        }
        for (id, surface) in &self.surfaces {
            if surface.id != *id {
                return Err(TspIntegrityError::MissingSurface);
            }
            if surface.tombstone {
                continue;
            }
            let nodes = surface.nodes();
            for region in ["main", "dock", "layer"] {
                if !nodes.contains_key(region) {
                    return Err(TspIntegrityError::MissingSurface);
                }
            }
            for node in nodes.values() {
                for child_id in &node.children {
                    if !nodes.contains_key(child_id) {
                        return Err(TspIntegrityError::MissingSurface);
                    }
                }
                if let Some(blob_id) = node.props.get("blob").and_then(Value::as_str)
                    && !self.blobs.contains_key(blob_id)
                {
                    return Err(TspIntegrityError::MissingBlob);
                }
                if let Some(src) = node.props.get("src").and_then(Value::as_str)
                    && let Some(blob_id) = src.strip_prefix("blob:")
                    && !self.blobs.contains_key(blob_id)
                {
                    return Err(TspIntegrityError::MissingBlob);
                }
            }
        }
        Ok(())
    }

    pub fn integrity_ok(&self) -> bool {
        self.verify_integrity().is_ok()
    }

    pub fn export_state(&self) -> TspStateSnapshot {
        let blobs = self
            .blob_order
            .iter()
            .filter_map(|id| self.blobs.get(id).cloned())
            .collect();
        TspStateSnapshot {
            surfaces: self.surfaces.clone(),
            live_surface_id: self.live_surface_id.clone(),
            blobs,
            settled_seq: self.settled_seq,
            program_features: self.program_features.clone(),
            revision: self.revision,
            environment: self.environment,
        }
    }

    pub fn restore_state(&mut self, state: TspStateSnapshot) -> Result<(), TspIntegrityError> {
        self.release_global(self.global_reserved);
        self.surfaces = state.surfaces;
        self.live_surface_id = state.live_surface_id;
        self.environment = state.environment;
        self.environment_owner = None;
        self.blobs.clear();
        self.blob_order.clear();
        self.blob_bytes = 0;
        self.settled_bytes = 0;
        self.chunks.clear();
        self.settled_seq = state.settled_seq;
        self.program_features = state.program_features;
        self.revision = state.revision;

        let mut total_bytes = 0usize;
        for surface in self.surfaces.values_mut() {
            let bytes = surface.recompute_size();
            total_bytes = total_bytes.saturating_add(bytes);
            if surface.settled && !surface.tombstone {
                self.settled_bytes = self.settled_bytes.saturating_add(bytes);
            }
        }
        for blob in state.blobs {
            let len = blob.data.len();
            self.blob_bytes = self.blob_bytes.saturating_add(len);
            total_bytes = total_bytes.saturating_add(len);
            self.blob_order.push(blob.id.clone());
            self.blobs.insert(blob.id.clone(), blob);
        }
        self.reserve_global(total_bytes);
        self.verify_integrity()
    }

    /// Installs an internal settled `flow` surface (e.g. a Command Lens card)
    /// under the same settled-surface retention budget and tombstone eviction.
    pub fn install_lens_surface(&mut self, mut surface: Surface) -> Vec<SurfaceUpdate> {
        let mut outcome = ApcOutcome::default();
        self.settled_seq += 1;
        surface.settled = true;
        surface.settled_order = self.settled_seq;
        let bytes = surface.recompute_size();
        self.reserve_global(bytes);
        self.settled_bytes = self.settled_bytes.saturating_add(bytes);
        let id = surface.id.clone();
        let seq = surface.seq;
        let snapshot = surface.snapshot();
        self.surfaces.insert(id.clone(), surface);
        self.revision += 1;
        outcome.updates.push(SurfaceUpdate {
            surface_id: id,
            seq,
            payload: json!({ "op": "open", "snapshot": snapshot }),
        });
        self.evict_settled_if_needed(&mut outcome);
        outcome.updates
    }

    /// Removes a surface immediately (used when aborting/unfolding an active Command Lens).
    pub fn remove_surface(&mut self, id: &str) -> Option<SurfaceUpdate> {
        let removed = self.surfaces.remove(id)?;
        if self.live_surface_id.as_deref() == Some(id) {
            self.live_surface_id = None;
        }
        if removed.settled && !removed.tombstone {
            self.settled_bytes = self.settled_bytes.saturating_sub(removed.estimated_bytes);
        }
        self.release_global(removed.estimated_bytes);
        self.revision += 1;
        Some(SurfaceUpdate {
            surface_id: id.to_owned(),
            seq: removed.seq,
            payload: json!({ "op": "close", "keep": false }),
        })
    }

    pub fn surfaces(&self) -> &BTreeMap<String, Surface> {
        &self.surfaces
    }

    pub fn surface(&self, id: &str) -> Option<&Surface> {
        self.surfaces.get(id)
    }

    pub fn surface_snapshot(&self, id: &str) -> Option<SurfaceSnapshot> {
        self.surfaces.get(id).map(Surface::snapshot)
    }

    pub fn all_snapshots(&self) -> Vec<SurfaceSnapshot> {
        self.surfaces.values().map(Surface::snapshot).collect()
    }

    pub fn blob(&self, id: &str) -> Option<&StoredBlob> {
        self.blobs.get(id)
    }

    pub fn active_node_count(&self) -> usize {
        self.surfaces.values().map(Surface::active_node_count).sum()
    }

    pub fn settled_bytes(&self) -> usize {
        self.settled_bytes
    }

    pub fn blob_bytes(&self) -> usize {
        self.blob_bytes
    }

    pub fn program_supports_send(&self) -> bool {
        self.program_features.iter().any(|f| f == "send")
    }

    /// Returns the active sendable surface ID when the program negotiated
    /// `features: ["send"]` and opened a live surface with `sendable: true`
    /// (either on the surface or on an editable `editor`/`input` node).
    pub fn sendable_surface_id(&self) -> Option<&str> {
        if !self.program_supports_send() {
            return None;
        }
        let is_sendable = |s: &Surface| {
            s.open && !s.tombstone && (s.sendable || s.sendable_editor_id().is_some())
        };
        if let Some(live_id) = self.live_surface_id.as_deref()
            && let Some(surface) = self.surfaces.get(live_id)
            && is_sendable(surface)
        {
            return Some(surface.id.as_str());
        }
        self.surfaces
            .values()
            .find(|s| is_sendable(s))
            .map(|s| s.id.as_str())
    }

    /// Encodes a structured TSP `send` draft event for a `sendable: true` surface
    /// without requiring raw PTY injection authorization.
    pub fn encode_send_draft(
        &self,
        surface_id: &str,
        text: &str,
        submit: bool,
    ) -> Result<Vec<u8>, &'static str> {
        if !self.program_supports_send() {
            return Err("TSP program did not negotiate features: [\"send\"]");
        }
        let surface = self.surfaces.get(surface_id).ok_or("unknown surface")?;
        let editor_id = surface.sendable_editor_id();
        if !surface.open || surface.tombstone || (!surface.sendable && editor_id.is_none()) {
            return Err("TSP surface is not sendable");
        }
        let mut payload = json!({
            "ev": "send",
            "sf": surface_id,
            "text": text,
            "submit": submit,
        });
        if let Some(id) = editor_id
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("id".into(), Value::String(id.to_owned()));
        }
        Ok(encode_event(self.framing, &payload))
    }

    /// Handles a shell prompt (`OSC 133;A`): per TSP v1 spec, the program is gone.
    /// Discards all `inline` and `screen` surfaces (including closed ones), closes
    /// any still-open `flow` surfaces with `keep: true`, and clears program features
    /// and open chunk buffers.
    pub fn on_prompt_start(&mut self) -> Vec<SurfaceUpdate> {
        self.program_features.clear();
        self.chunks.clear();
        let mut outcome = ApcOutcome::default();
        let to_discard: Vec<String> = self
            .surfaces
            .values()
            .filter(|s| matches!(s.mode, Mode::Inline | Mode::Screen))
            .map(|s| s.id.clone())
            .collect();
        for id in to_discard {
            if let Some(update) = self.remove_surface(&id) {
                outcome.updates.push(update);
            }
        }
        let open_flows: Vec<String> = self
            .surfaces
            .values()
            .filter(|s| s.mode == Mode::Flow && s.open && !s.tombstone)
            .map(|s| s.id.clone())
            .collect();
        for id in open_flows {
            self.close_surface_internal(&id, true, &mut outcome);
        }
        outcome.updates
    }

    /// Encodes a `resize` event for every open listening surface using the
    /// live controller environment.
    pub fn encode_resize_events(&self, cols: u32) -> Vec<Vec<u8>> {
        self.encode_environment_events(cols, true, false, false)
    }

    /// Updates visibility for an attached window without environment metadata
    /// (legacy clients and initial attach).
    ///
    /// When no controller currently owns the environment, aggregate window
    /// visibility is reflected in `ev: "visible"`. When all windows are
    /// detached or hidden, `record_paint` will not emit `ev: "ack"`.
    pub fn set_window_visibility(&mut self, window: Uuid, visible: bool) -> Vec<Vec<u8>> {
        self.set_window_environment(window, false, visible, None, None, None, 0)
    }

    /// Applies a window visibility and environment report.
    ///
    /// Every attached window updates its own paint visibility so `record_paint`
    /// can fall back to a visible read-only observer while the controller is
    /// hidden. Only the controlling window (`is_controller`) may update the
    /// shared `cell`, `dark`, `hour12`, and `visible` environment or trigger
    /// `resize`, `theme`, and `visible` events.
    pub fn set_window_environment(
        &mut self,
        window: Uuid,
        is_controller: bool,
        visible: bool,
        cell: Option<(u32, u32)>,
        dark: Option<bool>,
        hour12: Option<bool>,
        cols: u32,
    ) -> Vec<Vec<u8>> {
        if visible {
            self.visible_windows.insert(window);
        } else {
            self.visible_windows.remove(&window);
        }

        let claiming_ownership = is_controller && self.environment_owner != Some(window);
        let owns_environment = is_controller || self.environment_owner == Some(window);
        if is_controller {
            self.environment_owner = Some(window);
        }

        let mut next = self.environment;
        let mut resize_changed = false;
        let mut theme_changed = false;
        if owns_environment {
            if let Some((w, h)) = cell
                && w > 0
                && h > 0
                && (next.cell_width != w || next.cell_height != h)
            {
                next.cell_width = w;
                next.cell_height = h;
                resize_changed = true;
            }
            if let Some(h12) = hour12
                && next.hour12 != h12
            {
                next.hour12 = h12;
                resize_changed = true;
            }
            if let Some(d) = dark
                && next.dark != d
            {
                next.dark = d;
                theme_changed = true;
            }
            next.visible = visible;
        } else if self.environment_owner.is_none() {
            next.visible = !self.visible_windows.is_empty();
        }

        // A controller's first report is authoritative even when its `visible`
        // value matches the earlier aggregate attach heuristic.
        let visible_changed = claiming_ownership || next.visible != self.environment.visible;
        self.environment = next;
        if !resize_changed && !theme_changed && !visible_changed {
            return Vec::new();
        }
        // Deliver metric and theme updates before `visible` so programs that
        // redraw on show already observe the current cell size and appearance.
        self.encode_environment_events(cols, resize_changed, theme_changed, visible_changed)
    }

    pub fn detach_window(&mut self, window: Uuid) -> Vec<Vec<u8>> {
        self.visible_windows.remove(&window);
        if self.environment_owner == Some(window) {
            self.environment_owner = None;
        }
        self.sync_unowned_visibility()
    }

    /// Releases environment ownership when control moves to another client
    /// (or to no client). Until the new controller reports its environment,
    /// aggregate window visibility applies so legacy controllers keep working.
    pub fn set_controller(&mut self, controller: Option<Uuid>) -> Vec<Vec<u8>> {
        if self.environment_owner.is_some() && self.environment_owner != controller {
            self.environment_owner = None;
        }
        self.sync_unowned_visibility()
    }

    fn sync_unowned_visibility(&mut self) -> Vec<Vec<u8>> {
        if self.environment_owner.is_some() {
            return Vec::new();
        }
        let visible = !self.visible_windows.is_empty();
        if self.environment.visible == visible {
            return Vec::new();
        }
        self.environment.visible = visible;
        self.encode_environment_events(0, false, false, true)
    }

    fn encode_environment_events(
        &self,
        cols: u32,
        include_resize: bool,
        include_theme: bool,
        include_visible: bool,
    ) -> Vec<Vec<u8>> {
        let env = self.environment;
        let mut events = Vec::new();
        for surface in self
            .surfaces
            .values()
            .filter(|s| s.open && s.listen && !s.tombstone)
        {
            if include_resize {
                events.push(encode_event(
                    self.framing,
                    &json!({
                        "ev": "resize",
                        "sf": surface.id,
                        "cols": cols,
                        "cell": { "w": env.cell_width, "h": env.cell_height },
                        "visible": env.visible,
                        "dark": env.dark,
                        "hour12": env.hour12,
                    }),
                ));
            }
            if include_theme {
                events.push(encode_event(
                    self.framing,
                    &json!({
                        "ev": "theme",
                        "sf": surface.id,
                        "dark": env.dark,
                    }),
                ));
            }
            if include_visible {
                events.push(encode_event(
                    self.framing,
                    &json!({
                        "ev": "visible",
                        "sf": surface.id,
                        "visible": env.visible,
                    }),
                ));
            }
        }
        events
    }

    pub fn visible_window_count(&self) -> usize {
        self.visible_windows.len()
    }

    /// Processes a `DisplayPainted` confirmation from a window.
    ///
    /// - Never emits `ack` if `surface.listen == false` or `seq <= surface.acked_seq`.
    /// - Never emits `ack` when no window is visible (all windows detached/hidden).
    /// - Prefers the controller window when the controller is visible; falls back
    ///   to any visible read-only observer when the controller is absent or hidden.
    /// - Deduplicates per `(surface_id, seq)`.
    pub fn record_paint(
        &mut self,
        window: Uuid,
        controller: Option<Uuid>,
        surface_id: &str,
        seq: u64,
    ) -> Option<Vec<u8>> {
        if !self.visible_windows.contains(&window) {
            return None;
        }
        let controller_visible = controller.is_some_and(|c| self.visible_windows.contains(&c));
        if controller_visible && controller != Some(window) {
            // Controller is visible; wait for controller's DisplayPainted.
            return None;
        }
        let surface = self.surfaces.get_mut(surface_id)?;
        if !surface.listen || seq == 0 || seq <= surface.acked_seq || seq > surface.seq {
            return None;
        }
        surface.acked_seq = seq;
        Some(encode_event(
            self.framing,
            &json!({
                "ev": "ack",
                "sf": surface_id,
                "s": seq,
            }),
        ))
    }

    /// Validates and encodes a user interaction event. Strictly rejects events
    /// from non-controller (read-only observer) windows and any client-submitted
    /// `lyrel.*` reserved event names.
    pub fn encode_interaction_event(
        &self,
        is_controller: bool,
        surface_id: &str,
        event: Value,
    ) -> Result<Vec<u8>, &'static str> {
        if !is_controller {
            return Err("read-only observers cannot submit interactive TSP events");
        }
        if event
            .as_object()
            .and_then(|obj| obj.get("ev"))
            .and_then(Value::as_str)
            .is_some_and(|ev| ev.starts_with("lyrel."))
        {
            return Err("client cannot submit reserved lyrel.* TSP events");
        }
        self.encode_trusted_event(surface_id, event)
    }

    /// Encodes a runtime-signed trusted event (including `lyrel.*` reserved events
    /// such as `lyrel.patch_result`) for delivery back to the terminal process.
    pub fn encode_trusted_event(
        &self,
        surface_id: &str,
        mut event: Value,
    ) -> Result<Vec<u8>, &'static str> {
        let surface = self.surfaces.get(surface_id).ok_or("unknown surface")?;
        if !surface.listen || surface.tombstone {
            return Err("surface is not listening for events");
        }
        let Some(obj) = event.as_object_mut() else {
            return Err("TSP event must be a JSON object");
        };
        obj.entry("sf".to_owned())
            .or_insert_with(|| Value::String(surface_id.to_owned()));
        Ok(encode_event(self.framing, &event))
    }

    /// Handles one in-band APC payload (the bytes after `ESC _ tsp;` and before ST/BEL).
    pub fn handle_apc(
        &mut self,
        content: &[u8],
        cursor_anchor: u64,
        cols: u32,
        now: Instant,
    ) -> ApcOutcome {
        self.expire_stale_chunks(now);
        let mut outcome = ApcOutcome::default();
        let Some(parsed) = parse_apc_content(content) else {
            return outcome;
        };

        // Chunk reassembly (`c=<id>`, optional `m=1`).
        if let Some(chunk_id) = parsed.param("c") {
            let more = parsed.param("m") == Some("1");
            let entry = self
                .chunks
                .entry(chunk_id.to_owned())
                .or_insert_with(|| ChunkBuffer {
                    verb: parsed.verb.to_owned(),
                    params: parsed
                        .params
                        .iter()
                        .filter(|(k, _)| *k != "c" && *k != "m")
                        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                        .collect(),
                    body: Vec::new(),
                    started: now,
                });
            if entry.body.len().saturating_add(parsed.body.len()) > self.limits.chunk_staging_bytes
            {
                self.chunks.remove(chunk_id);
                outcome.events.push(encode_event(
                    self.framing,
                    &json!({
                        "ev": "error",
                        "msg": "chunk reassembly staging limit exceeded",
                    }),
                ));
                return outcome;
            }
            entry.body.extend_from_slice(parsed.body);
            if more {
                return outcome;
            }
            let assembled = self.chunks.remove(chunk_id).unwrap();
            let param_refs: Vec<(&str, &str)> = assembled
                .params
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            self.dispatch(
                &assembled.verb,
                &param_refs,
                &assembled.body,
                cursor_anchor,
                cols,
                &mut outcome,
            );
            return outcome;
        }

        self.dispatch(
            parsed.verb,
            &parsed.params,
            parsed.body,
            cursor_anchor,
            cols,
            &mut outcome,
        );
        outcome
    }

    fn expire_stale_chunks(&mut self, now: Instant) {
        let timeout = self.limits.chunk_timeout;
        self.chunks
            .retain(|_, buf| now.saturating_duration_since(buf.started) <= timeout);
    }

    fn dispatch(
        &mut self,
        verb: &str,
        params: &[(&str, &str)],
        body: &[u8],
        cursor_anchor: u64,
        cols: u32,
        outcome: &mut ApcOutcome,
    ) {
        match verb {
            "q" => self.handle_query(body, cols, outcome),
            "o" => self.handle_open(body, cursor_anchor, outcome),
            "f" => self.handle_frame(body, outcome),
            "b" => self.handle_blob(params, body, outcome),
            "s" => self.handle_sheet(body, outcome),
            "x" => self.handle_close(body, outcome),
            _ => {}
        }
    }

    fn handle_query(&mut self, body: &[u8], cols: u32, outcome: &mut ApcOutcome) {
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(body) else {
            return;
        };
        match map.get("q").and_then(Value::as_str) {
            Some("hello") => {
                // Per TSP v1 spec: a hello whose `v` list lacks `1` gets no reply.
                if let Some(versions) = map.get("v").and_then(Value::as_array)
                    && !versions
                        .iter()
                        .any(|v| v.as_u64() == Some(u64::from(PROTOCOL_VERSION)))
                {
                    return;
                }
                self.program_features = map
                    .get("features")
                    .and_then(Value::as_array)
                    .map(|features| {
                        features
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let env = self.environment;
                let reply = json!({
                    "r": "hello",
                    "v": PROTOCOL_VERSION,
                    "term": "lyrel",
                    "ver": self.term_version,
                    "kinds": SAFE_KINDS,
                    "features": TERMINAL_FEATURES,
                    "apc": DEFAULT_APC_LIMIT,
                    "credits": DEFAULT_CREDITS,
                    "cols": cols,
                    "cell": { "w": env.cell_width, "h": env.cell_height },
                    "dark": env.dark,
                    "hour12": env.hour12,
                    "visible": env.visible,
                });
                outcome.sync_reply = Some(encode_reply(self.framing, &reply));
            }
            Some("blobs") => {
                let ids = map
                    .get("ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .filter(|id| self.blobs.contains_key(*id))
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let reply = json!({
                    "r": "blobs",
                    "have": ids,
                });
                outcome.sync_reply = Some(encode_reply(self.framing, &reply));
            }
            _ => {}
        }
    }

    fn handle_open(&mut self, body: &[u8], cursor_anchor: u64, outcome: &mut ApcOutcome) {
        let Ok(msg) = serde_json::from_slice::<OpenMsg>(body) else {
            return;
        };
        if msg.id.is_empty() {
            outcome.events.push(encode_event(
                self.framing,
                &json!({ "ev": "error", "msg": "open missing id" }),
            ));
            return;
        }
        let id = msg.id.clone();
        if msg.adopt == Some(true) {
            if let Some(existing) = self.surfaces.get(&id)
                && existing.open
                && !existing.tombstone
            {
                // Adopting an already-live surface does nothing.
                return;
            }
            if self
                .surfaces
                .get(&id)
                .is_some_and(|s| !s.tombstone && s.mode == Mode::Inline)
            {
                // Close any other live inline surface and discard any live screen surface.
                let other_inline: Vec<String> = self
                    .surfaces
                    .values()
                    .filter(|s| s.id != id && s.open && s.mode == Mode::Inline)
                    .map(|s| s.id.clone())
                    .collect();
                for oid in other_inline {
                    self.close_surface_internal(&oid, true, outcome);
                }
                let screens: Vec<String> = self
                    .surfaces
                    .values()
                    .filter(|s| s.id != id && s.open && s.mode == Mode::Screen)
                    .map(|s| s.id.clone())
                    .collect();
                for sid in screens {
                    self.close_surface_internal(&sid, false, outcome);
                }
                let existing = self.surfaces.get_mut(&id).unwrap();
                if existing.settled {
                    self.settled_bytes =
                        self.settled_bytes.saturating_sub(existing.estimated_bytes);
                }
                existing.open = true;
                existing.settled = false;
                if let Some(title) = msg.title {
                    existing.title = Some(title);
                }
                if let Some(role) = msg.role {
                    existing.chat = msg.chat.unwrap_or(existing.chat) || role == "omp.session";
                    existing.role = Some(role);
                } else if let Some(chat) = msg.chat {
                    existing.chat = chat;
                }
                if let Some(listen) = msg.listen {
                    existing.listen = listen;
                }
                if let Some(font) = msg.font {
                    existing.font = font;
                }
                if let Some(sendable) = msg.sendable {
                    existing.sendable = sendable;
                }
                self.live_surface_id = Some(id.clone());
                self.revision += 1;
                outcome.updates.push(SurfaceUpdate {
                    surface_id: id.clone(),
                    seq: existing.seq,
                    payload: json!({ "op": "adopt", "snapshot": existing.snapshot() }),
                });
                return;
            }
            if msg.listen != Some(false) {
                outcome.events.push(encode_event(
                    self.framing,
                    &json!({ "ev": "gone", "ids": [id] }),
                ));
            }
            return;
        }
        // Replacement rules per TSP v1 spec (protocol/surfaces.md):
        // - A new `o` replaces the live surface of the same mode (inline/flow closed with keep:true, screen discarded).
        // - A new inline `o` also discards any live screen surface.
        let new_mode = msg.mode.unwrap_or_default();
        let to_replace: Vec<(String, bool)> = self
            .surfaces
            .values()
            .filter(|s| {
                s.open
                    && (s.mode == new_mode || (new_mode == Mode::Inline && s.mode == Mode::Screen))
            })
            .map(|s| (s.id.clone(), s.mode != Mode::Screen))
            .collect();
        for (old_id, keep) in to_replace {
            if old_id != id {
                self.close_surface_internal(&old_id, keep, outcome);
            }
        }
        let surface = Surface::open(msg, cursor_anchor);
        let initial_bytes = surface.estimated_bytes();
        self.reserve_global(initial_bytes);
        let snapshot = surface.snapshot();
        self.surfaces.insert(id.clone(), surface);
        self.live_surface_id = Some(id.clone());
        self.revision += 1;
        outcome.updates.push(SurfaceUpdate {
            surface_id: id,
            seq: 0,
            payload: json!({ "op": "open", "snapshot": snapshot }),
        });
    }

    fn handle_frame(&mut self, body: &[u8], outcome: &mut ApcOutcome) {
        let Ok(frame) = serde_json::from_slice::<FrameMsg>(body) else {
            return;
        };
        let mut remaining_nodes = self
            .limits
            .max_active_nodes
            .saturating_sub(self.active_node_count());
        let Some(surface) = self.surfaces.get_mut(&frame.sf) else {
            outcome.events.push(encode_event(
                self.framing,
                &json!({
                    "ev": "error",
                    "sf": frame.sf,
                    "s": frame.s,
                    "msg": format!("unknown surface {}", frame.sf),
                }),
            ));
            return;
        };
        let old_bytes = surface.estimated_bytes();
        for (idx, op) in frame.ops.iter().enumerate() {
            if let Err(msg) = surface.apply_op(op, &mut remaining_nodes)
                && surface.listen
            {
                outcome.events.push(encode_event(
                    self.framing,
                    &json!({
                        "ev": "error",
                        "sf": frame.sf,
                        "s": frame.s,
                        "op": idx as u64,
                        "msg": msg,
                    }),
                ));
            }
        }
        surface.seq = surface.seq.max(frame.s);
        let new_bytes = surface.recompute_size();
        let listen = surface.listen;
        let seq = surface.seq;
        self.adjust_global(old_bytes, new_bytes);
        self.revision += 1;
        outcome.updates.push(SurfaceUpdate {
            surface_id: frame.sf.clone(),
            seq,
            payload: json!({
                "op": "frame",
                "s": frame.s,
                "ops": frame.ops,
                "listen": listen,
            }),
        });
    }

    fn handle_blob(&mut self, params: &[(&str, &str)], body: &[u8], outcome: &mut ApcOutcome) {
        let Ok(data) = base64::engine::general_purpose::STANDARD.decode(body) else {
            return;
        };
        if data.len() > MAX_BLOB_BYTES {
            outcome.events.push(encode_event(
                self.framing,
                &json!({
                    "ev": "error",
                    "msg": "blob exceeds 16 MiB limit",
                }),
            ));
            return;
        }
        let id = blob_sha256_hex(&data);
        if self.blobs.contains_key(&id) {
            return;
        }
        let mime = params
            .iter()
            .find_map(|(k, v)| (*k == "mime").then_some((*v).to_owned()));
        let len = data.len();
        // Evict oldest blobs if over per-terminal cap or global budget.
        while self.blob_bytes.saturating_add(len) > self.limits.blob_cap_bytes
            && !self.blob_order.is_empty()
        {
            let oldest = self.blob_order.remove(0);
            if let Some(evicted) = self.blobs.remove(&oldest) {
                self.blob_bytes = self.blob_bytes.saturating_sub(evicted.data.len());
                self.release_global(evicted.data.len());
            }
        }
        if self.blob_bytes.saturating_add(len) > self.limits.blob_cap_bytes
            || !self.global_budget.try_reserve(len)
        {
            outcome.events.push(encode_event(
                self.framing,
                &json!({
                    "ev": "error",
                    "msg": "blob memory budget exceeded",
                }),
            ));
            return;
        }
        self.global_reserved += len;
        self.blob_bytes += len;
        self.blob_order.push(id.clone());
        self.blobs.insert(id.clone(), StoredBlob { id, mime, data });
        self.revision += 1;
    }

    fn handle_sheet(&mut self, body: &[u8], _outcome: &mut ApcOutcome) {
        let Ok(msg) = serde_json::from_slice::<SheetMsg>(body) else {
            return;
        };
        let target = msg.sf.as_deref().or(self.live_surface_id.as_deref());
        let Some(target_id) = target.map(str::to_owned) else {
            return;
        };
        if let Some(surface) = self.surfaces.get_mut(&target_id) {
            let old = surface.estimated_bytes();
            match msg.css {
                Some(css) => {
                    surface.sheets.insert(msg.name, css);
                }
                None => {
                    surface.sheets.remove(&msg.name);
                }
            }
            let new = surface.recompute_size();
            self.adjust_global(old, new);
            self.revision += 1;
        }
    }

    fn handle_close(&mut self, body: &[u8], outcome: &mut ApcOutcome) {
        let Ok(msg) = serde_json::from_slice::<CloseMsg>(body) else {
            return;
        };
        self.close_surface_internal(&msg.id, msg.keep, outcome);
    }

    fn close_surface_internal(&mut self, id: &str, keep: bool, outcome: &mut ApcOutcome) {
        if self.live_surface_id.as_deref() == Some(id) {
            self.live_surface_id = None;
        }
        // Per TSP v1 spec: `screen` surfaces are always discarded on close, whatever `keep` says.
        let effective_keep = keep
            && self
                .surfaces
                .get(id)
                .is_some_and(|s| s.mode != Mode::Screen);
        if !effective_keep {
            if let Some(removed) = self.surfaces.remove(id) {
                if removed.settled {
                    self.settled_bytes = self.settled_bytes.saturating_sub(removed.estimated_bytes);
                }
                self.release_global(removed.estimated_bytes);
                self.revision += 1;
                outcome.updates.push(SurfaceUpdate {
                    surface_id: id.to_owned(),
                    seq: removed.seq,
                    payload: json!({ "op": "close", "keep": false }),
                });
            }
            return;
        }
        if let Some(surface) = self.surfaces.get_mut(id) {
            let old_bytes = surface.estimated_bytes();
            surface.open = false;
            surface.keep = true;
            surface.clear_live_regions();
            let new_bytes = surface.estimated_bytes();
            if !surface.settled {
                surface.settled = true;
                self.settled_seq += 1;
                surface.settled_order = self.settled_seq;
                self.settled_bytes = self.settled_bytes.saturating_add(new_bytes);
            } else {
                self.settled_bytes = self
                    .settled_bytes
                    .saturating_sub(old_bytes)
                    .saturating_add(new_bytes);
            }
            let seq = surface.seq;
            self.adjust_global(old_bytes, new_bytes);
            self.revision += 1;
            outcome.updates.push(SurfaceUpdate {
                surface_id: id.to_owned(),
                seq,
                payload: json!({ "op": "close", "keep": true }),
            });
        }
        self.evict_settled_if_needed(outcome);
    }

    fn evict_settled_if_needed(&mut self, outcome: &mut ApcOutcome) {
        while self.settled_bytes > self.limits.settled_bytes {
            // Pick the oldest non-tombstone settled surface (preferring `flow` surfaces).
            let candidate = self
                .surfaces
                .values()
                .filter(|s| s.settled && !s.tombstone)
                .min_by_key(|s| (s.mode != Mode::Flow, s.settled_order))
                .map(|s| s.id.clone());
            let Some(id) = candidate else {
                break;
            };
            let Some(surface) = self.surfaces.get_mut(&id) else {
                break;
            };
            let freed = surface.convert_to_tombstone();
            let seq = surface.seq;
            let anchor = surface.anchor;
            self.settled_bytes = self.settled_bytes.saturating_sub(freed);
            self.release_global(freed);
            self.revision += 1;
            outcome.updates.push(SurfaceUpdate {
                surface_id: id,
                seq,
                payload: json!({
                    "op": "tombstone",
                    "anchor": anchor,
                }),
            });
        }
    }

    fn reserve_global(&mut self, bytes: usize) {
        if self.global_budget.try_reserve(bytes) {
            self.global_reserved += bytes;
        }
    }

    fn release_global(&mut self, bytes: usize) {
        let actual = bytes.min(self.global_reserved);
        self.global_reserved -= actual;
        self.global_budget.release(actual);
    }

    fn adjust_global(&mut self, old: usize, new: usize) {
        if new > old {
            self.reserve_global(new - old);
        } else {
            self.release_global(old - new);
        }
    }
}

impl Drop for TspEngine {
    fn drop(&mut self) {
        self.global_budget.release(self.global_reserved);
        self.global_reserved = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn hello_whitelist_advertises_natively_crafted_core_kinds_and_excludes_web_media_and_long_tail()
    {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let outcome = engine.handle_apc(
            br#"q;{"q":"hello","v":[1],"app":"test","features":["send"]}"#,
            42,
            100,
            Instant::now(),
        );
        let reply = outcome.sync_reply.expect("hello reply");
        let text = std::str::from_utf8(&reply).unwrap();
        assert!(text.starts_with("\x1b_tsp;r;"));
        assert!(text.ends_with("\x1b\\"));
        let json_str = &text["\x1b_tsp;r;".len()..text.len() - 2];
        let body: Value = serde_json::from_str(json_str).unwrap();
        assert_eq!(body["r"], "hello");
        assert_eq!(body["v"], 1);
        assert_eq!(body["term"], "lyrel");
        let kinds: Vec<&str> = body["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let expected: &[&str] = &[
            "col",
            "row",
            "card",
            "section",
            "rule",
            "spacer",
            "text",
            "md",
            "code",
            "diff",
            "ansi",
            "rows",
            "kv",
            "stats",
            "table",
            "badge",
            "kbd",
            "icon",
            "image",
            "list",
            "item",
            "tabs",
            "picker",
            "spinner",
            "shimmer",
            "elapsed",
            "progress",
            "meter",
            "effort",
            "editor",
            "input",
            "button",
            "status",
            "seg",
            "toast",
            "overlay",
            "tool",
            "agent",
            "checklist",
            "block",
            "buttons",
            "scroll",
            "message",
            "el",
            "lyrel.ast_diff",
            "lyrel.markdown",
        ];
        assert_eq!(
            kinds, expected,
            "hello.kinds must advertise exactly the natively crafted core kinds + Lyrel kinds"
        );
        let forbidden = [
            "web",
            "media",
            "tree",
            "json",
            "rate",
            "chart",
            "select",
            "switch",
            "slider",
            "field",
            "otp",
            "avatar",
            "avatars",
            "breadcrumb",
            "pager",
            "empty",
            "skeleton",
            "menu",
            "menubar",
            "nav",
            "split",
            "carousel",
            "attachment",
            "trace",
            "stacktrace",
            "suggestions",
            "questions",
        ];
        for kind in forbidden {
            assert!(
                !kinds.contains(&kind),
                "{kind} must not be advertised until natively crafted"
            );
        }
        assert!(engine.program_supports_send());
    }

    #[test]
    fn osc877_reverse_framing_escapes_c1_codepoints() {
        let payload = json!({
            "ev": "send",
            "sf": "s1",
            "id": "composer",
            "text": format!("a{}b{}c", '\u{0080}', '\u{009f}'),
        });
        let encoded = encode_event(ReverseFraming::Osc877, &payload);
        let text = std::str::from_utf8(&encoded).unwrap();
        assert!(text.starts_with("\x1b]877;tsp;e;"));
        assert!(text.ends_with("\x1b\\"));
        assert!(text.contains(r"\u0080"));
        assert!(text.contains(r"\u009f"));
        assert!(!text.chars().any(|c| ('\u{0080}'..='\u{009f}').contains(&c)));
    }

    #[test]
    fn chunk_reassembly_and_timeout_and_limit() {
        let limits = Limits {
            chunk_staging_bytes: 64,
            chunk_timeout: Duration::from_millis(50),
            ..Default::default()
        };
        let mut engine =
            TspEngine::with_limits(ReverseFraming::Apc, limits, GlobalBudget::default_shared());
        let t0 = Instant::now();
        let o1 = engine.handle_apc(br#"o;c=1;m=1;{"id":"s1","#, 7, 80, t0);
        assert!(o1.updates.is_empty());
        assert!(engine.has_open_chunk());
        let o2 = engine.handle_apc(br#"o;c=1;"mode":"flow"}"#, 7, 80, t0);
        assert!(!engine.has_open_chunk());
        assert_eq!(o2.updates.len(), 1);
        let surface = engine.surface("s1").unwrap();
        assert_eq!(surface.mode, Mode::Flow);
        assert_eq!(surface.anchor, 7);

        // Stale chunk expires after timeout
        engine.handle_apc(br#"o;c=2;m=1;{"id":"s2""#, 8, 80, t0);
        assert!(engine.has_open_chunk());
        engine.handle_apc(
            br#"q;{"q":"blobs","ids":[]}"#,
            8,
            80,
            t0 + Duration::from_millis(100),
        );
        assert!(!engine.has_open_chunk());

        // Oversize chunk is rejected with error event
        let big = vec![b'x'; 80];
        let mut payload = b"o;c=3;m=1;".to_vec();
        payload.extend_from_slice(&big);
        let o3 = engine.handle_apc(&payload, 9, 80, t0 + Duration::from_millis(100));
        assert!(!o3.events.is_empty());
        assert!(!engine.has_open_chunk());
    }

    #[test]
    fn evicting_settled_flow_surface_leaves_tombstone_at_anchor() {
        let limits = Limits {
            settled_bytes: 1024,
            ..Default::default()
        };
        let mut engine =
            TspEngine::with_limits(ReverseFraming::Apc, limits, GlobalBudget::default_shared());
        let now = Instant::now();
        engine.handle_apc(
            br#"o;{"id":"f1","mode":"flow","title":"first"}"#,
            10,
            80,
            now,
        );
        let big_text = "A".repeat(400);
        let frame1 = format!(
            r#"f;{{"sf":"f1","s":1,"ops":[["add","n1","main",null,{{"id":"n1","k":"text","p":{{"text":"{big_text}"}}}}]]}}"#
        );
        engine.handle_apc(frame1.as_bytes(), 10, 80, now);
        engine.handle_apc(br#"x;{"id":"f1","keep":true}"#, 10, 80, now);

        engine.handle_apc(
            br#"o;{"id":"f2","mode":"flow","title":"second"}"#,
            25,
            80,
            now,
        );
        let frame2 = format!(
            r#"f;{{"sf":"f2","s":1,"ops":[["add","n2","main",null,{{"id":"n2","k":"text","p":{{"text":"{big_text}"}}}}]]}}"#
        );
        engine.handle_apc(frame2.as_bytes(), 25, 80, now);
        let close2 = engine.handle_apc(br#"x;{"id":"f2","keep":true}"#, 25, 80, now);

        assert!(
            close2
                .updates
                .iter()
                .any(|u| u.surface_id == "f1" && u.payload["op"] == "tombstone")
        );
        let f1 = engine.surface("f1").unwrap();
        assert!(f1.tombstone);
        assert_eq!(f1.anchor, 10);
        assert_eq!(f1.title.as_deref(), Some("first"));
        assert_eq!(f1.node_count(), 0);
    }

    #[test]
    fn ack_prefers_controller_falls_back_to_observer_deduplicates_and_pauses_when_hidden() {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let now = Instant::now();
        engine.handle_apc(br#"o;{"id":"s1","mode":"inline"}"#, 1, 80, now);
        engine.handle_apc(
            br#"f;{"sf":"s1","s":1,"ops":[["add","b1","main",null,{"id":"b1","k":"button","p":{"label":"Go"}}]]}"#,
            1,
            80,
            now,
        );

        let controller = Uuid::from_u128(1);
        let observer = Uuid::from_u128(2);

        // No visible windows -> ack paused
        assert!(
            engine
                .record_paint(controller, Some(controller), "s1", 1)
                .is_none()
        );

        // Both visible -> observer paint ignored in favor of controller
        engine.set_window_visibility(controller, true);
        engine.set_window_visibility(observer, true);
        assert!(
            engine
                .record_paint(observer, Some(controller), "s1", 1)
                .is_none()
        );
        let ack = engine
            .record_paint(controller, Some(controller), "s1", 1)
            .expect("controller ack");
        assert!(std::str::from_utf8(&ack).unwrap().contains(r#""ev":"ack""#));

        // Duplicate ack for same seq is deduplicated
        assert!(
            engine
                .record_paint(controller, Some(controller), "s1", 1)
                .is_none()
        );

        // Next frame: controller hidden -> visible observer fallback emits ack
        engine.handle_apc(br#"f;{"sf":"s1","s":2,"ops":[]}"#, 1, 80, now);
        engine.set_window_visibility(controller, false);
        let ack2 = engine
            .record_paint(observer, Some(controller), "s1", 2)
            .expect("observer fallback ack");
        assert!(std::str::from_utf8(&ack2).unwrap().contains(r#""s":2"#));

        // Read-only observer cannot submit interaction events
        assert!(
            engine
                .encode_interaction_event(
                    false,
                    "s1",
                    json!({"ev":"action","id":"b1","act":"click"})
                )
                .is_err()
        );
        assert!(
            engine
                .encode_interaction_event(
                    true,
                    "s1",
                    json!({"ev":"action","id":"b1","act":"click"})
                )
                .is_ok()
        );
    }

    #[test]
    fn encode_interaction_event_rejects_reserved_lyrel_events_while_trusted_encoder_emits_them() {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let now = Instant::now();
        engine.handle_apc(br#"o;{"id":"s1","mode":"flow"}"#, 1, 80, now);

        // Even a controller cannot forge reserved `lyrel.*` events via client interaction.
        let forged = engine.encode_interaction_event(
            true,
            "s1",
            json!({"ev": "lyrel.patch_result", "status": "applied"}),
        );
        assert!(
            forged.is_err(),
            "client-submitted lyrel.* reserved event must be rejected"
        );

        let forged_upper =
            engine.encode_interaction_event(true, "s1", json!({"ev": "lyrel.anything"}));
        assert!(forged_upper.is_err());

        // Runtime-signed trusted encoder emits `lyrel.patch_result` cleanly.
        let trusted = engine
            .encode_trusted_event(
                "s1",
                json!({
                    "ev": "lyrel.patch_result",
                    "status": "applied",
                    "node_id": "patch-1",
                }),
            )
            .expect("runtime trusted event should encode");
        let wire = std::str::from_utf8(&trusted).unwrap();
        assert!(wire.contains(r#""ev":"lyrel.patch_result""#));
        assert!(wire.contains(r#""sf":"s1""#));
    }

    #[test]
    fn close_defaults_to_keep_true_clears_live_regions_and_screen_always_discards() {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let now = Instant::now();
        engine.handle_apc(br#"o;{"id":"f1","mode":"flow","title":"Flow"}"#, 1, 80, now);
        engine.handle_apc(
            br#"f;{"sf":"f1","s":1,"ops":[["add","m1","main",null,{"id":"m1","k":"text","p":{"text":"kept"}}],["add","d1","dock",null,{"id":"d1","k":"text","p":{"text":"docked"}}]]}"#,
            1,
            80,
            now,
        );
        // Omit `keep`: TSP v1 defaults `keep` to `true`.
        engine.handle_apc(br#"x;{"id":"f1"}"#, 1, 80, now);
        let kept = engine.surface("f1").expect("flow surface kept by default");
        assert!(!kept.open);
        assert!(kept.settled);
        let snap = kept.snapshot();
        assert_eq!(snap.main.len(), 1);
        assert!(snap.dock.is_empty(), "dock must be cleared on close");

        // Screen surface is always discarded even when `keep: true`.
        engine.handle_apc(br#"o;{"id":"sc1","mode":"screen"}"#, 2, 80, now);
        engine.handle_apc(br#"x;{"id":"sc1","keep":true}"#, 2, 80, now);
        assert!(engine.surface("sc1").is_none());
    }

    #[test]
    fn prompt_start_discards_inline_and_screen_but_keeps_flow() {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let now = Instant::now();
        engine.handle_apc(br#"o;{"id":"f1","mode":"flow"}"#, 1, 80, now);
        engine.handle_apc(
            br#"o;{"id":"i1","mode":"inline","role":"omp.session"}"#,
            2,
            80,
            now,
        );
        engine.handle_apc(br#"o;{"id":"s1","mode":"screen"}"#, 2, 80, now);

        let updates = engine.on_prompt_start();
        assert!(!updates.is_empty());
        assert!(
            engine.surface("i1").is_none(),
            "inline must be discarded at prompt"
        );
        assert!(
            engine.surface("s1").is_none(),
            "screen must be discarded at prompt"
        );
        let flow = engine
            .surface("f1")
            .expect("flow must remain in scrollback");
        assert!(!flow.open, "open flow must be closed at prompt");
    }

    #[test]
    fn hello_rejects_unsupported_version_and_frame_continues_after_bad_op() {
        let mut engine = TspEngine::new(ReverseFraming::Osc877, GlobalBudget::default_shared());
        let now = Instant::now();
        // Unsupported version list -> no reply.
        let no_reply = engine.handle_apc(br#"q;{"q":"hello","v":[2]}"#, 0, 100, now);
        assert!(no_reply.sync_reply.is_none());

        // Supported v1 on Windows ConPTY still advertises 65536 APC limit & cell metrics.
        let ok = engine.handle_apc(
            br#"q;{"q":"hello","v":[1],"app":"omp","features":["edit","undo","send"]}"#,
            0,
            120,
            now,
        );
        let reply = std::str::from_utf8(ok.sync_reply.as_ref().unwrap()).unwrap();
        let body = reply
            .strip_prefix("\x1b]877;tsp;r;")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .expect("OSC 877 reply framing");
        let payload: Value = serde_json::from_str(body).unwrap();
        assert_eq!(payload["apc"], json!(65536));
        assert_eq!(payload["cell"]["w"], json!(8));
        assert_eq!(payload["cell"]["h"], json!(17));

        // Frame with one invalid op followed by a valid op must still apply the valid op.
        engine.handle_apc(
            br#"o;{"id":"s1","mode":"inline","role":"omp.session"}"#,
            1,
            120,
            now,
        );
        let f = engine.handle_apc(
            br#"f;{"sf":"s1","s":1,"ops":[["set","missing",{"text":"bad"}],["add","ed","dock",null,{"id":"ed","k":"editor","p":{"text":"","sendable":true}}],["focus","ed"]]}"#,
            1,
            120,
            now,
        );
        assert_eq!(f.events.len(), 1, "one error event for bad op");
        assert_eq!(engine.sendable_surface_id(), Some("s1"));
        let send_wire = engine.encode_send_draft("s1", "hello", true).unwrap();
        let send_str = std::str::from_utf8(&send_wire).unwrap();
        assert!(send_str.contains(r#""id":"ed""#));
    }

    #[test]
    fn frame_to_unknown_surface_emits_error_with_surface_id() {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let outcome = engine.handle_apc(
            br#"f;{"sf":"lost-sf","s":4,"ops":[["add","n1","main",null,{"id":"n1","k":"text","p":{"text":"orphan"}}]]}"#,
            0,
            80,
            Instant::now(),
        );
        assert!(outcome.updates.is_empty());
        assert_eq!(outcome.events.len(), 1);
        let wire = std::str::from_utf8(&outcome.events[0]).unwrap();
        let body = wire
            .strip_prefix("\x1b_tsp;e;")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .expect("APC error event envelope");
        let event: Value = serde_json::from_str(body).unwrap();
        assert_eq!(event["ev"], "error");
        assert_eq!(event["sf"], "lost-sf");
        assert_eq!(event["s"], 4);
        assert_eq!(event["msg"], "unknown surface lost-sf");
    }

    fn decode_reverse_events(bytes: &[u8]) -> Vec<Value> {
        let text = std::str::from_utf8(bytes).unwrap();
        let body = text
            .strip_prefix("\x1b_tsp;e;")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .expect("APC event framing");
        vec![serde_json::from_str(body).unwrap()]
    }

    fn hello_body(engine: &mut TspEngine) -> Value {
        let outcome = engine.handle_apc(br#"q;{"q":"hello","v":[1]}"#, 5, 100, Instant::now());
        let reply = outcome.sync_reply.expect("hello reply");
        let text = std::str::from_utf8(&reply).unwrap();
        let json_str = text
            .strip_prefix("\x1b_tsp;r;")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .unwrap();
        serde_json::from_str(json_str).unwrap()
    }

    #[test]
    fn hello_and_resize_reflect_live_controller_environment_and_emit_transitions() {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let now = Instant::now();
        engine.handle_apc(
            br#"o;{"id":"s1","mode":"inline","listen":true}"#,
            1,
            100,
            now,
        );

        // Safe defaults before any controller reports environment metadata.
        let initial = hello_body(&mut engine);
        assert_eq!(initial["cell"], json!({"w": 8, "h": 17}));
        assert_eq!(initial["dark"], true);
        assert_eq!(initial["hour12"], false);
        assert_eq!(initial["visible"], false);

        let controller = Uuid::from_u128(1);
        let events = engine.set_window_environment(
            controller,
            true,
            true,
            Some((11, 23)),
            Some(false),
            Some(true),
            100,
        );
        assert_eq!(events.len(), 3, "expected resize + theme + visible");
        let resize = decode_reverse_events(&events[0]).pop().unwrap();
        assert_eq!(resize["ev"], "resize");
        assert_eq!(resize["sf"], "s1");
        assert_eq!(resize["cols"], 100);
        assert_eq!(resize["cell"], json!({"w": 11, "h": 23}));
        assert_eq!(resize["visible"], true);
        assert_eq!(resize["dark"], false);
        assert_eq!(resize["hour12"], true);
        let theme = decode_reverse_events(&events[1]).pop().unwrap();
        assert_eq!(theme, json!({"ev": "theme", "sf": "s1", "dark": false}));
        let visible = decode_reverse_events(&events[2]).pop().unwrap();
        assert_eq!(
            visible,
            json!({"ev": "visible", "sf": "s1", "visible": true})
        );

        // Unchanged environment is deduplicated.
        assert!(
            engine
                .set_window_environment(
                    controller,
                    true,
                    true,
                    Some((11, 23)),
                    Some(false),
                    Some(true),
                    100,
                )
                .is_empty()
        );

        // Subsequent hello replies and PTY resizes report the live environment.
        let updated = hello_body(&mut engine);
        assert_eq!(updated["cell"], json!({"w": 11, "h": 23}));
        assert_eq!(updated["dark"], false);
        assert_eq!(updated["hour12"], true);
        assert_eq!(updated["visible"], true);

        let resize_events = engine.encode_resize_events(132);
        assert_eq!(resize_events.len(), 1);
        let resized = decode_reverse_events(&resize_events[0]).pop().unwrap();
        assert_eq!(resized["cols"], 132);
        assert_eq!(resized["cell"], json!({"w": 11, "h": 23}));
        assert_eq!(resized["visible"], true);

        // Theme-only transition emits only `ev: theme`.
        let theme_only =
            engine.set_window_environment(controller, true, true, None, Some(true), None, 132);
        assert_eq!(theme_only.len(), 1);
        assert_eq!(
            decode_reverse_events(&theme_only[0]).pop().unwrap(),
            json!({"ev": "theme", "sf": "s1", "dark": true})
        );

        // Hiding the controlling window emits `ev: visible` and pauses ack.
        let hidden = engine.set_window_environment(controller, true, false, None, None, None, 132);
        assert_eq!(hidden.len(), 1);
        assert_eq!(
            decode_reverse_events(&hidden[0]).pop().unwrap(),
            json!({"ev": "visible", "sf": "s1", "visible": false})
        );
        assert!(
            engine
                .record_paint(controller, Some(controller), "s1", 1)
                .is_none()
        );
    }

    #[test]
    fn read_only_observer_environment_is_ignored_but_paint_fallback_still_works() {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let now = Instant::now();
        engine.handle_apc(
            br#"o;{"id":"s1","mode":"inline","listen":true}"#,
            1,
            80,
            now,
        );
        engine.handle_apc(br#"f;{"sf":"s1","s":1,"ops":[]}"#, 1, 80, now);

        let controller = Uuid::from_u128(1);
        let observer = Uuid::from_u128(2);
        engine.set_window_environment(
            controller,
            true,
            false,
            Some((10, 20)),
            Some(false),
            Some(true),
            80,
        );

        // Observer reports conflicting cell/theme/hour12 while visible: none may override
        // the controlling window's environment, and no spurious visible event fires.
        let observer_events = engine.set_window_environment(
            observer,
            false,
            true,
            Some((30, 40)),
            Some(true),
            Some(false),
            80,
        );
        assert!(observer_events.is_empty());
        let env = engine.environment();
        assert_eq!((env.cell_width, env.cell_height), (10, 20));
        assert!(!env.dark);
        assert!(env.hour12);
        assert!(!env.visible, "controller is hidden, so pane stays hidden");

        // Paint fallback still accepts the visible observer's DisplayPainted.
        let ack = engine
            .record_paint(observer, Some(controller), "s1", 1)
            .expect("visible observer fallback ack");
        assert!(std::str::from_utf8(&ack).unwrap().contains(r#""ev":"ack""#));

        // Hiding the observer pauses its paint fallback too.
        engine.set_window_environment(observer, false, false, None, None, None, 80);
        engine.handle_apc(br#"f;{"sf":"s1","s":2,"ops":[]}"#, 1, 80, now);
        assert!(
            engine
                .record_paint(observer, Some(controller), "s1", 2)
                .is_none()
        );

        // Zero-sized cell metrics from a transient layout pass are ignored.
        let zero_cell =
            engine.set_window_environment(controller, true, true, Some((0, 0)), None, None, 80);
        assert_eq!(zero_cell.len(), 1, "only visible flips back to true");
        assert_eq!(
            (
                engine.environment().cell_width,
                engine.environment().cell_height
            ),
            (10, 20)
        );

        // Control handoff to a legacy client releases ownership so aggregate
        // window visibility applies again without clobbering last known theme/cell.
        let handoff = engine.set_controller(Some(observer));
        assert!(
            handoff.is_empty(),
            "controller is still visible, visibility unchanged"
        );
        let hidden = engine.set_window_visibility(controller, false);
        assert_eq!(hidden.len(), 1, "last visible window hid");
        assert!(!engine.environment().visible);
        let shown = engine.set_window_visibility(observer, true);
        assert_eq!(shown.len(), 1, "legacy observer window shown");
        assert!(engine.environment().visible);
        assert_eq!(engine.environment().cell_width, 10);
        assert!(!engine.environment().dark);
    }

    #[test]
    fn legacy_visibility_without_environment_uses_aggregate_visibility_and_safe_defaults() {
        let mut engine = TspEngine::new(ReverseFraming::Apc, GlobalBudget::default_shared());
        let now = Instant::now();
        engine.handle_apc(
            br#"o;{"id":"s1","mode":"inline","listen":true}"#,
            1,
            80,
            now,
        );
        let window = Uuid::from_u128(9);
        let shown = engine.set_window_visibility(window, true);
        assert_eq!(shown.len(), 1);
        assert_eq!(
            decode_reverse_events(&shown[0]).pop().unwrap(),
            json!({"ev": "visible", "sf": "s1", "visible": true})
        );
        let resize = engine.encode_resize_events(80);
        let body = decode_reverse_events(&resize[0]).pop().unwrap();
        assert_eq!(body["cell"], json!({"w": 8, "h": 17}));
        assert_eq!(body["visible"], true);

        let hidden = engine.detach_window(window);
        assert_eq!(hidden.len(), 1);
        assert_eq!(
            decode_reverse_events(&hidden[0]).pop().unwrap(),
            json!({"ev": "visible", "sf": "s1", "visible": false})
        );
        assert!(!engine.environment().visible);
    }
}
