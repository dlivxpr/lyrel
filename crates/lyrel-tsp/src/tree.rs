//! TSP v1 document tree model, incremental op application, and snapshots.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::protocol::{Font, Mode, OpenMsg, Region, WireNode};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceNode {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub props: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub settled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceSnapshot {
    pub id: String,
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub listen: bool,
    #[serde(default)]
    pub sendable: bool,
    #[serde(default)]
    pub chat: bool,
    pub font: Font,
    pub anchor: u64,
    pub open: bool,
    pub settled: bool,
    pub tombstone: bool,
    pub suspended: bool,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub main: Vec<WireNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dock: Vec<WireNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer: Vec<WireNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold_start: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold_end: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Surface {
    pub id: String,
    pub mode: Mode,
    pub title: Option<String>,
    pub role: Option<String>,
    pub listen: bool,
    #[serde(default)]
    pub sendable: bool,
    #[serde(default)]
    pub chat: bool,
    pub closable: bool,
    pub font: Font,
    pub anchor: u64,
    pub open: bool,
    pub keep: bool,
    pub settled: bool,
    pub tombstone: bool,
    pub suspended: bool,
    pub seq: u64,
    pub acked_seq: u64,
    pub focused: Option<String>,
    pub sheets: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold_start: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold_end: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens_id: Option<String>,
    pub(crate) nodes: HashMap<String, SurfaceNode>,
    pub(crate) parent: HashMap<String, String>,
    pub(crate) estimated_bytes: usize,
    pub(crate) settled_order: u64,
}

impl Surface {
    pub fn open(msg: OpenMsg, anchor: u64) -> Self {
        let mut nodes = HashMap::new();
        for region in [Region::Main, Region::Dock, Region::Layer] {
            let id = region.as_str().to_owned();
            nodes.insert(
                id.clone(),
                SurfaceNode {
                    id,
                    kind: "col".into(),
                    props: Map::new(),
                    children: Vec::new(),
                    settled: false,
                },
            );
        }
        Self {
            id: msg.id,
            mode: msg.mode.unwrap_or_default(),
            title: msg.title,
            chat: msg.chat.unwrap_or(false) || msg.role.as_deref() == Some("omp.session"),
            role: msg.role,
            listen: msg.listen.unwrap_or(true),
            sendable: msg.sendable.unwrap_or(false),
            closable: msg.closable.unwrap_or(false),
            font: msg.font.unwrap_or_default(),
            anchor,
            open: true,
            keep: true,
            settled: false,
            tombstone: false,
            suspended: false,
            seq: 0,
            acked_seq: 0,
            focused: None,
            sheets: BTreeMap::new(),
            fold_start: None,
            fold_end: None,
            lens_id: None,
            nodes,
            parent: HashMap::new(),
            estimated_bytes: 256,
            settled_order: 0,
        }
    }

    /// Creates an internal settled `flow` surface backed by a Command Lens fold range.
    pub fn from_lens(
        id: String,
        lens_id: String,
        title: String,
        fold_start: u64,
        fold_end: u64,
        main_nodes: Vec<WireNode>,
    ) -> Self {
        let mut surface = Self::open(
            OpenMsg {
                id,
                mode: Some(Mode::Flow),
                title: Some(title),
                role: Some("command-lens".into()),
                listen: Some(false),
                closable: Some(false),
                adopt: None,
                font: Some(Font::Sans),
                chat: Some(false),
                sendable: Some(false),
            },
            fold_start,
        );
        surface.open = false;
        surface.keep = true;
        surface.settled = true;
        surface.seq = 1;
        surface.fold_start = Some(fold_start);
        surface.fold_end = Some(fold_end);
        surface.lens_id = Some(lens_id);
        for node in main_nodes {
            surface.insert_subtree(Region::Main.as_str(), None, node);
        }
        surface.recompute_size();
        surface
    }

    /// Clears live-only regions (`dock`, `layer`, `focused`) when a surface is
    /// closed with `keep: true` per TSP v1 spec.
    pub fn clear_live_regions(&mut self) {
        self.focused = None;
        for region in [Region::Dock.as_str(), Region::Layer.as_str()] {
            let children = self
                .nodes
                .get_mut(region)
                .map(|n| std::mem::take(&mut n.children))
                .unwrap_or_default();
            for child in children {
                self.remove_subtree(&child);
            }
        }
        self.recompute_size();
    }

    /// Returns the id of an active, editable `editor` or `input` node reporting
    /// `sendable: true` (preferring the focused node).
    pub fn sendable_editor_id(&self) -> Option<&str> {
        let is_sendable = |node: &SurfaceNode| {
            matches!(node.kind.as_str(), "editor" | "input")
                && node.props.get("sendable").and_then(Value::as_bool) == Some(true)
                && node.props.get("hidden").and_then(Value::as_bool) != Some(true)
                && node.props.get("readonly").and_then(Value::as_bool) != Some(true)
                && node.props.get("disabled").and_then(Value::as_bool) != Some(true)
        };
        if let Some(focused) = self.focused.as_deref()
            && let Some(node) = self.nodes.get(focused)
            && is_sendable(node)
        {
            return Some(node.id.as_str());
        }
        self.nodes
            .values()
            .find(|n| is_sendable(n))
            .map(|n| n.id.as_str())
    }

    pub fn nodes(&self) -> &HashMap<String, SurfaceNode> {
        &self.nodes
    }

    pub fn active_node_count(&self) -> usize {
        if self.settled || self.tombstone {
            0
        } else {
            self.nodes.len().saturating_sub(3)
        }
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len().saturating_sub(3)
    }

    pub fn estimated_bytes(&self) -> usize {
        self.estimated_bytes
    }

    pub fn recompute_size(&mut self) -> usize {
        let mut total = 128 + self.id.len() + self.title.as_deref().map_or(0, str::len);
        for (name, css) in &self.sheets {
            total += name.len() + css.len();
        }
        for node in self.nodes.values() {
            total += 64 + node.id.len() + node.kind.len();
            for (k, v) in &node.props {
                total += k.len() + estimate_json_bytes(v);
            }
            for child in &node.children {
                total += child.len();
            }
        }
        self.estimated_bytes = total;
        total
    }

    /// Evicts a settled `flow` surface to a lightweight tombstone placeholder,
    /// preserving its `id`, `anchor`, and `title`.
    pub fn convert_to_tombstone(&mut self) -> usize {
        let before = self.estimated_bytes;
        self.nodes.clear();
        self.parent.clear();
        self.sheets.clear();
        self.tombstone = true;
        self.settled = true;
        self.open = false;
        self.estimated_bytes = 64 + self.id.len() + self.title.as_deref().map_or(0, str::len);
        before.saturating_sub(self.estimated_bytes)
    }

    pub fn apply_op(
        &mut self,
        op: &Value,
        remaining_active_nodes: &mut usize,
    ) -> Result<(), String> {
        let arr = op
            .as_array()
            .ok_or_else(|| "op must be a JSON array".to_owned())?;
        let tag = arr
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| "op missing tag".to_owned())?;
        match tag {
            "add" => {
                // ["add", id, parent, before|null, node]
                if arr.len() < 5 {
                    return Err("add op requires 5 elements".into());
                }
                let parent_id = arr[2]
                    .as_str()
                    .ok_or_else(|| "add op parent must be string".to_owned())?;
                let before = arr[3].as_str();
                let node: WireNode = serde_json::from_value(arr[4].clone())
                    .map_err(|e| format!("invalid add node: {e}"))?;
                let needed = count_wire_nodes(&node);
                if needed > *remaining_active_nodes {
                    return Err("active node budget exceeded".into());
                }
                if parent_id == self.id && Region::from_id(&node.id).is_some() {
                    self.replace_region_root(node);
                    *remaining_active_nodes -= needed;
                    return Ok(());
                }
                if !self.nodes.contains_key(parent_id) {
                    return Err(format!("unknown parent node: {parent_id}"));
                }
                self.insert_subtree(parent_id, before, node);
                *remaining_active_nodes -= needed;
                Ok(())
            }
            "set" => {
                // ["set", id, props]
                if arr.len() < 3 {
                    return Err("set op requires 3 elements".into());
                }
                let id = arr[1]
                    .as_str()
                    .ok_or_else(|| "set op id must be string".to_owned())?;
                let props = arr[2]
                    .as_object()
                    .ok_or_else(|| "set op props must be object".to_owned())?;
                let node = self
                    .nodes
                    .get_mut(id)
                    .ok_or_else(|| format!("unknown node: {id}"))?;
                for (k, v) in props {
                    if v.is_null() {
                        node.props.remove(k);
                    } else {
                        node.props.insert(k.clone(), v.clone());
                    }
                }
                Ok(())
            }
            "text" => {
                // ["text", id, mode, string]
                if arr.len() < 4 {
                    return Err("text op requires 4 elements".into());
                }
                let id = arr[1]
                    .as_str()
                    .ok_or_else(|| "text op id must be string".to_owned())?;
                let mode = arr[2]
                    .as_str()
                    .ok_or_else(|| "text op mode must be string".to_owned())?;
                let text = arr[3]
                    .as_str()
                    .ok_or_else(|| "text op string must be string".to_owned())?;
                let node = self
                    .nodes
                    .get_mut(id)
                    .ok_or_else(|| format!("unknown node: {id}"))?;
                match mode {
                    "append" => {
                        let existing = node
                            .props
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let mut combined = String::with_capacity(existing.len() + text.len());
                        combined.push_str(existing);
                        combined.push_str(text);
                        node.props.insert("text".into(), Value::String(combined));
                    }
                    "replace" => {
                        node.props
                            .insert("text".into(), Value::String(text.to_owned()));
                    }
                    other => return Err(format!("unknown text mode: {other}")),
                }
                Ok(())
            }
            "splice" => {
                // ["splice", id, at, del, string] (UTF-16 units)
                if arr.len() < 5 {
                    return Err("splice op requires 5 elements".into());
                }
                let id = arr[1]
                    .as_str()
                    .ok_or_else(|| "splice op id must be string".to_owned())?;
                let at = arr[2]
                    .as_u64()
                    .ok_or_else(|| "splice op at must be integer".to_owned())?
                    as usize;
                let del = arr[3]
                    .as_u64()
                    .ok_or_else(|| "splice op del must be integer".to_owned())?
                    as usize;
                let insert = arr[4]
                    .as_str()
                    .ok_or_else(|| "splice op string must be string".to_owned())?;
                let node = self
                    .nodes
                    .get_mut(id)
                    .ok_or_else(|| format!("unknown node: {id}"))?;
                let current = node
                    .props
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let mut units: Vec<u16> = current.encode_utf16().collect();
                let start = at.min(units.len());
                let end = start.saturating_add(del).min(units.len());
                let replacement: Vec<u16> = insert.encode_utf16().collect();
                units.splice(start..end, replacement);
                let updated = String::from_utf16_lossy(&units);
                node.props.insert("text".into(), Value::String(updated));
                Ok(())
            }
            "move" => {
                // ["move", id, parent, before|null]
                if arr.len() < 4 {
                    return Err("move op requires 4 elements".into());
                }
                let id = arr[1]
                    .as_str()
                    .ok_or_else(|| "move op id must be string".to_owned())?;
                let new_parent = arr[2]
                    .as_str()
                    .ok_or_else(|| "move op parent must be string".to_owned())?;
                let before = arr[3].as_str();
                if !self.nodes.contains_key(id) || !self.nodes.contains_key(new_parent) {
                    return Err(format!("unknown node in move: {id} -> {new_parent}"));
                }
                if let Some(old_parent) = self.parent.get(id).cloned()
                    && let Some(parent_node) = self.nodes.get_mut(&old_parent)
                {
                    parent_node.children.retain(|child| child != id);
                }
                self.attach_child(new_parent, before, id.to_owned());
                self.parent.insert(id.to_owned(), new_parent.to_owned());
                Ok(())
            }
            "del" => {
                // ["del", id]
                if arr.len() < 2 {
                    return Err("del op requires 2 elements".into());
                }
                let id = arr[1]
                    .as_str()
                    .ok_or_else(|| "del op id must be string".to_owned())?;
                if Region::from_id(id).is_some() {
                    // Clearing a region root removes all its children while keeping the region root.
                    let children = self
                        .nodes
                        .get_mut(id)
                        .map(|n| std::mem::take(&mut n.children))
                        .unwrap_or_default();
                    for child in children {
                        let removed = self.remove_subtree(&child);
                        *remaining_active_nodes = remaining_active_nodes.saturating_add(removed);
                    }
                    return Ok(());
                }
                if let Some(old_parent) = self.parent.remove(id)
                    && let Some(parent_node) = self.nodes.get_mut(&old_parent)
                {
                    parent_node.children.retain(|child| child != id);
                }
                let removed = self.remove_subtree(id);
                *remaining_active_nodes = remaining_active_nodes.saturating_add(removed);
                Ok(())
            }
            "settle" => {
                if arr.len() < 2 {
                    return Err("settle op requires 2 elements".into());
                }
                let id = arr[1]
                    .as_str()
                    .ok_or_else(|| "settle op id must be string".to_owned())?;
                if let Some(node) = self.nodes.get_mut(id) {
                    node.settled = true;
                }
                Ok(())
            }
            "focus" => {
                if arr.len() < 2 {
                    return Err("focus op requires 2 elements".into());
                }
                self.focused = arr[1].as_str().map(str::to_owned);
                Ok(())
            }
            "reveal" | "scroll" => Ok(()),
            "suspend" => {
                self.suspended = true;
                Ok(())
            }
            "resume" => {
                self.suspended = false;
                Ok(())
            }
            other => Err(format!("unknown op: {other}")),
        }
    }

    fn replace_region_root(&mut self, node: WireNode) {
        let region_id = node.id.clone();
        let existing_children = self
            .nodes
            .get_mut(&region_id)
            .map(|n| std::mem::take(&mut n.children))
            .unwrap_or_default();
        for child in existing_children {
            self.remove_subtree(&child);
        }
        let children = node.c;
        self.nodes.insert(
            region_id.clone(),
            SurfaceNode {
                id: region_id.clone(),
                kind: node.k,
                props: node.p,
                children: Vec::new(),
                settled: false,
            },
        );
        for child in children {
            self.insert_subtree(&region_id, None, child);
        }
    }

    fn insert_subtree(&mut self, parent_id: &str, before: Option<&str>, node: WireNode) {
        let id = node.id.clone();
        if self.nodes.contains_key(&id) {
            if let Some(old_parent) = self.parent.remove(&id)
                && let Some(p) = self.nodes.get_mut(&old_parent)
            {
                p.children.retain(|c| c != &id);
            }
            self.remove_subtree(&id);
        }
        let mut child_ids = Vec::with_capacity(node.c.len());
        let children = node.c;
        self.nodes.insert(
            id.clone(),
            SurfaceNode {
                id: id.clone(),
                kind: node.k,
                props: node.p,
                children: Vec::new(),
                settled: false,
            },
        );
        self.parent.insert(id.clone(), parent_id.to_owned());
        self.attach_child(parent_id, before, id.clone());
        for child in children {
            child_ids.push(child.id.clone());
            self.insert_subtree(&id, None, child);
        }
    }

    fn attach_child(&mut self, parent_id: &str, before: Option<&str>, child_id: String) {
        if let Some(parent_node) = self.nodes.get_mut(parent_id) {
            if let Some(before_id) = before
                && let Some(pos) = parent_node.children.iter().position(|c| c == before_id)
            {
                parent_node.children.insert(pos, child_id);
                return;
            }
            parent_node.children.push(child_id);
        }
    }

    fn remove_subtree(&mut self, id: &str) -> usize {
        let Some(node) = self.nodes.remove(id) else {
            return 0;
        };
        self.parent.remove(id);
        let mut count = 1;
        for child in node.children {
            count += self.remove_subtree(&child);
        }
        count
    }

    pub fn snapshot(&self) -> SurfaceSnapshot {
        SurfaceSnapshot {
            id: self.id.clone(),
            mode: self.mode,
            title: self.title.clone(),
            role: self.role.clone(),
            listen: self.listen,
            sendable: self.sendable || self.sendable_editor_id().is_some(),
            chat: self.chat,
            font: self.font,
            anchor: self.anchor,
            open: self.open,
            settled: self.settled,
            tombstone: self.tombstone,
            suspended: self.suspended,
            seq: self.seq,
            focused: self.focused.clone(),
            main: self.export_region(Region::Main),
            dock: self.export_region(Region::Dock),
            layer: self.export_region(Region::Layer),
            fold_start: self.fold_start,
            fold_end: self.fold_end,
            lens_id: self.lens_id.clone(),
        }
    }

    fn export_region(&self, region: Region) -> Vec<WireNode> {
        let Some(root) = self.nodes.get(region.as_str()) else {
            return Vec::new();
        };
        root.children
            .iter()
            .filter_map(|id| self.export_node(id))
            .collect()
    }

    fn export_node(&self, id: &str) -> Option<WireNode> {
        let node = self.nodes.get(id)?;
        Some(WireNode {
            id: node.id.clone(),
            k: node.kind.clone(),
            p: node.props.clone(),
            c: node
                .children
                .iter()
                .filter_map(|child| self.export_node(child))
                .collect(),
        })
    }
}

fn count_wire_nodes(node: &WireNode) -> usize {
    1 + node.c.iter().map(count_wire_nodes).sum::<usize>()
}

fn estimate_json_bytes(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) => 8,
        Value::Number(_) => 16,
        Value::String(s) => 24 + s.len(),
        Value::Array(arr) => 24 + arr.iter().map(estimate_json_bytes).sum::<usize>(),
        Value::Object(map) => {
            32 + map
                .iter()
                .map(|(k, v)| k.len() + estimate_json_bytes(v))
                .sum::<usize>()
        }
    }
}
