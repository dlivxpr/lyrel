//! Async blob image decoding and bounded `RenderImage` caching for TSP `image` nodes.
//!
//! Blob bytes arrive asynchronously from `PushClient::read_blob` over `BULK` and
//! are decoded off the UI thread with Lyrel's existing Markdown static/SVG
//! decoders (same byte/pixel budgets and offline SVG resource policy). Decoded
//! images are shared per `blob_id` in a bounded LRU cache and dropped as soon
//! as no live node references them.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Arc;

use gpui_kit::{App, RenderImage};
use lyrel_workbench_editor::code_editor::markdown::images::{
    Bitmap, decode_static, decode_svg_source,
};
use serde_json::Value;
use smallvec::SmallVec;

use super::store::{RenderedNode, RenderedSurface};

/// Maximum number of shared decoded blobs retained in the LRU cache.
pub(super) const MAX_CACHED_BLOBS: usize = 128;
/// Maximum shared decoded RGBA pixel bytes retained in the LRU cache (64 MiB).
pub(super) const MAX_CACHED_BLOB_BYTES: usize = 64 * 1024 * 1024;

/// Request to fetch one uncached TSP blob over the runtime's `BULK` channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BlobImageRequest {
    pub surface_id: String,
    pub node_id: String,
    pub blob_id: String,
}

/// Rendering state of an `image` node's referenced blob payload.
#[derive(Clone, Debug)]
pub(crate) enum TspImageState {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

/// Extracts the runtime blob id (`<sha256>`) from an `image` node's `blob` or
/// `src: "blob:<sha256>"` prop. `builtin` images (e.g. `"omp"`) need no fetch.
pub(super) fn node_blob_id(node: &RenderedNode) -> Option<&str> {
    if node.k != "image" || node.p.get("builtin").is_some_and(|v| !v.is_null()) {
        return None;
    }
    if let Some(id) = node
        .p
        .get("blob")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        return Some(id);
    }
    node.p
        .get("src")
        .and_then(Value::as_str)
        .and_then(|src| src.strip_prefix("blob:"))
        .filter(|id| !id.is_empty())
}

fn is_svg(bytes: &[u8], mime: Option<&str>) -> bool {
    if mime.is_some_and(|m| m.trim().eq_ignore_ascii_case("image/svg+xml")) {
        return true;
    }
    let mut head = bytes;
    if let Some(stripped) = head.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        head = stripped;
    }
    let start = head
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(head.len());
    let head = &head[start..head.len().min(start + 256)];
    head.starts_with(b"<svg")
        || head.starts_with(b"<?xml")
        || head.starts_with(b"<!DOCTYPE svg")
        || head.starts_with(b"<!doctype svg")
}

/// Decodes a PNG, JPEG, WebP, BMP, ICO, or offline SVG payload into a GPUI
/// `RenderImage` (straight BGRA) on a background executor. All heavy pixel
/// work, including the RGBA -> BGRA swap, happens off the render path.
pub(crate) fn decode_blob_image(
    bytes: &[u8],
    mime: Option<&str>,
) -> Result<Arc<RenderImage>, String> {
    let rgba = if is_svg(bytes, mime) {
        let source =
            std::str::from_utf8(bytes).map_err(|error| format!("invalid SVG UTF-8: {error}"))?;
        decode_svg_source(source)
            .map(|raster| raster.rgba)
            .map_err(|error| error.to_string())?
    } else {
        decode_static(bytes)
            .map(|(rgba, _)| rgba)
            .map_err(|error| error.to_string())?
    };
    Ok(rgba_to_render_image(rgba))
}

fn rgba_to_render_image(mut rgba: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(SmallVec::from_elem(
        image::Frame::new(rgba),
        1,
    )))
}

#[derive(Clone)]
struct NodeImageEntry {
    blob_id: String,
    state: TspImageState,
}

#[derive(Clone)]
struct SharedBlobEntry {
    bitmap: Bitmap,
    bytes: usize,
    last_used: u64,
}

/// Per-store bounded cache of decoded TSP blob images, keyed by referencing
/// `(surface_id, node_id)` and deduplicated by content-addressed `blob_id`.
#[derive(Clone)]
pub(super) struct TspImageCache {
    nodes: BTreeMap<(String, String), NodeImageEntry>,
    shared: BTreeMap<String, SharedBlobEntry>,
    inflight: HashSet<String>,
    failed: HashSet<String>,
    total_bytes: usize,
    clock: u64,
    max_blobs: usize,
    max_bytes: usize,
}

impl fmt::Debug for TspImageCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TspImageCache")
            .field("nodes", &self.nodes.len())
            .field("shared", &self.shared.len())
            .field("inflight", &self.inflight.len())
            .field("failed", &self.failed.len())
            .field("total_bytes", &self.total_bytes)
            .finish()
    }
}

impl Default for TspImageCache {
    fn default() -> Self {
        Self::with_limits(MAX_CACHED_BLOBS, MAX_CACHED_BLOB_BYTES)
    }
}

impl TspImageCache {
    pub(super) fn with_limits(max_blobs: usize, max_bytes: usize) -> Self {
        Self {
            nodes: BTreeMap::new(),
            shared: BTreeMap::new(),
            inflight: HashSet::new(),
            failed: HashSet::new(),
            total_bytes: 0,
            clock: 0,
            max_blobs: max_blobs.max(1),
            max_bytes: max_bytes.max(1),
        }
    }

    pub(super) fn state(&self, surface_id: &str, node_id: &str) -> Option<&TspImageState> {
        self.nodes
            .get(&(surface_id.to_owned(), node_id.to_owned()))
            .map(|entry| &entry.state)
    }

    /// Reconciles one surface's `image` nodes against the cache after any
    /// snapshot, open/adopt, or incremental frame batch. Nodes that were
    /// removed, replaced, hidden, or had their blob reference changed are
    /// evicted immediately.
    pub(super) fn sync_surface(&mut self, surface: &RenderedSurface) {
        let surface_id = surface.id.as_str();
        let mut live = Vec::new();
        if !surface.tombstone && !surface.suspended {
            for region in [&surface.main, &surface.dock, &surface.layer] {
                collect_image_nodes(region, &mut live);
            }
        }
        let live_keys: HashSet<(&str, &str)> = live
            .iter()
            .map(|(node_id, blob_id)| (node_id.as_str(), *blob_id))
            .collect();
        self.nodes.retain(|(sid, node_id), entry| {
            sid != surface_id || live_keys.contains(&(node_id.as_str(), entry.blob_id.as_str()))
        });

        for (node_id, blob_id) in live {
            let key = (surface_id.to_owned(), node_id.to_owned());
            self.clock += 1;
            let now = self.clock;
            if let Some(shared) = self.shared.get_mut(blob_id) {
                shared.last_used = now;
            }
            if self
                .nodes
                .get(&key)
                .is_some_and(|entry| entry.blob_id == blob_id)
            {
                continue;
            }
            let state = if let Some(shared) = self.shared.get(blob_id) {
                TspImageState::Ready(shared.bitmap.image())
            } else if self.failed.contains(blob_id) {
                TspImageState::Failed
            } else {
                TspImageState::Loading
            };
            self.nodes.insert(
                key,
                NodeImageEntry {
                    blob_id: blob_id.to_owned(),
                    state,
                },
            );
        }
        self.prune_unreferenced();
    }

    pub(super) fn remove_surface(&mut self, surface_id: &str) {
        self.nodes.retain(|(sid, _), _| sid != surface_id);
        self.prune_unreferenced();
    }

    /// Returns one fetch request per distinct uncached, non-failed blob that
    /// currently has at least one live referencing node. Marks returned blobs
    /// in-flight so repeated calls (or render passes) never duplicate requests.
    pub(super) fn take_requests(&mut self) -> Vec<BlobImageRequest> {
        let mut requests = Vec::new();
        for ((surface_id, node_id), entry) in &self.nodes {
            if !matches!(entry.state, TspImageState::Loading) {
                continue;
            }
            let blob_id = &entry.blob_id;
            if self.shared.contains_key(blob_id) || self.failed.contains(blob_id) {
                continue;
            }
            if self.inflight.insert(blob_id.clone()) {
                requests.push(BlobImageRequest {
                    surface_id: surface_id.clone(),
                    node_id: node_id.clone(),
                    blob_id: blob_id.clone(),
                });
            }
        }
        requests
    }

    /// Releases an in-flight marker when the transport could not accept the
    /// command, allowing a later retry without duplicating active downloads.
    pub(super) fn cancel_request(&mut self, blob_id: &str) {
        self.inflight.remove(blob_id);
    }

    /// Installs a decoded blob (or records a fetch/decode failure) and updates
    /// every live node referencing it. Results for blobs whose referencing
    /// nodes were all removed while in flight are discarded immediately.
    pub(super) fn complete(
        &mut self,
        blob_id: &str,
        result: Result<Arc<RenderImage>, String>,
        cx: &mut App,
    ) {
        self.inflight.remove(blob_id);
        if !self.nodes.values().any(|entry| entry.blob_id == blob_id) {
            return;
        }
        match result {
            Ok(image) => {
                let bytes = image.as_bytes(0).map_or(0, <[u8]>::len);
                self.clock += 1;
                let last_used = self.clock;
                let bitmap = Bitmap::new(image.clone(), cx);
                if let Some(previous) = self.shared.insert(
                    blob_id.to_owned(),
                    SharedBlobEntry {
                        bitmap,
                        bytes,
                        last_used,
                    },
                ) {
                    self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
                }
                self.total_bytes = self.total_bytes.saturating_add(bytes);
                self.enforce_bounds(blob_id);
                for entry in self.nodes.values_mut().filter(|e| e.blob_id == blob_id) {
                    entry.state = TspImageState::Ready(image.clone());
                }
            }
            Err(_) => {
                if let Some(previous) = self.shared.remove(blob_id) {
                    self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
                }
                self.failed.insert(blob_id.to_owned());
                for entry in self.nodes.values_mut().filter(|e| e.blob_id == blob_id) {
                    entry.state = TspImageState::Failed;
                }
            }
        }
    }

    /// Clears transient fetch/decode failures (e.g. after a runtime reconnect)
    /// so live `Failed` nodes are eligible for one fresh retrieval.
    pub(super) fn retry_failed(&mut self) {
        self.failed.clear();
        for entry in self.nodes.values_mut() {
            if matches!(entry.state, TspImageState::Failed) {
                entry.state = TspImageState::Loading;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn cached_count(&self) -> usize {
        self.shared.len()
    }

    fn prune_unreferenced(&mut self) {
        let live: HashSet<&str> = self.nodes.values().map(|e| e.blob_id.as_str()).collect();
        self.shared.retain(|blob_id, entry| {
            let keep = live.contains(blob_id.as_str());
            if !keep {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            }
            keep
        });
        self.failed
            .retain(|blob_id| live.contains(blob_id.as_str()));
    }

    fn enforce_bounds(&mut self, keep: &str) {
        while !self.shared.is_empty()
            && (self.shared.len() > self.max_blobs
                || (self.total_bytes > self.max_bytes && self.shared.len() > 1))
        {
            let Some(oldest) = self
                .shared
                .iter()
                .filter(|(id, _)| id.as_str() != keep)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            if let Some(removed) = self.shared.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
    }
}

fn collect_image_nodes<'a>(nodes: &'a [RenderedNode], out: &mut Vec<(String, &'a str)>) {
    for node in nodes {
        if node.p.get("hidden").and_then(Value::as_bool) != Some(true)
            && let Some(blob_id) = node_blob_id(node)
        {
            out.push((node.id.clone(), blob_id));
        }
        if !node.c.is_empty() {
            collect_image_nodes(&node.c, out);
        }
    }
}
