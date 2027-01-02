//! `nsh_base::TerminalEmulator` implementation backed by `rio-vt` with
//! zero-copy Kitty/Sixel RGBA overlay extraction and `U+10EEEE` masking.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use nsh_base::{
    TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent, TerminalLine,
    TerminalModes, TerminalMouseTracking, TerminalRun, TerminalSize, TerminalStyle,
};
use nsh_core::element::ImageSrc;
use nsh_core::prelude::{Signal, signal};
use rio_vt::ansi::CursorShape;
use rio_vt::ansi::graphics::{
    AtlasPlacement, KittyPlacement, OverlayViewport, UpdateQueues, atlas_overlay_geometry,
    kitty_overlay_geometry,
};
use rio_vt::ansi::kitty_virtual::{
    IncompletePlacement, PLACEHOLDER as KITTY_PLACEHOLDER, PlaceholderRun, compute_run_geometry,
    resolve_virtual_placement,
};
use rio_vt::config::colors::{AnsiColor, NamedColor};
use rio_vt::crosswords::grid::Dimensions;
use rio_vt::crosswords::pos::{Column, Line, Pos};
use rio_vt::crosswords::square::{CellFlags, ContentTag, Wide};
use rio_vt::crosswords::style::{Style as RioStyle, StyleFlags};
use rio_vt::crosswords::{Crosswords, CrosswordsSize, Mode, ReplySink};
use rio_vt::event::{EventListener, RioEvent, WindowId};
use rio_vt::performer::handler::Processor;

/// Per-terminal client graphics memory limit (64 MiB per ADR-0009).
const CLIENT_GRAPHICS_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Default cell width in points before first layout measurement.
const DEFAULT_CELL_WIDTH_PX: u32 = 8;

/// Default cell height in points before first layout measurement.
const DEFAULT_CELL_HEIGHT_PX: u32 = 18;

/// Matches `rio_graphics::atlas_image_key(graphic_id)`.
#[inline]
fn atlas_image_key(graphic_id: u64) -> u64 {
    (1u64 << 32) + graphic_id
}

/// A positioned RGBA image slice ready to render in `RioTerminalSurface`.
#[derive(Debug, Clone)]
pub struct RenderedImageSlice {
    /// Stable identity key for this placement slice.
    pub key: String,
    /// Zero-copy RGBA `ImageSrc` backed by `rio-vt`'s decoded pixels.
    pub src: ImageSrc,
    /// Left coordinate in points relative to the terminal content frame.
    pub x: f32,
    /// Top coordinate in points relative to the terminal content frame.
    pub y: f32,
    /// Clipped visible width in points.
    pub width: f32,
    /// Clipped visible height in points.
    pub height: f32,
    /// Normalized `[u0, v0, u1, v1]` crop within `src`.
    pub source_rect: [f32; 4],
    /// Stacking order (lower draws behind higher).
    pub z_index: i32,
}

#[derive(Debug, Clone)]
struct VirtualRunItem {
    abs_row: i64,
    start_col: usize,
    run: PlaceholderRun,
    placement_cols: u32,
    placement_rows: u32,
    source_rect_px: (u32, u32, u32, u32),
    image_width: u32,
    image_height: u32,
    src_id: u64,
    src: ImageSrc,
}

#[derive(Debug, Clone)]
struct DirectPlacementItem {
    placement: KittyPlacement,
    image_width: usize,
    image_height: usize,
    src: ImageSrc,
}

#[derive(Debug, Clone)]
struct AtlasPlacementItem {
    placement: AtlasPlacement,
    src: ImageSrc,
}

/// Snapshot of live graphic placements extracted from `Crosswords` so
/// `RioTerminalSurface` can compute exact screen-space quads whenever layout,
/// font size, or scroll offset changes without re-borrowing the emulator.
#[derive(Debug, Clone, Default)]
pub struct GraphicsSceneSnapshot {
    /// Active terminal column count at snapshot time.
    pub cols: usize,
    /// Active terminal row count at snapshot time.
    pub rows: usize,
    /// Number of retained scrollback history rows above the visible viewport.
    pub history_size: usize,
    /// Total scrollback rows evicted since terminal creation (for absolute row indexing).
    pub lines_evicted: u64,
    /// Whether the alternate screen buffer is active.
    pub alt_screen: bool,
    virtual_runs: Vec<VirtualRunItem>,
    direct_placements: Vec<DirectPlacementItem>,
    atlas_placements: Vec<AtlasPlacementItem>,
}

impl GraphicsSceneSnapshot {
    /// Returns `true` when there are no active virtual, direct, or atlas placements.
    pub fn is_empty(&self) -> bool {
        self.virtual_runs.is_empty()
            && self.direct_placements.is_empty()
            && self.atlas_placements.is_empty()
    }

    /// Computes clipped screen-space quads for all visible graphic placements.
    pub fn compute_overlays(
        &self,
        cell_width: f32,
        cell_height: f32,
        origin_x: f32,
        origin_y: f32,
        scroll_offset_rows: usize,
    ) -> Vec<RenderedImageSlice> {
        if self.is_empty()
            || cell_width <= 0.0
            || cell_height <= 0.0
            || self.cols == 0
            || self.rows == 0
        {
            return Vec::new();
        }

        let effective_scroll = if self.alt_screen {
            0
        } else {
            scroll_offset_rows.min(self.history_size)
        };
        let abs_history = self.lines_evicted as i64 + self.history_size as i64;
        let viewport_top_abs = abs_history - effective_scroll as i64;
        let clip = ClipRect {
            x0: origin_x,
            y0: origin_y,
            x1: origin_x + self.cols as f32 * cell_width,
            y1: origin_y + self.rows as f32 * cell_height,
        };

        let mut slices: Vec<RenderedImageSlice> = Vec::new();

        // 1. Kitty `U=1` virtual placeholder runs (with vertical merge of adjacent identical strips).
        let mut virtual_slices: Vec<(u64, u32, usize, RenderedImageSlice)> = Vec::new();
        for item in &self.virtual_runs {
            let screen_row = item.abs_row - viewport_top_abs;
            if screen_row < 0 || screen_row >= self.rows as i64 {
                continue;
            }
            let Some(geom) = compute_run_geometry(
                &item.run,
                item.placement_cols,
                item.placement_rows,
                item.image_width,
                item.image_height,
                item.source_rect_px,
                cell_width,
                cell_height,
                origin_x,
                origin_y,
                screen_row as usize,
                item.start_col,
            ) else {
                continue;
            };
            let Some((x, y, width, height, source_rect)) = clip_quad(
                geom.x,
                geom.y,
                geom.width,
                geom.height,
                geom.source_rect,
                clip,
            ) else {
                continue;
            };

            let can_merge =
                virtual_slices
                    .last()
                    .is_some_and(|(prev_src, prev_pid, prev_col, prev_slice)| {
                        *prev_src == item.src_id
                            && *prev_pid == item.run.placement_id
                            && *prev_col == item.start_col
                            && (prev_slice.x - x).abs() < 0.05
                            && (prev_slice.width - width).abs() < 0.05
                            && ((prev_slice.y + prev_slice.height) - y).abs() < 0.5
                            && (prev_slice.source_rect[0] - source_rect[0]).abs() < 1e-4
                            && (prev_slice.source_rect[2] - source_rect[2]).abs() < 1e-4
                            && (prev_slice.source_rect[3] - source_rect[1]).abs() < 2e-3
                    });

            if can_merge {
                if let Some((_, _, _, prev)) = virtual_slices.last_mut() {
                    prev.height = (y + height) - prev.y;
                    prev.source_rect[3] = source_rect[3];
                }
            } else {
                virtual_slices.push((
                    item.src_id,
                    item.run.placement_id,
                    item.start_col,
                    RenderedImageSlice {
                        key: format!(
                            "v:{}:{}:{}:{}",
                            item.run.image_id, item.run.placement_id, item.abs_row, item.start_col
                        ),
                        src: item.src.clone(),
                        x,
                        y,
                        width,
                        height,
                        source_rect,
                        z_index: 0,
                    },
                ));
            }
        }
        slices.extend(virtual_slices.into_iter().map(|(_, _, _, s)| s));

        let viewport = OverlayViewport {
            cell_width,
            cell_height,
            origin_x,
            origin_y,
            history_size: abs_history,
            display_offset: effective_scroll as i64,
            screen_lines: self.rows as i64,
        };

        // 2. Direct Kitty placements (`a=T` / `a=p`).
        for item in &self.direct_placements {
            let Some(geom) = kitty_overlay_geometry(
                &item.placement,
                item.image_width,
                item.image_height,
                &viewport,
            ) else {
                continue;
            };
            let Some((x, y, width, height, source_rect)) = clip_quad(
                geom.x,
                geom.y,
                geom.width,
                geom.height,
                geom.source_rect,
                clip,
            ) else {
                continue;
            };
            slices.push(RenderedImageSlice {
                key: format!(
                    "d:{}:{}",
                    item.placement.image_id, item.placement.placement_id
                ),
                src: item.src.clone(),
                x,
                y,
                width,
                height,
                source_rect,
                z_index: item.placement.z_index,
            });
        }

        // 3. Atlas placements (Sixel / iTerm2).
        for (idx, item) in self.atlas_placements.iter().enumerate() {
            let Some(geom) = atlas_overlay_geometry(&item.placement, &viewport) else {
                continue;
            };
            let Some((x, y, width, height, source_rect)) = clip_quad(
                geom.x,
                geom.y,
                geom.width,
                geom.height,
                geom.source_rect,
                clip,
            ) else {
                continue;
            };
            slices.push(RenderedImageSlice {
                key: format!(
                    "a:{}:{}:{}",
                    item.placement.image_key, item.placement.abs_row, idx
                ),
                src: item.src.clone(),
                x,
                y,
                width,
                height,
                source_rect,
                z_index: -1,
            });
        }

        slices.sort_by_key(|s| s.z_index);
        slices
    }
}

/// Shared reactive bridge connecting `RioEmulator` (owned by `nsh_base::Terminal`)
/// to its outer `RioTerminalSurface` wrapper component.
pub struct RioSurfaceBridge {
    /// Active Kitty keyboard protocol flags (`0` when disabled).
    pub kitty_flags: Signal<u8>,
    /// Whether DEC 1004 focus reporting is active.
    pub focus_reporting: Signal<bool>,
    /// Whether the alternate screen buffer is active.
    pub alt_screen: Signal<bool>,
    /// Whether PTY mouse tracking (`MOUSE_MODE` / `SGR_MOUSE`) is active.
    pub mouse_tracking: Signal<bool>,
    /// Current scrollback history line count.
    pub history_size: Signal<usize>,
    /// Monotonic revision bumped when the graphics scene changes.
    pub graphics_rev: Signal<u64>,
    /// Primary-screen wheel scrollback offset in rows (0 = live bottom).
    pub scroll_offset_rows: Signal<f32>,
    /// Latest graphics scene snapshot.
    pub scene: RefCell<GraphicsSceneSnapshot>,
    /// Live cell metrics `(width_px, height_px)` fed from layout to `Crosswords`.
    pub cell_metrics: Cell<(u32, u32)>,
}

impl RioSurfaceBridge {
    /// Creates a new bridge bound to the current reactive owner.
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            kitty_flags: signal(0),
            focus_reporting: signal(false),
            alt_screen: signal(false),
            mouse_tracking: signal(false),
            history_size: signal(0),
            graphics_rev: signal(0),
            scroll_offset_rows: signal(0.0),
            scene: RefCell::new(GraphicsSceneSnapshot::default()),
            cell_metrics: Cell::new((DEFAULT_CELL_WIDTH_PX, DEFAULT_CELL_HEIGHT_PX)),
        })
    }
}

/// `rio-vt` event collector that keeps only Title, Bell, and internal graphics
/// upload queues, dropping all protocol replies so the daemon/worker stays single responder.
#[derive(Clone, Default)]
struct RioEventCollector {
    events: Arc<Mutex<Vec<TerminalEmulatorEvent>>>,
    graphics_queues: Arc<Mutex<Vec<UpdateQueues>>>,
}

impl RioEventCollector {
    fn drain(&self) -> Vec<TerminalEmulatorEvent> {
        let mut guard = self.events.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    }

    fn drain_graphics_queues(&self) -> Vec<UpdateQueues> {
        let mut guard = self
            .graphics_queues
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    }
}

impl EventListener for RioEventCollector {
    fn send_event(&self, event: RioEvent, _id: WindowId) {
        match event {
            RioEvent::Title(_, title) => {
                let mut guard = self.events.lock().unwrap_or_else(|e| e.into_inner());
                guard.push(TerminalEmulatorEvent::Title(title));
            }
            RioEvent::Bell(_) => {
                let mut guard = self.events.lock().unwrap_or_else(|e| e.into_inner());
                guard.push(TerminalEmulatorEvent::Bell);
            }
            RioEvent::UpdateGraphics { queues, .. } => {
                let mut guard = self
                    .graphics_queues
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.push(queues);
            }
            // Explicitly filter all PtyWrite / ColorRequest / query replies on the client.
            _ => {}
        }
    }
}

/// Client `rio-vt` terminal emulator implementing `nsh_base::TerminalEmulator`.
pub struct RioEmulator {
    crosswords: Crosswords<RioEventCollector>,
    processor: Processor,
    events: RioEventCollector,
    bridge: Option<Rc<RioSurfaceBridge>>,
    kitty_cache: HashMap<u32, (rio_vt::time::Instant, u64, ImageSrc)>,
    atlas_cache: HashMap<u64, ImageSrc>,
    next_src_id: u64,
    cell_metrics: (u32, u32),
    last_scene: GraphicsSceneSnapshot,
}

impl RioEmulator {
    /// Creates a standalone `RioEmulator` (for unit tests or callers without a surface bridge).
    pub fn new(size: TerminalSize, scrollback: usize) -> Self {
        Self::with_bridge(size, scrollback, None)
    }

    /// Creates a `RioEmulator` connected to `RioSurfaceBridge` for reactive mode/graphics sync.
    pub fn with_bridge(
        size: TerminalSize,
        scrollback: usize,
        bridge: Option<Rc<RioSurfaceBridge>>,
    ) -> Self {
        let metrics = bridge
            .as_ref()
            .map(|b| b.cell_metrics.get())
            .unwrap_or((DEFAULT_CELL_WIDTH_PX, DEFAULT_CELL_HEIGHT_PX));
        let cols = size.cols.max(1) as usize;
        let rows = size.rows.max(1) as usize;
        let cw_size = make_crosswords_size(cols, rows, metrics.0, metrics.1);
        let events = RioEventCollector::default();
        let mut crosswords = Crosswords::new(
            cw_size,
            CursorShape::Block,
            events.clone(),
            WindowId::from(0),
            0,
            scrollback,
        );
        crosswords.graphics.total_limit = CLIENT_GRAPHICS_LIMIT_BYTES;
        // Drop all in-band protocol query replies directly in the client emulator so
        // the backend Terminal worker remains the sole responder.
        crosswords.set_reply_sink(Some(ReplySink(Box::new(|_| {}))));

        let mut emu = Self {
            crosswords,
            processor: Processor::default(),
            events,
            bridge,
            kitty_cache: HashMap::new(),
            atlas_cache: HashMap::new(),
            next_src_id: 1,
            cell_metrics: metrics,
            last_scene: GraphicsSceneSnapshot {
                cols,
                rows,
                ..Default::default()
            },
        };
        emu.sync_after_mutation(false);
        emu
    }

    /// Active Kitty keyboard protocol bitmask (`0` when disabled).
    pub fn kitty_keyboard_flags(&self) -> u8 {
        self.crosswords.keyboard_mode().bits()
    }

    /// Whether DEC 1004 focus in/out reporting is currently enabled.
    pub fn focus_reporting(&self) -> bool {
        self.crosswords.mode().contains(Mode::FOCUS_IN_OUT)
    }

    /// Collects visible image overlay slices for the given grid metrics and scroll offset.
    pub fn collect_overlays(
        &self,
        cell_width: f32,
        cell_height: f32,
        origin_x: f32,
        origin_y: f32,
        scroll_offset_rows: usize,
    ) -> Vec<RenderedImageSlice> {
        self.last_scene.compute_overlays(
            cell_width,
            cell_height,
            origin_x,
            origin_y,
            scroll_offset_rows,
        )
    }

    fn sync_cell_metrics_from_bridge(&mut self) {
        let Some(bridge) = &self.bridge else {
            return;
        };
        let metrics = bridge.cell_metrics.get();
        if metrics != self.cell_metrics && metrics.0 > 0 && metrics.1 > 0 {
            self.cell_metrics = metrics;
            let cols = self.crosswords.grid.columns();
            let rows = self.crosswords.grid.screen_lines();
            let cw_size = make_crosswords_size(cols, rows, metrics.0, metrics.1);
            self.crosswords.graphics.resize(&cw_size);
        }
    }

    fn sync_image_caches(&mut self) {
        // 1. Drain Sixel / iTerm2 atlas queues emitted via RioEvent::UpdateGraphics
        //    (plus any direct pending queues not yet flushed through EventListener).
        let mut all_queues = self.events.drain_graphics_queues();
        if let Some(extra) = self.crosswords.graphics.take_queues() {
            all_queues.push(extra);
        }
        for queues in all_queues {
            for graphic in queues.pending {
                let key = atlas_image_key(graphic.id.get());
                if let Some(src) = rgba_image_src(graphic.width, graphic.height, graphic.pixels) {
                    self.atlas_cache.insert(key, src);
                }
            }
            for key in queues.remove_queue {
                self.atlas_cache.remove(&key);
            }
        }

        // 2. Sync Kitty image cache by (image_id, transmission_time) for zero-reencode reuse.
        let active_images = &self.crosswords.graphics.kitty_images;
        let inactive_images = &self.crosswords.graphics.kitty_inactive_screen.kitty_images;
        self.kitty_cache.retain(|id, (ts, _, _)| {
            active_images
                .get(id)
                .is_some_and(|img| img.transmission_time == *ts)
                || inactive_images
                    .get(id)
                    .is_some_and(|img| img.transmission_time == *ts)
        });

        for (&image_id, stored) in active_images {
            let needs_insert = self
                .kitty_cache
                .get(&image_id)
                .is_none_or(|(ts, _, _)| *ts != stored.transmission_time);
            if needs_insert
                && let Some(src) = rgba_image_src(
                    stored.data.width,
                    stored.data.height,
                    stored.data.pixels.clone(),
                )
            {
                let src_id = self.next_src_id;
                self.next_src_id = self.next_src_id.wrapping_add(1).max(1);
                self.kitty_cache
                    .insert(image_id, (stored.transmission_time, src_id, src));
            }
        }
    }

    fn build_graphics_scene(&self) -> GraphicsSceneSnapshot {
        let grid = &self.crosswords.grid;
        let graphics = &self.crosswords.graphics;
        let cols = grid.columns();
        let rows = grid.screen_lines();
        let history_size = grid.history_size();
        let lines_evicted = grid.lines_evicted();
        let alt_screen = self.crosswords.mode().contains(Mode::ALT_SCREEN);

        let mut scene = GraphicsSceneSnapshot {
            cols,
            rows,
            history_size,
            lines_evicted,
            alt_screen,
            virtual_runs: Vec::new(),
            direct_placements: Vec::new(),
            atlas_placements: Vec::new(),
        };

        // Extract `U=1` virtual placeholder runs only from rows flagged with KITTY_VIRTUAL_PLACEHOLDER.
        if !graphics.kitty_virtual_placements.is_empty() && !graphics.kitty_images.is_empty() {
            let start_line = -(history_size as i32);
            let end_line = rows as i32;
            for raw_line in start_line..end_line {
                let line_idx = Line(raw_line);
                if !grid.header(line_idx).kitty_virtual_placeholder() {
                    continue;
                }
                let abs_row = lines_evicted as i64 + history_size as i64 + raw_line as i64;
                let row = grid.row(line_idx);
                let mut current: Option<(usize, IncompletePlacement)> = None;

                let flush_run = |current: &mut Option<(usize, IncompletePlacement)>,
                                 out: &mut Vec<VirtualRunItem>| {
                    let Some((start_col, inc)) = current.take() else {
                        return;
                    };
                    let run = inc.complete();
                    let Some(vp) = resolve_virtual_placement(
                        &graphics.kitty_virtual_placements,
                        run.image_id,
                        run.placement_id,
                    ) else {
                        return;
                    };
                    let Some(stored) = graphics.kitty_images.get(&vp.image_id) else {
                        return;
                    };
                    let Some(&(_, src_id, ref src)) = self.kitty_cache.get(&vp.image_id) else {
                        return;
                    };
                    out.push(VirtualRunItem {
                        abs_row,
                        start_col,
                        run,
                        placement_cols: vp.columns,
                        placement_rows: vp.rows,
                        source_rect_px: (vp.x, vp.y, vp.width, vp.height),
                        image_width: stored.data.width as u32,
                        image_height: stored.data.height as u32,
                        src_id,
                        src: src.clone(),
                    });
                };

                for col in 0..cols {
                    let sq = row[Column(col)];
                    if sq.content_tag() == ContentTag::Codepoint && sq.c() == KITTY_PLACEHOLDER {
                        let style = grid.style_of(&sq);
                        let marks = if sq.cell_flags().contains(CellFlags::GRAPHEME) {
                            grid.marks_at(Pos::new(line_idx, Column(col)))
                        } else {
                            &[]
                        };
                        let cell_inc =
                            IncompletePlacement::from_cell(style.fg, style.underline_color, marks);
                        if let Some((_, ref mut active)) = current
                            && active.can_append(&cell_inc)
                        {
                            active.append();
                            continue;
                        }
                        flush_run(&mut current, &mut scene.virtual_runs);
                        current = Some((col, cell_inc));
                    } else {
                        flush_run(&mut current, &mut scene.virtual_runs);
                    }
                }
                flush_run(&mut current, &mut scene.virtual_runs);
            }
        }

        // Extract direct Kitty placements in deterministic order.
        if !graphics.kitty_placements.is_empty() {
            let mut placements: Vec<&KittyPlacement> = graphics.kitty_placements.values().collect();
            placements.sort_by_key(|p| (p.z_index, p.image_id, p.placement_id));
            for placement in placements {
                let Some(stored) = graphics.kitty_images.get(&placement.image_id) else {
                    continue;
                };
                let Some((_, _, src)) = self.kitty_cache.get(&placement.image_id) else {
                    continue;
                };
                scene.direct_placements.push(DirectPlacementItem {
                    placement: placement.clone(),
                    image_width: stored.data.width,
                    image_height: stored.data.height,
                    src: src.clone(),
                });
            }
        }

        // Extract atlas placements (Sixel / iTerm2).
        if !graphics.atlas_placements.is_empty() {
            for placement in &graphics.atlas_placements {
                let Some(src) = self.atlas_cache.get(&placement.image_key) else {
                    continue;
                };
                scene.atlas_placements.push(AtlasPlacementItem {
                    placement: placement.clone(),
                    src: src.clone(),
                });
            }
        }

        scene
    }

    fn sync_after_mutation(&mut self, force_scene_refresh: bool) {
        let had_graphics = !self.last_scene.is_empty();
        self.sync_image_caches();

        let has_live_graphics = !self.crosswords.graphics.kitty_placements.is_empty()
            || !self.crosswords.graphics.kitty_virtual_placements.is_empty()
            || !self.crosswords.graphics.atlas_placements.is_empty();

        let scene_changed = had_graphics || has_live_graphics || force_scene_refresh;
        if scene_changed {
            self.last_scene = self.build_graphics_scene();
            self.crosswords.graphics.kitty_graphics_dirty = false;
        } else {
            self.last_scene.cols = self.crosswords.grid.columns();
            self.last_scene.rows = self.crosswords.grid.screen_lines();
            self.last_scene.history_size = self.crosswords.grid.history_size();
            self.last_scene.lines_evicted = self.crosswords.grid.lines_evicted();
            self.last_scene.alt_screen = self.crosswords.mode().contains(Mode::ALT_SCREEN);
        }

        if let Some(bridge) = &self.bridge {
            let kitty_flags = self.kitty_keyboard_flags();
            if bridge.kitty_flags.get_untracked() != kitty_flags {
                bridge.kitty_flags.set(kitty_flags);
            }
            let focus_reporting = self.focus_reporting();
            if bridge.focus_reporting.get_untracked() != focus_reporting {
                bridge.focus_reporting.set(focus_reporting);
            }
            let alt_screen = self.last_scene.alt_screen;
            if bridge.alt_screen.get_untracked() != alt_screen {
                bridge.alt_screen.set(alt_screen);
                bridge.scroll_offset_rows.set(0.0);
            }
            let mode = self.crosswords.mode();
            let mouse_tracking = mode.intersects(
                Mode::SGR_MOUSE
                    | Mode::MOUSE_REPORT_CLICK
                    | Mode::MOUSE_DRAG
                    | Mode::MOUSE_MOTION
                    | Mode::MOUSE_REPORT_X10,
            );
            if bridge.mouse_tracking.get_untracked() != mouse_tracking {
                bridge.mouse_tracking.set(mouse_tracking);
            }
            let history_size = self.last_scene.history_size;
            if bridge.history_size.get_untracked() != history_size {
                bridge.history_size.set(history_size);
            }
            if scene_changed {
                *bridge.scene.borrow_mut() = self.last_scene.clone();
                bridge.graphics_rev.update(|r| *r = r.wrapping_add(1));
            }
        }
    }
}

impl TerminalEmulator for RioEmulator {
    fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.sync_cell_metrics_from_bridge();
        self.processor.advance(&mut self.crosswords, bytes);
        self.sync_after_mutation(false);
    }

    fn resize(&mut self, size: TerminalSize) {
        self.sync_cell_metrics_from_bridge();
        let cols = size.cols.max(1) as usize;
        let rows = size.rows.max(1) as usize;
        let cw_size = make_crosswords_size(cols, rows, self.cell_metrics.0, self.cell_metrics.1);
        self.crosswords.resize(cw_size);
        self.sync_after_mutation(true);
    }

    fn line_count(&self) -> usize {
        self.crosswords.grid.history_size() + self.crosswords.grid.screen_lines()
    }

    fn line(&self, index: usize) -> TerminalLine {
        let grid = &self.crosswords.grid;
        let history = grid.history_size();
        let total = history + grid.screen_lines();
        if index >= total {
            return TerminalLine::default();
        }
        let line_idx = Line(index as i32 - history as i32);
        let cols = grid.columns();
        let row = grid.row(line_idx);
        let has_placeholders = grid.header(line_idx).kitty_virtual_placeholder();

        // Find last non-default cell to trim trailing default spaces cleanly.
        let mut cells: Vec<(String, TerminalStyle)> = Vec::with_capacity(cols);
        for col in 0..cols {
            let sq = row[Column(col)];
            if sq.wide() == Wide::Spacer {
                continue;
            }
            if sq.wide() == Wide::LeadingSpacer {
                let style = map_style(grid.style_of(&sq));
                cells.push((" ".to_owned(), style));
                continue;
            }
            match sq.content_tag() {
                ContentTag::Codepoint => {
                    let ch = sq.c();
                    if has_placeholders && ch == KITTY_PLACEHOLDER {
                        // Mask U+10EEEE and its row/col combining diacritics completely so
                        // neither the rendered text layer nor `termRef.text()` leaks garbled glyphs.
                        let style = masked_placeholder_style(grid.style_of(&sq));
                        cells.push((" ".to_owned(), style));
                    } else {
                        let style = map_style(grid.style_of(&sq));
                        let base = if ch == '\0' { ' ' } else { ch };
                        let mut text = String::new();
                        text.push(base);
                        if sq.cell_flags().contains(CellFlags::GRAPHEME) {
                            for &mark in grid.marks_at(Pos::new(line_idx, Column(col))) {
                                text.push(mark);
                            }
                        }
                        cells.push((text, style));
                    }
                }
                ContentTag::BgPalette | ContentTag::BgRgb => {
                    let style = map_style(grid.style_of(&sq));
                    cells.push((" ".to_owned(), style));
                }
            }
        }

        let default_style = TerminalStyle::default();
        while cells
            .last()
            .is_some_and(|(txt, st)| txt == " " && *st == default_style)
        {
            cells.pop();
        }

        let mut runs: Vec<TerminalRun> = Vec::new();
        for (txt, style) in cells {
            if let Some(last) = runs.last_mut()
                && last.style == style
            {
                last.text.push_str(&txt);
            } else {
                runs.push(TerminalRun::new(txt, style));
            }
        }
        TerminalLine::new(runs)
    }

    fn cursor(&self) -> Option<TerminalCursor> {
        let state = self.crosswords.cursor();
        if state.content == CursorShape::Hidden
            || !self.crosswords.mode().contains(Mode::SHOW_CURSOR)
        {
            return None;
        }
        let mut cursor = TerminalCursor::default();
        cursor.col = state.pos.col.0.min(u16::MAX as usize) as u16;
        cursor.row = state.pos.row.0.clamp(0, i32::from(u16::MAX)) as u16;
        Some(cursor)
    }

    fn cursor_position(&self) -> TerminalCursor {
        let pos = self.crosswords.grid.cursor.pos;
        let mut cursor = TerminalCursor::default();
        cursor.col = pos.col.0.min(u16::MAX as usize) as u16;
        cursor.row = pos.row.0.clamp(0, i32::from(u16::MAX)) as u16;
        cursor
    }

    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        self.events.drain()
    }

    fn modes(&self) -> TerminalModes {
        let mode = self.crosswords.mode();
        let mut out = TerminalModes::default();
        out.application_cursor = mode.contains(Mode::APP_CURSOR);
        out.bracketed_paste = mode.contains(Mode::BRACKETED_PASTE);
        if mode.contains(Mode::SGR_MOUSE) {
            out.mouse_tracking = if mode.contains(Mode::MOUSE_MOTION) {
                Some(TerminalMouseTracking::Move)
            } else if mode.contains(Mode::MOUSE_DRAG) {
                Some(TerminalMouseTracking::Drag)
            } else if mode.contains(Mode::MOUSE_REPORT_CLICK) {
                Some(TerminalMouseTracking::Press)
            } else {
                None
            };
        }
        out
    }
}

fn make_crosswords_size(
    cols: usize,
    rows: usize,
    cell_width: u32,
    cell_height: u32,
) -> CrosswordsSize {
    let cw = cell_width.max(1);
    let ch = cell_height.max(1);
    CrosswordsSize::new_with_dimensions(
        cols,
        rows,
        (cols as u32).saturating_mul(cw),
        (rows as u32).saturating_mul(ch),
        cw,
        ch,
    )
}

fn rgba_image_src(width: usize, height: usize, pixels: Vec<u8>) -> Option<ImageSrc> {
    if width == 0 || height == 0 {
        return None;
    }
    let w = u32::try_from(width).ok()?;
    let h = u32::try_from(height).ok()?;
    let expected = u64::from(w).checked_mul(u64::from(h))?.checked_mul(4)?;
    if pixels.len() as u64 != expected {
        return None;
    }
    Some(ImageSrc::rgba(w, h, pixels))
}

fn map_ansi_color(color: AnsiColor, is_fg: bool) -> (Option<TerminalColor>, bool) {
    match color {
        AnsiColor::Indexed(idx) => (Some(TerminalColor::Indexed(idx)), false),
        AnsiColor::Spec(rgb) => (Some(TerminalColor::Rgb(rgb.r, rgb.g, rgb.b)), false),
        AnsiColor::Named(named) => match named {
            NamedColor::Black => (Some(TerminalColor::Indexed(0)), false),
            NamedColor::Red => (Some(TerminalColor::Indexed(1)), false),
            NamedColor::Green => (Some(TerminalColor::Indexed(2)), false),
            NamedColor::Yellow => (Some(TerminalColor::Indexed(3)), false),
            NamedColor::Blue => (Some(TerminalColor::Indexed(4)), false),
            NamedColor::Magenta => (Some(TerminalColor::Indexed(5)), false),
            NamedColor::Cyan => (Some(TerminalColor::Indexed(6)), false),
            NamedColor::White => (Some(TerminalColor::Indexed(7)), false),
            NamedColor::LightBlack => (Some(TerminalColor::Indexed(8)), false),
            NamedColor::LightRed => (Some(TerminalColor::Indexed(9)), false),
            NamedColor::LightGreen => (Some(TerminalColor::Indexed(10)), false),
            NamedColor::LightYellow => (Some(TerminalColor::Indexed(11)), false),
            NamedColor::LightBlue => (Some(TerminalColor::Indexed(12)), false),
            NamedColor::LightMagenta => (Some(TerminalColor::Indexed(13)), false),
            NamedColor::LightCyan => (Some(TerminalColor::Indexed(14)), false),
            NamedColor::LightWhite => (Some(TerminalColor::Indexed(15)), false),
            NamedColor::DimBlack => (Some(TerminalColor::Indexed(0)), is_fg),
            NamedColor::DimRed => (Some(TerminalColor::Indexed(1)), is_fg),
            NamedColor::DimGreen => (Some(TerminalColor::Indexed(2)), is_fg),
            NamedColor::DimYellow => (Some(TerminalColor::Indexed(3)), is_fg),
            NamedColor::DimBlue => (Some(TerminalColor::Indexed(4)), is_fg),
            NamedColor::DimMagenta => (Some(TerminalColor::Indexed(5)), is_fg),
            NamedColor::DimCyan => (Some(TerminalColor::Indexed(6)), is_fg),
            NamedColor::DimWhite => (Some(TerminalColor::Indexed(7)), is_fg),
            NamedColor::DimForeground => (None, is_fg),
            NamedColor::Foreground
            | NamedColor::LightForeground
            | NamedColor::Background
            | NamedColor::Cursor => (None, false),
        },
    }
}

fn map_style(rio: RioStyle) -> TerminalStyle {
    let (fg, fg_dim) = map_ansi_color(rio.fg, true);
    let (bg, _) = map_ansi_color(rio.bg, false);
    let mut out = TerminalStyle::default();
    out.fg = fg;
    out.bg = bg;
    out.bold = rio.flags.contains(StyleFlags::BOLD);
    out.dim = rio.flags.contains(StyleFlags::DIM) || fg_dim;
    out.italic = rio.flags.contains(StyleFlags::ITALIC);
    out.underline = rio.flags.intersects(StyleFlags::ALL_UNDERLINES);
    out.strikethrough = rio.flags.contains(StyleFlags::STRIKEOUT);
    out.inverse = rio.flags.contains(StyleFlags::INVERSE);
    out.hidden = rio.flags.contains(StyleFlags::HIDDEN);
    out
}

fn masked_placeholder_style(rio: RioStyle) -> TerminalStyle {
    // Strip fg/underline/inverse used to encode Kitty image_id / placement_id, keeping only bg.
    let (bg, _) = map_ansi_color(rio.bg, false);
    let mut out = TerminalStyle::default();
    out.bg = bg;
    out
}

#[derive(Debug, Clone, Copy)]
struct ClipRect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

fn clip_quad(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    source_rect: [f32; 4],
    clip: ClipRect,
) -> Option<(f32, f32, f32, f32, [f32; 4])> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let nx0 = x.max(clip.x0);
    let ny0 = y.max(clip.y0);
    let nx1 = (x + width).min(clip.x1);
    let ny1 = (y + height).min(clip.y1);
    if nx1 <= nx0 || ny1 <= ny0 {
        return None;
    }
    let [u0, v0, u1, v1] = source_rect;
    let fx0 = (nx0 - x) / width;
    let fx1 = (nx1 - x) / width;
    let fy0 = (ny0 - y) / height;
    let fy1 = (ny1 - y) / height;
    Some((
        nx0,
        ny0,
        nx1 - nx0,
        ny1 - ny0,
        [
            u0 + (u1 - u0) * fx0,
            v0 + (v1 - v0) * fy0,
            u0 + (u1 - u0) * fx1,
            v0 + (v1 - v0) * fy1,
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    fn red_2x2_rgba_b64() -> String {
        let pixels: [u8; 16] = [
            255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
        ];
        STANDARD.encode(pixels)
    }

    #[test]
    fn maps_16_named_256_indexed_24bit_rgb_and_sgr_attributes() {
        let mut emu = RioEmulator::new(TerminalSize::new(40, 6), 100);
        emu.feed(
            concat!(
                "\x1b[31;42;1;3;4;9mA\x1b[0m",
                "\x1b[91;2;7;8mB\x1b[0m",
                "\x1b[38;5;208;48;5;17mC\x1b[0m",
                "\x1b[38;2;12;34;56;48;2;78;90;123mD\x1b[0m",
            )
            .as_bytes(),
        );
        let line = emu.line(0);
        assert_eq!(line.text(), "ABCD");
        assert_eq!(line.runs.len(), 4);

        let a = &line.runs[0];
        assert_eq!(a.text, "A");
        assert_eq!(a.style.fg, Some(TerminalColor::Indexed(1)));
        assert_eq!(a.style.bg, Some(TerminalColor::Indexed(2)));
        assert!(a.style.bold);
        assert!(a.style.italic);
        assert!(a.style.underline);
        assert!(a.style.strikethrough);

        let b = &line.runs[1];
        assert_eq!(b.text, "B");
        assert_eq!(b.style.fg, Some(TerminalColor::Indexed(9)));
        assert!(b.style.dim);
        assert!(b.style.inverse);
        assert!(b.style.hidden);

        let c = &line.runs[2];
        assert_eq!(c.text, "C");
        assert_eq!(c.style.fg, Some(TerminalColor::Indexed(208)));
        assert_eq!(c.style.bg, Some(TerminalColor::Indexed(17)));

        let d = &line.runs[3];
        assert_eq!(d.text, "D");
        assert_eq!(d.style.fg, Some(TerminalColor::Rgb(12, 34, 56)));
        assert_eq!(d.style.bg, Some(TerminalColor::Rgb(78, 90, 123)));
    }

    #[test]
    fn emits_title_and_bell_while_suppressing_all_protocol_replies() {
        let mut emu = RioEmulator::new(TerminalSize::new(40, 6), 100);
        emu.feed(
            concat!(
                "\x1b]2;Lyrel Rio\x07",
                "\x07",
                "\x1b[c",
                "\x1b[6n",
                "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
                "\x1b]11;?\x07",
            )
            .as_bytes(),
        );
        let events = emu.take_events();
        assert!(
            events.contains(&TerminalEmulatorEvent::Title("Lyrel Rio".to_owned())),
            "expected Title event, got {events:?}"
        );
        assert!(
            events.contains(&TerminalEmulatorEvent::Bell),
            "expected Bell event, got {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, TerminalEmulatorEvent::Reply(_))),
            "client RioEmulator must never emit Reply events, got {events:?}"
        );
    }

    #[test]
    fn tracks_modes_kitty_keyboard_flags_and_dec_1004_focus() {
        let mut emu = RioEmulator::new(TerminalSize::new(40, 6), 100);
        assert!(!emu.modes().application_cursor);
        assert!(!emu.modes().bracketed_paste);
        assert_eq!(emu.modes().mouse_tracking, None);
        assert_eq!(emu.kitty_keyboard_flags(), 0);
        assert!(!emu.focus_reporting());

        emu.feed(b"\x1b[?1h\x1b[?2004h\x1b[?1002;1006h\x1b[>1u\x1b[?1004h");
        assert!(emu.modes().application_cursor);
        assert!(emu.modes().bracketed_paste);
        assert_eq!(
            emu.modes().mouse_tracking,
            Some(TerminalMouseTracking::Drag)
        );
        assert_eq!(emu.kitty_keyboard_flags(), 1);
        assert!(emu.focus_reporting());

        emu.feed(b"\x1b[<u\x1b[?1004l");
        assert_eq!(emu.kitty_keyboard_flags(), 0);
        assert!(!emu.focus_reporting());
    }

    #[test]
    fn preserves_cjk_wide_chars_scrollback_and_hidden_cursor_position() {
        let mut emu = RioEmulator::new(TerminalSize::new(20, 3), 50);
        emu.feed("一二abc\r\nline2\r\nline3\r\nline4\x1b[?25l".as_bytes());
        assert_eq!(emu.line_count(), 4);
        assert_eq!(emu.line(0).text(), "一二abc");
        assert_eq!(emu.line(3).text(), "line4");
        assert_eq!(emu.cursor(), None);
        let pos = emu.cursor_position();
        assert_eq!(pos.col, 5);
        assert_eq!(pos.row, 2);
    }

    #[test]
    fn kitty_virtual_placeholder_renders_overlay_and_masks_u10eeee_and_diacritics() {
        let mut emu = RioEmulator::new(TerminalSize::new(20, 6), 100);
        let payload = red_2x2_rgba_b64();
        let transmit = format!("\x1b_Ga=T,f=32,s=2,v=2,i=42,U=1,c=4,r=2,q=2;{payload}\x1b\\");
        emu.feed(transmit.as_bytes());
        let row0 = "\x1b[1;1H\x1b[38;2;0;0;42m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{10EEEE}\u{10EEEE}\x1b[0m OK";
        let row1 = "\x1b[2;1H\x1b[38;2;0;0;42m\u{10EEEE}\u{030D}\u{0305}\u{10EEEE}\u{10EEEE}\u{10EEEE}\x1b[0m";
        emu.feed(row0.as_bytes());
        emu.feed(row1.as_bytes());

        let line0 = emu.line(0).text();
        let line1 = emu.line(1).text();
        assert!(
            !line0.contains('\u{10EEEE}'),
            "line0 leaked U+10EEEE: {line0:?}"
        );
        assert!(
            !line0.contains('\u{0305}'),
            "line0 leaked diacritic: {line0:?}"
        );
        assert!(
            !line1.contains('\u{10EEEE}'),
            "line1 leaked U+10EEEE: {line1:?}"
        );
        assert!(
            !line1.contains('\u{030D}'),
            "line1 leaked diacritic: {line1:?}"
        );
        assert!(
            line0.ends_with(" OK"),
            "adjacent text should stay aligned: {line0:?}"
        );

        let overlays = emu.collect_overlays(8.0, 18.0, 0.0, 0.0, 0);
        assert_eq!(
            overlays.len(),
            1,
            "contiguous 2-row virtual placement should merge into 1 overlay"
        );
        let first = &overlays[0];
        assert!(first.width > 0.0 && first.height > 0.0);

        // Per Kitty spec, virtual placements are deleted by id (`d=I,i=42`),
        // whereas `d=A` clears direct visible placements while preserving virtual refs.
        emu.feed(b"\x1b_Ga=d,d=I,i=42\x1b\\");
        let after_delete = emu.collect_overlays(8.0, 18.0, 0.0, 0.0, 0);
        assert!(
            after_delete.is_empty(),
            "expected overlays cleared after a=d,d=I, got {after_delete:?}"
        );
    }

    #[test]
    fn kitty_direct_placement_with_crop_scrollback_offset_and_delete_works() {
        let mut emu = RioEmulator::new(TerminalSize::new(20, 6), 100);
        let payload = red_2x2_rgba_b64();
        let seq = format!(
            "\x1b[2;3H\x1b_Ga=T,f=32,s=2,v=2,i=7,p=1,x=1,y=0,w=1,h=2,c=3,r=2,q=2;{payload}\x1b\\"
        );
        emu.feed(seq.as_bytes());

        let overlays = emu.collect_overlays(8.0, 18.0, 0.0, 0.0, 0);
        assert_eq!(overlays.len(), 1, "expected 1 direct placement overlay");
        let ov = &overlays[0];
        assert!((ov.x - 16.0).abs() < 0.01, "expected x=16, got {}", ov.x);
        assert!((ov.y - 18.0).abs() < 0.01, "expected y=18, got {}", ov.y);
        assert!(
            (ov.width - 24.0).abs() < 0.01,
            "expected w=24, got {}",
            ov.width
        );
        assert!(
            (ov.height - 36.0).abs() < 0.01,
            "expected h=36, got {}",
            ov.height
        );
        assert!((ov.source_rect[0] - 0.5).abs() < 0.01);
        assert!((ov.source_rect[2] - 1.0).abs() < 0.01);

        // Scroll 2 lines into primary scrollback, then verify scroll_offset_rows=2 restores y=18.
        emu.feed(b"\x1b[6;1H\r\n\r\n");
        let at_bottom = emu.collect_overlays(8.0, 18.0, 0.0, 0.0, 0);
        assert_eq!(at_bottom.len(), 1);
        assert!(
            at_bottom[0].y.abs() < 0.01,
            "expected clipped top y=0, got {}",
            at_bottom[0].y
        );
        assert!((at_bottom[0].height - 18.0).abs() < 0.01);

        let scrolled_up = emu.collect_overlays(8.0, 18.0, 0.0, 0.0, 2);
        assert_eq!(scrolled_up.len(), 1);
        assert!((scrolled_up[0].y - 18.0).abs() < 0.01);
        assert!((scrolled_up[0].height - 36.0).abs() < 0.01);

        emu.feed(b"\x1b_Ga=d,d=i,i=7,p=1\x1b\\");
        assert!(emu.collect_overlays(8.0, 18.0, 0.0, 0.0, 0).is_empty());
    }

    #[test]
    fn sixel_atlas_placement_renders_on_same_overlay_layer() {
        let mut emu = RioEmulator::new(TerminalSize::new(20, 6), 100);
        // Minimal 8x6 red Sixel image
        emu.feed(b"\x1bPq\"1;1;8;6#0;2;100;0;0#0!8~\x1b\\");
        let overlays = emu.collect_overlays(8.0, 18.0, 0.0, 0.0, 0);
        assert_eq!(overlays.len(), 1, "expected 1 Sixel atlas overlay");
        assert!(overlays[0].width > 0.0 && overlays[0].height > 0.0);
    }
}
