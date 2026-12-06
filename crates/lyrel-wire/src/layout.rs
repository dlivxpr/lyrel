use std::collections::{BTreeMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Current declarative shell layout JSON schema version.
pub const SHELL_LAYOUT_SCHEMA_VERSION: u32 = 1;

/// Top-level window shell regions composable via `~/.config/lyrel/layouts/*.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellRegionId {
    Titlebar,
    Sidebar,
    Canvas,
    RightPanel,
    Statusbar,
}

impl ShellRegionId {
    pub const ALL: [Self; 5] = [
        Self::Titlebar,
        Self::Sidebar,
        Self::Canvas,
        Self::RightPanel,
        Self::Statusbar,
    ];

    pub const WORKSPACE_BAND: [Self; 3] = [Self::Sidebar, Self::Canvas, Self::RightPanel];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Titlebar => "titlebar",
            Self::Sidebar => "sidebar",
            Self::Canvas => "canvas",
            Self::RightPanel => "right_panel",
            Self::Statusbar => "statusbar",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "titlebar" => Some(Self::Titlebar),
            "sidebar" => Some(Self::Sidebar),
            "canvas" => Some(Self::Canvas),
            "right_panel" => Some(Self::RightPanel),
            "statusbar" => Some(Self::Statusbar),
            _ => None,
        }
    }

    pub const fn default_order(self) -> i32 {
        match self {
            Self::Titlebar => 0,
            Self::Sidebar => 0,
            Self::Canvas => 1,
            Self::RightPanel => 2,
            Self::Statusbar => 2,
        }
    }

    pub const fn native_component(self) -> NativeComponentId {
        match self {
            Self::Titlebar => NativeComponentId::Titlebar,
            Self::Sidebar => NativeComponentId::Sidebar,
            Self::Canvas => NativeComponentId::Canvas,
            Self::RightPanel => NativeComponentId::RightPanel,
            Self::Statusbar => NativeComponentId::Statusbar,
        }
    }
}

impl fmt::Display for ShellRegionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compiled-in native GPUI component identifiers mountable into top-level shell slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NativeComponentId {
    #[serde(rename = "native.titlebar")]
    Titlebar,
    #[serde(rename = "native.sidebar")]
    Sidebar,
    #[serde(rename = "native.canvas")]
    Canvas,
    #[serde(rename = "native.right_panel")]
    RightPanel,
    #[serde(rename = "native.statusbar")]
    Statusbar,
}

impl NativeComponentId {
    pub const ALL: [Self; 5] = [
        Self::Titlebar,
        Self::Sidebar,
        Self::Canvas,
        Self::RightPanel,
        Self::Statusbar,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Titlebar => "native.titlebar",
            Self::Sidebar => "native.sidebar",
            Self::Canvas => "native.canvas",
            Self::RightPanel => "native.right_panel",
            Self::Statusbar => "native.statusbar",
        }
    }

    pub const fn owning_region(self) -> ShellRegionId {
        match self {
            Self::Titlebar => ShellRegionId::Titlebar,
            Self::Sidebar => ShellRegionId::Sidebar,
            Self::Canvas => ShellRegionId::Canvas,
            Self::RightPanel => ShellRegionId::RightPanel,
            Self::Statusbar => ShellRegionId::Statusbar,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "native.titlebar" => Some(Self::Titlebar),
            "native.sidebar" => Some(Self::Sidebar),
            "native.canvas" => Some(Self::Canvas),
            "native.right_panel" => Some(Self::RightPanel),
            "native.statusbar" => Some(Self::Statusbar),
            _ => None,
        }
    }
}

/// Parsed component target for a shell slot: either a compiled native GPUI
/// component or a reserved plugin panel slot (`plugin:<plugin_id>:<panel_id>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ComponentMount {
    Native(NativeComponentId),
    Plugin {
        plugin_id: String,
        panel_id: String,
    },
}

impl ComponentMount {
    pub fn parse(raw: &str) -> Option<Self> {
        if let Some(native) = NativeComponentId::parse(raw) {
            return Some(Self::Native(native));
        }
        let rest = raw.strip_prefix("plugin:")?;
        let (plugin_id, panel_id) = rest.split_once(':')?;
        if is_valid_ident(plugin_id) && is_valid_ident(panel_id) {
            Some(Self::Plugin {
                plugin_id: plugin_id.to_owned(),
                panel_id: panel_id.to_owned(),
            })
        } else {
            None
        }
    }
}

fn is_valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Sizing constraints for a shell region or slot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RegionSize {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub px: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_px: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_px: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flex: Option<f32>,
}

/// A single mounted slot within a top-level shell region.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutSlot {
    pub id: String,
    pub component: String,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub order: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<RegionSize>,
}

impl LayoutSlot {
    pub fn parsed_component(&self) -> Option<ComponentMount> {
        ComponentMount::parse(&self.component)
    }
}

/// Configuration for one of the five top-level shell regions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionLayout {
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub order: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<RegionSize>,
    #[serde(default)]
    pub slots: Vec<LayoutSlot>,
}

impl RegionLayout {
    pub fn builtin_default(region: ShellRegionId) -> Self {
        let slot_id = match region {
            ShellRegionId::Titlebar => "titlebar-main",
            ShellRegionId::Sidebar => "sidebar-main",
            ShellRegionId::Canvas => "canvas-main",
            ShellRegionId::RightPanel => "right-panel-main",
            ShellRegionId::Statusbar => "statusbar-main",
        };
        Self {
            visible: true,
            order: region.default_order(),
            size: None,
            slots: vec![LayoutSlot {
                id: slot_id.to_owned(),
                component: region.native_component().as_str().to_owned(),
                visible: true,
                order: 0,
                size: None,
            }],
        }
    }

    /// Slots sorted deterministically by `order` (preserving declaration order on ties).
    pub fn ordered_slots(&self) -> Vec<&LayoutSlot> {
        let mut slots: Vec<(usize, &LayoutSlot)> = self.slots.iter().enumerate().collect();
        slots.sort_by_key(|(idx, slot)| (slot.order, *idx));
        slots.into_iter().map(|(_, slot)| slot).collect()
    }

    /// Whether the region is visible and mounts its compiled native component visibly.
    pub fn mounts_native(&self, native: NativeComponentId) -> bool {
        self.visible
            && self.slots.iter().any(|slot| {
                slot.visible && slot.parsed_component() == Some(ComponentMount::Native(native))
            })
    }

    /// Visible reserved plugin slots in display order.
    pub fn visible_plugin_slots(&self) -> Vec<(&LayoutSlot, String, String)> {
        if !self.visible {
            return Vec::new();
        }
        self.ordered_slots()
            .into_iter()
            .filter(|slot| slot.visible)
            .filter_map(|slot| match slot.parsed_component() {
                Some(ComponentMount::Plugin {
                    plugin_id,
                    panel_id,
                }) => Some((slot, plugin_id, panel_id)),
                _ => None,
            })
            .collect()
    }
}

/// Top-level regions map serialized with canonical snake_case keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShellRegions {
    pub titlebar: RegionLayout,
    pub sidebar: RegionLayout,
    pub canvas: RegionLayout,
    pub right_panel: RegionLayout,
    pub statusbar: RegionLayout,
}

impl ShellRegions {
    pub fn builtin_default() -> Self {
        Self {
            titlebar: RegionLayout::builtin_default(ShellRegionId::Titlebar),
            sidebar: RegionLayout::builtin_default(ShellRegionId::Sidebar),
            canvas: RegionLayout::builtin_default(ShellRegionId::Canvas),
            right_panel: RegionLayout::builtin_default(ShellRegionId::RightPanel),
            statusbar: RegionLayout::builtin_default(ShellRegionId::Statusbar),
        }
    }

    pub fn get(&self, id: ShellRegionId) -> &RegionLayout {
        match id {
            ShellRegionId::Titlebar => &self.titlebar,
            ShellRegionId::Sidebar => &self.sidebar,
            ShellRegionId::Canvas => &self.canvas,
            ShellRegionId::RightPanel => &self.right_panel,
            ShellRegionId::Statusbar => &self.statusbar,
        }
    }

    pub fn get_mut(&mut self, id: ShellRegionId) -> &mut RegionLayout {
        match id {
            ShellRegionId::Titlebar => &mut self.titlebar,
            ShellRegionId::Sidebar => &mut self.sidebar,
            ShellRegionId::Canvas => &mut self.canvas,
            ShellRegionId::RightPanel => &mut self.right_panel,
            ShellRegionId::Statusbar => &mut self.statusbar,
        }
    }
}

/// Validated declarative top-level window shell layout (`~/.config/lyrel/layouts/*.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShellLayout {
    pub schema_version: u32,
    pub name: String,
    pub regions: ShellRegions,
}

impl ShellLayout {
    /// Compiled-in default layout used when no custom layout is present, when a
    /// custom layout fails validation, or when Safe Mode / Escape Hatch is active.
    pub fn builtin_default() -> Self {
        Self {
            schema_version: SHELL_LAYOUT_SCHEMA_VERSION,
            name: "default".to_owned(),
            regions: ShellRegions::builtin_default(),
        }
    }

    pub fn region(&self, id: ShellRegionId) -> &RegionLayout {
        self.regions.get(id)
    }

    /// Horizontal order of the three workspace-band regions (`sidebar`, `canvas`, `right_panel`).
    pub fn workspace_region_order(&self) -> Vec<ShellRegionId> {
        let mut order: Vec<(i32, usize, ShellRegionId)> = ShellRegionId::WORKSPACE_BAND
            .into_iter()
            .enumerate()
            .map(|(idx, id)| (self.region(id).order, idx, id))
            .collect();
        order.sort_by_key(|(ord, idx, _)| (*ord, *idx));
        order.into_iter().map(|(_, _, id)| id).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutDiagnostic {
    pub code: String,
    pub severity: DiagnosticSeverity,
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutValidationReport {
    pub valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_name: Option<String>,
    pub diagnostics: Vec<LayoutDiagnostic>,
}

fn default_true() -> bool {
    true
}

fn push_error(
    diagnostics: &mut Vec<LayoutDiagnostic>,
    code: &'static str,
    path: impl Into<String>,
    message: impl Into<String>,
) {
    diagnostics.push(LayoutDiagnostic {
        code: code.to_owned(),
        severity: DiagnosticSeverity::Error,
        path: path.into(),
        message: message.into(),
    });
}

fn parse_size(
    value: &Value,
    path: &str,
    diagnostics: &mut Vec<LayoutDiagnostic>,
) -> Option<RegionSize> {
    if value.is_null() {
        return None;
    }
    let Some(obj) = value.as_object() else {
        push_error(
            diagnostics,
            "E_INVALID_SIZE",
            path,
            "size must be an object with optional positive numbers px, min_px, max_px, flex",
        );
        return None;
    };

    for key in obj.keys() {
        if !matches!(key.as_str(), "px" | "min_px" | "max_px" | "flex") {
            push_error(
                diagnostics,
                "E_UNKNOWN_FIELD",
                format!("{path}/{key}"),
                format!("unknown size field `{key}`"),
            );
        }
    }

    let mut parse_pos = |field: &str| -> Option<f32> {
        let v = obj.get(field)?;
        if v.is_null() {
            return None;
        }
        match v.as_f64() {
            Some(n) if n.is_finite() && n > 0.0 => Some(n as f32),
            _ => {
                push_error(
                    diagnostics,
                    "E_INVALID_SIZE",
                    format!("{path}/{field}"),
                    format!("`{field}` must be a finite number greater than 0"),
                );
                None
            }
        }
    };

    let size = RegionSize {
        px: parse_pos("px"),
        min_px: parse_pos("min_px"),
        max_px: parse_pos("max_px"),
        flex: parse_pos("flex"),
    };

    if let (Some(min_px), Some(max_px)) = (size.min_px, size.max_px)
        && min_px > max_px
    {
        push_error(
            diagnostics,
            "E_INVALID_SIZE",
            path,
            format!("min_px ({min_px}) cannot exceed max_px ({max_px})"),
        );
    }

    Some(size)
}

/// Validate a declarative shell layout JSON string against schema v1.
///
/// Always returns a structured [`LayoutValidationReport`]. When `report.valid`
/// is `true`, returns `Some(ShellLayout)`; otherwise returns `None`.
pub fn validate_layout_str(raw: &str) -> (Option<ShellLayout>, LayoutValidationReport) {
    let value: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            let diagnostics = vec![LayoutDiagnostic {
                code: "E_JSON_SYNTAX".to_owned(),
                severity: DiagnosticSeverity::Error,
                path: "/".to_owned(),
                message: format!(
                    "invalid JSON syntax at line {}, column {}: {err}",
                    err.line(),
                    err.column()
                ),
            }];
            return (
                None,
                LayoutValidationReport {
                    valid: false,
                    schema_version: None,
                    layout_name: None,
                    diagnostics,
                },
            );
        }
    };

    validate_layout_value(&value)
}

/// Validate an already-parsed JSON [`Value`] as a declarative shell layout.
pub fn validate_layout_value(value: &Value) -> (Option<ShellLayout>, LayoutValidationReport) {
    let mut diagnostics = Vec::new();
    let Some(root) = value.as_object() else {
        push_error(
            &mut diagnostics,
            "E_INVALID_TYPE",
            "/",
            "layout root must be a JSON object",
        );
        return (
            None,
            LayoutValidationReport {
                valid: false,
                schema_version: None,
                layout_name: None,
                diagnostics,
            },
        );
    };

    for key in root.keys() {
        if !matches!(key.as_str(), "schema_version" | "name" | "regions" | "$schema") {
            push_error(
                &mut diagnostics,
                "E_UNKNOWN_FIELD",
                format!("/{key}"),
                format!("unknown top-level layout field `{key}`"),
            );
        }
    }

    let schema_version = match root.get("schema_version") {
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(ver) => {
                if ver != SHELL_LAYOUT_SCHEMA_VERSION {
                    push_error(
                        &mut diagnostics,
                        "E_SCHEMA_VERSION",
                        "/schema_version",
                        format!(
                            "unsupported schema_version {ver}; expected {SHELL_LAYOUT_SCHEMA_VERSION}"
                        ),
                    );
                }
                Some(ver)
            }
            None => {
                push_error(
                    &mut diagnostics,
                    "E_SCHEMA_VERSION",
                    "/schema_version",
                    format!(
                        "schema_version must be integer {SHELL_LAYOUT_SCHEMA_VERSION}"
                    ),
                );
                None
            }
        },
        None => {
            push_error(
                &mut diagnostics,
                "E_SCHEMA_VERSION",
                "/schema_version",
                format!("missing required schema_version (expected {SHELL_LAYOUT_SCHEMA_VERSION})"),
            );
            None
        }
    };

    let layout_name = match root.get("name") {
        Some(v) => match v.as_str() {
            Some(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            Some(_) => {
                push_error(
                    &mut diagnostics,
                    "E_EMPTY_NAME",
                    "/name",
                    "layout name must be a non-empty string",
                );
                Some(String::new())
            }
            None => {
                push_error(
                    &mut diagnostics,
                    "E_EMPTY_NAME",
                    "/name",
                    "layout name must be a non-empty string",
                );
                None
            }
        },
        None => {
            push_error(
                &mut diagnostics,
                "E_EMPTY_NAME",
                "/name",
                "missing required layout name",
            );
            None
        }
    };

    let mut regions = ShellRegions::builtin_default();
    let mut seen_slot_ids = HashSet::new();

    match root.get("regions") {
        Some(Value::Object(regions_obj)) => {
            let mut explicit_regions: BTreeMap<ShellRegionId, &Value> = BTreeMap::new();
            for (key, region_val) in regions_obj {
                match ShellRegionId::from_key(key) {
                    Some(region_id) => {
                        explicit_regions.insert(region_id, region_val);
                    }
                    None => {
                        push_error(
                            &mut diagnostics,
                            "E_UNKNOWN_REGION",
                            format!("/regions/{key}"),
                            format!(
                                "unknown shell region `{key}`; allowed regions are titlebar, sidebar, canvas, right_panel, statusbar"
                            ),
                        );
                    }
                }
            }

            for (region_id, region_val) in explicit_regions {
                let path = format!("/regions/{region_id}");
                let Some(region_obj) = region_val.as_object() else {
                    push_error(
                        &mut diagnostics,
                        "E_INVALID_TYPE",
                        &path,
                        format!("region `{region_id}` must be a JSON object"),
                    );
                    continue;
                };

                for key in region_obj.keys() {
                    if !matches!(key.as_str(), "visible" | "order" | "size" | "slots") {
                        push_error(
                            &mut diagnostics,
                            "E_UNKNOWN_FIELD",
                            format!("{path}/{key}"),
                            format!("unknown field `{key}` in region `{region_id}`"),
                        );
                    }
                }

                let mut parsed_region = RegionLayout::builtin_default(region_id);

                if let Some(vis) = region_obj.get("visible") {
                    match vis.as_bool() {
                        Some(b) => parsed_region.visible = b,
                        None => push_error(
                            &mut diagnostics,
                            "E_INVALID_TYPE",
                            format!("{path}/visible"),
                            "visible must be a boolean",
                        ),
                    }
                }

                if let Some(ord) = region_obj.get("order") {
                    match ord.as_i64().and_then(|n| i32::try_from(n).ok()) {
                        Some(n) => parsed_region.order = n,
                        None => push_error(
                            &mut diagnostics,
                            "E_INVALID_TYPE",
                            format!("{path}/order"),
                            "order must be a 32-bit integer",
                        ),
                    }
                }

                if let Some(size_val) = region_obj.get("size") {
                    parsed_region.size =
                        parse_size(size_val, &format!("{path}/size"), &mut diagnostics);
                }

                if let Some(slots_val) = region_obj.get("slots") {
                    match slots_val.as_array() {
                        Some(arr) => {
                            let mut parsed_slots = Vec::with_capacity(arr.len());
                            for (idx, slot_val) in arr.iter().enumerate() {
                                let slot_path = format!("{path}/slots/{idx}");
                                let Some(slot_obj) = slot_val.as_object() else {
                                    push_error(
                                        &mut diagnostics,
                                        "E_INVALID_TYPE",
                                        &slot_path,
                                        "slot entry must be a JSON object",
                                    );
                                    continue;
                                };

                                for key in slot_obj.keys() {
                                    if !matches!(
                                        key.as_str(),
                                        "id" | "component" | "visible" | "order" | "size"
                                    ) {
                                        push_error(
                                            &mut diagnostics,
                                            "E_UNKNOWN_FIELD",
                                            format!("{slot_path}/{key}"),
                                            format!("unknown slot field `{key}`"),
                                        );
                                    }
                                }

                                let slot_id = match slot_obj.get("id").and_then(Value::as_str) {
                                    Some(id) if !id.trim().is_empty() => {
                                        let trimmed = id.trim().to_owned();
                                        if !seen_slot_ids.insert(trimmed.clone()) {
                                            push_error(
                                                &mut diagnostics,
                                                "E_DUPLICATE_SLOT_ID",
                                                format!("{slot_path}/id"),
                                                format!("duplicate slot id `{trimmed}`"),
                                            );
                                        }
                                        trimmed
                                    }
                                    _ => {
                                        push_error(
                                            &mut diagnostics,
                                            "E_EMPTY_SLOT_ID",
                                            format!("{slot_path}/id"),
                                            "slot id must be a non-empty string",
                                        );
                                        String::new()
                                    }
                                };

                                let component =
                                    match slot_obj.get("component").and_then(Value::as_str) {
                                        Some(raw_comp) => {
                                            match ComponentMount::parse(raw_comp) {
                                                Some(ComponentMount::Native(native)) => {
                                                    if native.owning_region() != region_id {
                                                        push_error(
                                                            &mut diagnostics,
                                                            "E_WRONG_REGION_COMPONENT",
                                                            format!("{slot_path}/component"),
                                                            format!(
                                                                "native component `{raw_comp}` belongs to region `{}`, not `{region_id}`",
                                                                native.owning_region()
                                                            ),
                                                        );
                                                    }
                                                }
                                                Some(ComponentMount::Plugin { .. }) => {}
                                                None => {
                                                    push_error(
                                                        &mut diagnostics,
                                                        "E_UNKNOWN_COMPONENT",
                                                        format!("{slot_path}/component"),
                                                        format!(
                                                            "unknown component `{raw_comp}`; expected one of native.titlebar, native.sidebar, native.canvas, native.right_panel, native.statusbar, or plugin:<plugin_id>:<panel_id>"
                                                        ),
                                                    );
                                                }
                                            }
                                            raw_comp.to_owned()
                                        }
                                        None => {
                                            push_error(
                                                &mut diagnostics,
                                                "E_UNKNOWN_COMPONENT",
                                                format!("{slot_path}/component"),
                                                "slot component must be a string",
                                            );
                                            String::new()
                                        }
                                    };

                                let visible = match slot_obj.get("visible") {
                                    None => true,
                                    Some(v) => match v.as_bool() {
                                        Some(b) => b,
                                        None => {
                                            push_error(
                                                &mut diagnostics,
                                                "E_INVALID_TYPE",
                                                format!("{slot_path}/visible"),
                                                "slot visible must be a boolean",
                                            );
                                            true
                                        }
                                    },
                                };

                                let order = match slot_obj.get("order") {
                                    None => idx as i32,
                                    Some(v) => match v.as_i64().and_then(|n| i32::try_from(n).ok())
                                    {
                                        Some(n) => n,
                                        None => {
                                            push_error(
                                                &mut diagnostics,
                                                "E_INVALID_TYPE",
                                                format!("{slot_path}/order"),
                                                "slot order must be a 32-bit integer",
                                            );
                                            idx as i32
                                        }
                                    },
                                };

                                let size = slot_obj.get("size").and_then(|s| {
                                    parse_size(s, &format!("{slot_path}/size"), &mut diagnostics)
                                });

                                parsed_slots.push(LayoutSlot {
                                    id: slot_id,
                                    component,
                                    visible,
                                    order,
                                    size,
                                });
                            }
                            parsed_region.slots = parsed_slots;
                        }
                        None => push_error(
                            &mut diagnostics,
                            "E_INVALID_TYPE",
                            format!("{path}/slots"),
                            "slots must be an array",
                        ),
                    }
                }

                *regions.get_mut(region_id) = parsed_region;
            }
        }
        Some(_) => {
            push_error(
                &mut diagnostics,
                "E_INVALID_TYPE",
                "/regions",
                "regions must be a JSON object",
            );
        }
        None => {
            push_error(
                &mut diagnostics,
                "E_MISSING_REGIONS",
                "/regions",
                "missing required regions object",
            );
        }
    }

    if !regions.canvas.visible {
        push_error(
            &mut diagnostics,
            "E_CANVAS_HIDDEN",
            "/regions/canvas/visible",
            "the canvas region must remain visible",
        );
    } else if !regions.canvas.mounts_native(NativeComponentId::Canvas) {
        push_error(
            &mut diagnostics,
            "E_MISSING_CANVAS",
            "/regions/canvas/slots",
            "the canvas region must mount a visible `native.canvas` slot",
        );
    }

    let has_errors = diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error);

    let report = LayoutValidationReport {
        valid: !has_errors,
        schema_version,
        layout_name: layout_name.clone(),
        diagnostics,
    };

    if has_errors {
        (None, report)
    } else {
        (
            Some(ShellLayout {
                schema_version: schema_version.unwrap_or(SHELL_LAYOUT_SCHEMA_VERSION),
                name: layout_name.unwrap_or_else(|| "default".to_owned()),
                regions,
            }),
            report,
        )
    }
}

/// Self-describing JSON Schema (Draft 2020-12) for `~/.config/lyrel/layouts/*.json`.
pub fn layout_json_schema() -> Value {
    let size_def = json!({
        "type": ["object", "null"],
        "additionalProperties": false,
        "properties": {
            "px": { "type": ["number", "null"], "exclusiveMinimum": 0 },
            "min_px": { "type": ["number", "null"], "exclusiveMinimum": 0 },
            "max_px": { "type": ["number", "null"], "exclusiveMinimum": 0 },
            "flex": { "type": ["number", "null"], "exclusiveMinimum": 0 }
        }
    });

    let slot_def = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["id", "component"],
        "properties": {
            "id": { "type": "string", "minLength": 1 },
            "component": {
                "type": "string",
                "description": "Compiled native GPUI component ID (native.titlebar, native.sidebar, native.canvas, native.right_panel, native.statusbar) or reserved plugin panel slot (plugin:<plugin_id>:<panel_id>)."
            },
            "visible": { "type": "boolean", "default": true },
            "order": { "type": "integer", "default": 0 },
            "size": { "$ref": "#/$defs/RegionSize" }
        }
    });

    let region_def = json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "visible": { "type": "boolean", "default": true },
            "order": { "type": "integer" },
            "size": { "$ref": "#/$defs/RegionSize" },
            "slots": {
                "type": "array",
                "items": { "$ref": "#/$defs/LayoutSlot" }
            }
        }
    });

    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://lyrel.dev/schemas/layout.v1.schema.json",
        "title": "Lyrel Declarative Shell Layout",
        "type": "object",
        "additionalProperties": false,
        "required": ["schema_version", "name", "regions"],
        "properties": {
            "$schema": { "type": "string" },
            "schema_version": { "type": "integer", "const": SHELL_LAYOUT_SCHEMA_VERSION },
            "name": { "type": "string", "minLength": 1 },
            "regions": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "titlebar": { "$ref": "#/$defs/RegionLayout" },
                    "sidebar": { "$ref": "#/$defs/RegionLayout" },
                    "canvas": { "$ref": "#/$defs/RegionLayout" },
                    "right_panel": { "$ref": "#/$defs/RegionLayout" },
                    "statusbar": { "$ref": "#/$defs/RegionLayout" }
                }
            }
        },
        "$defs": {
            "RegionSize": size_def,
            "LayoutSlot": slot_def,
            "RegionLayout": region_def
        }
    })
}
