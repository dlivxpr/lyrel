//! The payload a remote file-tree row drags with it — a path on that remote,
//! which nothing on this machine can open. Defined here, between the tree and
//! the terminal, so neither side imports the other; the drop itself is still
//! handled by the terminal's clipboard/presentation code, which turns it into
//! a paste of the paths.

use std::path::PathBuf;

use gpui_kit::{App, ClipboardEntry, ClipboardItem, ExternalPaths, Global};

use crate::host_ops::{HostId, SharedHost};
use crate::host_registry::HostRegistry;

/// Metadata prefix carried by clipboard entries written by [`FileClipboard`]
/// when native `ExternalPaths` cannot be used (remote paths or Windows).
pub const FILE_COPY_METADATA_PREFIX: &str = "lyrel-file-copy:";

/// A row dragged out of a remote Files tree. Carries the originating host and
/// entry kind so drop targets (File Tree, left sidebar, terminal) can copy
/// from the right host or pin remote folders without probing the local FS.
#[derive(Clone)]
pub struct RemotePathDrag {
    pub host: HostId,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// The clipboard owns the source connection, not the currently focused tab.
/// Matching the actual clipboard item retires this payload after external copy.
pub struct FileClipboard {
    item: ClipboardItem,
    source: SharedHost,
    paths: Vec<PathBuf>,
}

impl Global for FileClipboard {}

impl FileClipboard {
    pub fn write(source: SharedHost, paths: Vec<PathBuf>, cx: &mut App) {
        let item = if source.id().is_local() && !cfg!(windows) {
            ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                    paths.clone().into(),
                ))],
            }
        } else {
            // GPUI's Windows writer drops ExternalPaths. Use its supported
            // metadata-bearing string there, retaining the exact source Host.
            // Remote paths must never become local ExternalPaths either.
            ClipboardItem::new_string_with_metadata(
                paths
                    .iter()
                    .map(|path| path.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n"),
                format!("{FILE_COPY_METADATA_PREFIX}{}", uuid::Uuid::new_v4()),
            )
        };
        cx.set_global(Self {
            item: item.clone(),
            source,
            paths,
        });
        cx.write_to_clipboard(item);
    }

    pub fn read(cx: &App) -> Option<(SharedHost, Vec<PathBuf>)> {
        let item = cx.read_from_clipboard()?;
        Self::read_item(&item, cx)
    }

    pub fn read_item(item: &ClipboardItem, cx: &App) -> Option<(SharedHost, Vec<PathBuf>)> {
        if let Some(payload) = cx.try_global::<Self>()
            && *item == payload.item
        {
            return Some((payload.source.clone(), payload.paths.clone()));
        }
        let paths: Vec<_> = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
                _ => None,
            })
            .flatten()
            .cloned()
            .collect();
        if paths.is_empty() {
            return None;
        }
        Some((HostRegistry::lookup(cx, HostId::LOCAL)?, paths))
    }
}
