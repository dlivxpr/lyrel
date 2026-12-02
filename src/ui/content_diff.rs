//! 内容感知 Diff 的桌面侧取数、身份与状态。
//!
//! 结构匹配器本身在 `lyrel-content-diff`（GUI-free，仅桌面生产依赖）。
//! 本模块负责它需要的另一半：按 [`DiffSource`] 解析被查看文件的两个版本，
//! 经所属 `Host` 读取有界字节，在后台线程完成解析与匹配，并保证异步结果
//! 只在来源、修订、Host 连接与代次都仍然匹配时落地。
//!
//! 与 `diff_probe` 的分工一致：`LyrelApp` 持有 [`ContentFetchTracker`] 并
//! 负责 registry 查找与 spawn，这里持有纯粹的请求/落地判定与数据模型。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::prelude::*;
use lyrel_content_diff::ContentError;
use lyrel_content_diff::non_text::{ContentDiff, ContentNotice, compare_non_text_owned};
use lyrel_content_diff::picture::MAX_PICTURE_BYTES;
use lyrel_content_diff::svg::{SourceDiff, SvgVisualFailure, compare_source};
use lyrel_ui_base::host_ops::{HostId, SharedHost};
use lyrel_ui_base::i18n::L10nKey;

use crate::ui::diff_code::CodeDiff;
use crate::ui::diff_container::{ContainerInspection, ContainerPresentation};
use crate::ui::diff_picture::{AnimationPresentation, PictureInspection, PicturePresentation};
use crate::ui::scm::diff::{DiffSource, FileDiff, FileStatus};

/// A snapshot can mark valid PDF or SVG as text. Use supported suffixes
/// alongside Git's binary flag for initial collapse and read admission only.
pub(super) fn non_text_hint(file: &FileDiff) -> bool {
    fn asset_path(path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        let Some((stem, extension)) = name.rsplit_once('.') else {
            return false;
        };
        [
            "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "svg", "pdf", "zip",
            "jar", "epub", "docx", "xlsx", "pptx", "tar", "tgz", "ttf", "otf", "woff", "woff2",
        ]
        .iter()
        .any(|suffix| extension.eq_ignore_ascii_case(suffix))
            || (extension.eq_ignore_ascii_case("gz")
                && stem
                    .rsplit_once('.')
                    .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("tar")))
    }

    file.binary || asset_path(&file.path) || file.old_path.as_deref().is_some_and(asset_path)
}

/// One version of the file on the owning Host.
///
/// A side that does not exist — an added, deleted, or initial-commit side —
/// needs no variant of its own: git-addressed sides that fail to resolve read
/// as empty bytes, which is exactly how git itself defines them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VersionSpec {
    /// The index entry (`git show :path`).
    Index,
    /// A named revision (`git show rev:path`).
    Rev(String),
    /// The merge base of a three-dot range, resolved on the Host.
    MergeBase { base: String, head: String },
    /// The working tree (`Host::read_file`).
    Worktree,
}

/// Which two versions the viewed file's comparison reads, and under which
/// paths (a rename reads two different paths).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FetchPlan {
    pub(crate) old_path: String,
    pub(crate) new_path: String,
    pub(crate) old: VersionSpec,
    pub(crate) new: VersionSpec,
    /// Request-sizing hint only. Format selection always examines bytes.
    pub(crate) allow_non_text_budget: bool,
}

/// The sides a source compares for one file. `None` means the comparison has
/// no readable versions at all (a supplied patch), which the view explains.
///
/// The unstaged comparison is index → working tree, staged is HEAD → index,
/// combined is HEAD → working tree. A commit compares its first parent to the
/// commit; a three-dot range compares the merge base to its target.
pub(crate) fn plan_for(source: &DiffSource, old_path: &str, new_path: &str) -> Option<FetchPlan> {
    let (old, new) = match source {
        DiffSource::Worktree => (VersionSpec::Index, VersionSpec::Worktree),
        DiffSource::Staged => (VersionSpec::Rev("HEAD".into()), VersionSpec::Index),
        DiffSource::Head => (VersionSpec::Rev("HEAD".into()), VersionSpec::Worktree),
        DiffSource::Commit { rev, .. } => (
            VersionSpec::Rev(format!("{rev}^")),
            VersionSpec::Rev(rev.clone()),
        ),
        DiffSource::Range { base, head } => (
            VersionSpec::MergeBase {
                base: base.clone(),
                head: head.clone(),
            },
            VersionSpec::Rev(head.clone()),
        ),
        DiffSource::Patch { .. } => return None,
    };
    Some(FetchPlan {
        old_path: old_path.to_string(),
        new_path: new_path.to_string(),
        old,
        new,
        allow_non_text_budget: false,
    })
}

/// Why the content-aware view could not be produced. The view renders the
/// matching explanation and the ordinary line diff; the configured mode is
/// left alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ContentFailure {
    /// A supplied patch has no readable versions to compare.
    PatchOnly,
    /// No grammar for this file type in this build.
    Unsupported,
    /// One side looks binary.
    Binary,
    /// A byte, line, or item budget was exceeded.
    OverBudget,
    TextByteLimit,
    BinaryByteLimit,
    PictureSafetyLimit,
    PictureCacheLimit,
    PictureDecodeFailed,
    PictureIncompatible,
    Notice(ContentNotice),
    /// The Host could not supply the bytes.
    ReadFailed,
    /// The remote Host's server cannot send revision-addressed versions, so
    /// the bounded read has no route. This is a capability gap, not a read
    /// failure: the server needs updating.
    RemoteUnsupported,
    /// The file belongs to an unmanaged pane-scoped SSH/SFTP session rather
    /// than a Managed Remote Workspace (`lyrel-server`).
    RequiresManagedRemote,
}

impl ContentFailure {
    pub(crate) fn message(self) -> L10nKey {
        match self {
            ContentFailure::PatchOnly => L10nKey::DiffContentPatchOnly,
            ContentFailure::Unsupported => L10nKey::DiffContentUnsupported,
            ContentFailure::OverBudget => L10nKey::DiffContentOverBudget,
            ContentFailure::Binary => L10nKey::DiffContentUnknownBinary,
            ContentFailure::TextByteLimit => L10nKey::DiffContentTextBytes,
            ContentFailure::BinaryByteLimit => L10nKey::DiffPictureByteLimit,
            ContentFailure::PictureSafetyLimit => L10nKey::DiffPictureSafetyLimit,
            ContentFailure::PictureCacheLimit => L10nKey::DiffPictureCacheLimit,
            ContentFailure::PictureDecodeFailed => L10nKey::DiffPictureDecodeFailed,
            ContentFailure::PictureIncompatible => L10nKey::DiffPictureIncompatible,
            ContentFailure::ReadFailed => L10nKey::DiffContentReadFailed,
            ContentFailure::RemoteUnsupported => L10nKey::DiffContentRemoteUnsupported,
            ContentFailure::RequiresManagedRemote => L10nKey::DiffContentRequiresManagedRemote,
            ContentFailure::Notice(notice) => crate::ui::diff_container::notice_key(
                notice,
                lyrel_content_diff::non_text::ContainerKind::Members,
            ),
        }
    }
}

/// A decoded comparison, ready to present.
pub(crate) struct ContentFile {
    pub(super) code: CodeDiff,
    pub(super) status: FileStatus,
}

pub(super) enum ContentResult {
    Code(ContentFile),
    Svg(ContentFile, Result<PicturePresentation, SvgVisualFailure>),
    Picture(PicturePresentation),
    Animation(Arc<AnimationPresentation>),
    Container(ContainerPresentation),
}

/// A landed comparison, shared across every overlay showing the same
/// source. Only the immutable presentations are shared; each overlay
/// instantiates its own inspection entities, so mode, frame, selection and
/// scroll stay per tab.
pub(super) enum LandedContent {
    Code(Arc<ContentFile>),
    Svg(Arc<ContentFile>, Result<Arc<PicturePresentation>, L10nKey>),
    Picture(Arc<PicturePresentation>),
    Animation(Arc<AnimationPresentation>),
    Container(Arc<ContainerPresentation>),
    Failed(ContentFailure),
}

impl LandedContent {
    pub(super) fn from_result(result: Result<ContentResult, ContentFailure>) -> Self {
        match result {
            Ok(ContentResult::Code(file)) => Self::Code(Arc::new(file)),
            Ok(ContentResult::Svg(code, visual)) => Self::Svg(
                Arc::new(code),
                visual
                    .map(Arc::new)
                    .map_err(crate::ui::diff_overlay::svg_failure_key),
            ),
            Ok(ContentResult::Picture(picture)) => Self::Picture(Arc::new(picture)),
            Ok(ContentResult::Animation(animation)) => Self::Animation(animation),
            Ok(ContentResult::Container(container)) => Self::Container(Arc::new(container)),
            Err(reason) => Self::Failed(reason),
        }
    }

    /// The bytes the aggregate preview budget accounts for this landing.
    pub(super) fn preview_bytes(&self) -> Option<usize> {
        match self {
            Self::Picture(picture) => Some(picture.bytes()),
            Self::Animation(animation) => Some(animation.bytes()),
            Self::Container(container) => Some(container.bytes()),
            Self::Svg(_, Ok(picture)) => Some(picture.bytes()),
            _ => None,
        }
    }

    /// One overlay's own inspection state over the shared presentation.
    pub(super) fn instantiate<T>(&self, cx: &mut gpui_kit::Context<T>) -> ContentState {
        match self {
            Self::Code(file) => ContentState::Ready(file.clone()),
            Self::Svg(code, visual) => ContentState::Svg {
                code: code.clone(),
                visual: visual
                    .clone()
                    .map(|picture| cx.new(|_| PictureInspection::new(picture))),
                show_visual: false,
            },
            Self::Picture(picture) => {
                ContentState::Picture(cx.new(|_| PictureInspection::new(picture.clone())))
            }
            Self::Animation(animation) => {
                ContentState::Picture(cx.new(|_| PictureInspection::animated(animation.clone())))
            }
            Self::Container(container) => ContentState::Container(
                cx.new(|cx| ContainerInspection::with_presentation(container.clone(), cx)),
            ),
            Self::Failed(reason) => ContentState::Failed(*reason),
        }
    }
}

/// The content-aware state of one file in one overlay.
#[derive(Clone)]
pub(crate) enum ContentState {
    Loading,
    Ready(Arc<ContentFile>),
    Picture(gpui_kit::Entity<PictureInspection>),
    Container(gpui_kit::Entity<ContainerInspection>),
    Svg {
        code: Arc<ContentFile>,
        visual: Result<gpui_kit::Entity<PictureInspection>, L10nKey>,
        show_visual: bool,
    },
    Failed(ContentFailure),
}

impl ContentState {
    pub(super) fn code(&self) -> Option<&Arc<ContentFile>> {
        match self {
            Self::Ready(code) | Self::Svg { code, .. } => Some(code),
            _ => None,
        }
    }

    pub(super) fn active_code(&self) -> Option<&Arc<ContentFile>> {
        if matches!(
            self,
            Self::Svg {
                show_visual: true,
                ..
            }
        ) {
            return None;
        }
        self.code()
    }

    pub(super) fn picture(&self) -> Option<&gpui_kit::Entity<PictureInspection>> {
        match self {
            Self::Picture(picture)
            | Self::Svg {
                visual: Ok(picture),
                ..
            } => Some(picture),
            _ => None,
        }
    }
}

impl PartialEq for ContentState {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ContentState::Loading, ContentState::Loading) => true,
            (ContentState::Ready(a), ContentState::Ready(b)) => Arc::ptr_eq(a, b),
            (ContentState::Picture(a), ContentState::Picture(b)) => a == b,
            (ContentState::Container(a), ContentState::Container(b)) => a == b,
            (ContentState::Failed(a), ContentState::Failed(b)) => a == b,
            (
                Self::Svg {
                    code: a,
                    visual: av,
                    show_visual: am,
                },
                Self::Svg {
                    code: b,
                    visual: bv,
                    show_visual: bm,
                },
            ) => Arc::ptr_eq(a, b) && av == bv && am == bm,
            _ => false,
        }
    }
}

impl ContentState {
    pub(super) fn preview_bytes(&self, cx: &gpui_kit::App) -> Option<usize> {
        match self {
            Self::Picture(inspection)
            | Self::Svg {
                visual: Ok(inspection),
                ..
            } => Some(inspection.read(cx).bytes()),
            Self::Container(inspection) => Some(inspection.read(cx).bytes()),
            _ => None,
        }
    }
}

/// The structured identity of one content fetch.
///
/// The epoch is the overlay's snapshot generation: a new snapshot invalidates
/// the bytes a fetch was reading, and a landing from the old generation must
/// not install over it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ContentFetchKey {
    pub(crate) host: HostId,
    pub(crate) cwd: PathBuf,
    pub(crate) source: DiffSource,
    pub(crate) path: String,
    pub(crate) epoch: u64,
}

/// What [`ContentFetchTracker::request`] decided.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ContentRequest {
    Spawn,
    /// The same host instance already has this exact read in flight.
    Coalesce,
}

/// What [`ContentFetchTracker::complete`] decided about one landing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ContentCompletion {
    Deliver,
    /// The key's in-flight entry belongs to a newer host's read, or is gone.
    Superseded,
    /// The reading host retired while the read was out.
    Retired,
}

/// Which content reads are out, and on which `SharedHost` instance.
///
/// The same `Arc::ptr_eq` discipline as [`DiffProbeTracker`](crate::ui::diff_probe::DiffProbeTracker):
/// a reconnect hands the same `HostId` to a new host while an old read may
/// still be out, and only instance identity separates "already reading" from
/// "a new connection that must read now, and a late landing it must never
/// overwrite".
#[derive(Default)]
pub(crate) struct ContentFetchTracker {
    inflight: HashMap<ContentFetchKey, SharedHost>,
    /// Keys invalidated while their read was out. Cleared when the follow-up
    /// read spawns.
    restale: HashSet<ContentFetchKey>,
}

impl ContentFetchTracker {
    pub(crate) fn request(&mut self, host: &SharedHost, key: &ContentFetchKey) -> ContentRequest {
        match self.inflight.get(key) {
            Some(active) if Arc::ptr_eq(active, host) => {
                self.restale.insert(key.clone());
                ContentRequest::Coalesce
            }
            Some(_) => {
                self.inflight.insert(key.clone(), Arc::clone(host));
                self.restale.remove(key);
                ContentRequest::Spawn
            }
            None => {
                self.inflight.insert(key.clone(), Arc::clone(host));
                ContentRequest::Spawn
            }
        }
    }

    /// `live` is the registry's current instance for the key's host id.
    pub(crate) fn complete(
        &mut self,
        key: &ContentFetchKey,
        probe: &SharedHost,
        live: Option<&SharedHost>,
    ) -> ContentCompletion {
        if !self
            .inflight
            .get(key)
            .is_some_and(|active| Arc::ptr_eq(active, probe))
        {
            return ContentCompletion::Superseded;
        }
        self.inflight.remove(key);
        let Some(current) = live.filter(|current| Arc::ptr_eq(current, probe)) else {
            self.restale.remove(key);
            return ContentCompletion::Retired;
        };
        let _ = current;
        self.restale.remove(key);
        ContentCompletion::Deliver
    }

    #[cfg(test)]
    pub(crate) fn inflight(&self) -> usize {
        self.inflight.len()
    }
}

/// Read one side's bytes on the Host. A git-addressed side that does not
/// exist — an added, deleted, or initial-commit side — reads as empty bytes,
/// exactly how git itself defines it; a repository-level failure is an
/// error, never an empty side. The working-tree side follows the same rule
/// for a deletion (`git diff` lists the file, but the path is gone), while
/// any other working-tree read failure is a real error.
fn read_side(
    host: &dyn lyrel_core::host::Host,
    root: &Path,
    path: &str,
    spec: &VersionSpec,
    budget: ReadBudget,
) -> Result<Vec<u8>, ContentFailure> {
    match spec {
        // The path is on the Host, whose separator need not be this
        // process's: a Linux checkout read from a Windows desktop is still
        // `/home/me/repo`. `Path::join` would spell it with `\\` before the
        // wire ever saw it.
        VersionSpec::Worktree => {
            match host.read_file(&host.join(root, path), budget.bytes() as u64) {
                Ok(bytes) => Ok(bytes),
                // A deleted file's new side is empty, exactly as git defines a
                // deletion; the snapshot still lists it so the block can show
                // what left the tree.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(error) => Err(budget.failure(error.kind(), host.is_machine_host())),
            }
        }
        VersionSpec::Index => read_git_side(host, root, &format!(":{path}"), budget),
        VersionSpec::Rev(rev) => read_git_side(host, root, &format!("{rev}:{path}"), budget),
        VersionSpec::MergeBase { base, head } => {
            let out = host
                .git(root, &["merge-base", base, head])
                .map_err(|_| ContentFailure::ReadFailed)?;
            if !out.success() {
                return Err(ContentFailure::ReadFailed);
            }
            let merge_base = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if merge_base.is_empty() {
                return Err(ContentFailure::ReadFailed);
            }
            read_git_side(host, root, &format!("{merge_base}:{path}"), budget)
        }
    }
}

/// One revision-addressed side, bounded on the owning Host. `Ok(None)` means
/// the side does not exist in that revision, which Git defines as empty.
fn read_git_side(
    host: &dyn lyrel_core::host::Host,
    root: &Path,
    spec: &str,
    budget: ReadBudget,
) -> Result<Vec<u8>, ContentFailure> {
    match host.git_blob(root, spec, budget.bytes() as u64) {
        Ok(Some(bytes)) => Ok(bytes),
        Ok(None) => Ok(Vec::new()),
        Err(error) => Err(budget.failure(error.kind(), host.is_machine_host())),
    }
}

/// Read one side, upgrading the budget when the bytes outrank the hint.
///
/// The initial budget comes from Git's binary flag and the extension, but
/// magic bytes decide the comparison (#474): a `.gitattributes`-forced text
/// file or a misnamed picture over 2 MiB must not die as `TextByteLimit`
/// before detection. The Host contract has no prefix read (an over-budget
/// read returns no bytes), so the upgrade is a second, larger read whose
/// bytes are kept only when they really route non-text; a side over the
/// non-text budget still reports the text limit it was asked about.
fn read_side_adaptive(
    host: &dyn lyrel_core::host::Host,
    root: &Path,
    path: &str,
    spec: &VersionSpec,
    budget: ReadBudget,
) -> Result<Vec<u8>, ContentFailure> {
    match read_side(host, root, path, spec, budget) {
        Err(ContentFailure::TextByteLimit) => {
            let bytes =
                read_side(host, root, path, spec, ReadBudget::NonText).map_err(|failure| {
                    match failure {
                        ContentFailure::BinaryByteLimit => ContentFailure::TextByteLimit,
                        other => other,
                    }
                })?;
            if lyrel_content_diff::non_text::routes_non_text(&bytes) {
                Ok(bytes)
            } else {
                Err(ContentFailure::TextByteLimit)
            }
        }
        result => result,
    }
}

pub(super) use lyrel_content_diff::MAX_FILE_BYTES as TEXT_BYTES;

#[derive(Clone, Copy)]
enum ReadBudget {
    Text,
    NonText,
}

impl ReadBudget {
    fn bytes(self) -> usize {
        match self {
            Self::Text => TEXT_BYTES,
            Self::NonText => MAX_PICTURE_BYTES,
        }
    }

    fn failure(self, error: std::io::ErrorKind, is_machine_host: bool) -> ContentFailure {
        match error {
            std::io::ErrorKind::Unsupported => {
                if is_machine_host {
                    ContentFailure::RemoteUnsupported
                } else {
                    ContentFailure::RequiresManagedRemote
                }
            }
            std::io::ErrorKind::FileTooLarge => match self {
                Self::Text => ContentFailure::TextByteLimit,
                Self::NonText => ContentFailure::BinaryByteLimit,
            },
            _ => ContentFailure::ReadFailed,
        }
    }
}

/// Heavy decodes are the only fetches whose memory outruns the read budget:
/// a ≤16 MiB input can become a ~192 MiB presentation, while the aggregate
/// preview check runs only when a result lands. One permit serializes those
/// decodes process-wide, bounding in-flight heavy work to one presentation
/// plus its raw sides (~224 MiB) no matter how many Host threads run
/// fetches. The gate is taken once per fetch at this UI boundary and never
/// inside the engine, so nested archive/PDF/SVG decodes within one fetch
/// cannot self-deadlock.
static NON_TEXT_DECODE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn decode_gate() -> std::sync::MutexGuard<'static, ()> {
    NON_TEXT_DECODE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The SVG rasterizer runs inside `compare_source`, past the non-text
/// dispatch, so its decode joins the same gate when a side can be SVG.
fn may_rasterize_svg(plan: &FetchPlan, old: &[u8], new: &[u8]) -> bool {
    fn looks_svg(bytes: &[u8]) -> bool {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let start = bytes
            .iter()
            .position(|byte| !byte.is_ascii_whitespace())
            .unwrap_or(bytes.len());
        let head = &bytes[start..bytes.len().min(start + 512)];
        head.starts_with(b"<") && head.windows(4).any(|window| window == b"<svg")
    }
    plan.allow_non_text_budget || looks_svg(old) || looks_svg(new)
}

/// Fetch, decode, parse and match one file. Runs on the Host executor.
pub(super) fn fetch_content(
    host: &dyn lyrel_core::host::Host,
    root: &Path,
    plan: &FetchPlan,
    status: FileStatus,
) -> Result<ContentResult, ContentFailure> {
    let budget = if plan.allow_non_text_budget {
        ReadBudget::NonText
    } else {
        ReadBudget::Text
    };
    let mut old_bytes = read_side_adaptive(host, root, &plan.old_path, &plan.old, budget)?;
    let mut new_bytes = read_side_adaptive(host, root, &plan.new_path, &plan.new, budget)?;
    let content = {
        let _gate = decode_gate();
        compare_non_text_owned(&mut old_bytes, &mut new_bytes)
    };
    if let Some(content) = content {
        return match content {
            ContentDiff::Picture(picture) => {
                Ok(ContentResult::Picture(PicturePresentation::new(*picture)))
            }
            ContentDiff::Animation(animation) => Ok(ContentResult::Animation(Arc::new(
                AnimationPresentation::new(*animation),
            ))),
            ContentDiff::Container(container) => Ok(ContentResult::Container(
                ContainerPresentation::new(*container),
            )),
            ContentDiff::Notice(reason) => Err(match reason {
                ContentNotice::UnknownBinary => ContentFailure::Binary,
                ContentNotice::OverBudget => ContentFailure::PictureSafetyLimit,
                ContentNotice::DecodeFailed => ContentFailure::PictureDecodeFailed,
                ContentNotice::IncompatibleSides => ContentFailure::PictureIncompatible,
                notice => ContentFailure::Notice(notice),
            }),
            ContentDiff::Code(_) | ContentDiff::Binary(_) => {
                unreachable!("non-text dispatch does not return standalone member content")
            }
        };
    }
    if old_bytes.len() > TEXT_BYTES || new_bytes.len() > TEXT_BYTES {
        return Err(ContentFailure::TextByteLimit);
    }
    let source = {
        let _gate = may_rasterize_svg(plan, &old_bytes, &new_bytes).then(decode_gate);
        compare_source(&plan.old_path, &plan.new_path, old_bytes, new_bytes)
    }
    .map_err(|error| match error {
        ContentError::Unsupported => ContentFailure::Unsupported,
        ContentError::Binary => ContentFailure::Binary,
        ContentError::OverBudget(_) => ContentFailure::OverBudget,
    })?;
    let file = |code| ContentFile {
        code: CodeDiff::from_decoded(code),
        status,
    };
    Ok(match source {
        SourceDiff::Code(code) => ContentResult::Code(file(code)),
        SourceDiff::Svg(svg) => {
            let (code, visual) = svg.into_parts();
            ContentResult::Svg(file(code), visual.map(PicturePresentation::new))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source_plan(source: DiffSource) -> Option<FetchPlan> {
        plan_for(&source, "old.rs", "new.rs")
    }

    #[test]
    fn each_source_reads_the_versions_git_defines() {
        let plan = source_plan(DiffSource::Worktree).unwrap();
        assert_eq!(plan.old, VersionSpec::Index);
        assert_eq!(plan.new, VersionSpec::Worktree);

        let plan = source_plan(DiffSource::Staged).unwrap();
        assert_eq!(plan.old, VersionSpec::Rev("HEAD".into()));
        assert_eq!(plan.new, VersionSpec::Index);

        let plan = source_plan(DiffSource::Head).unwrap();
        assert_eq!(plan.old, VersionSpec::Rev("HEAD".into()));
        assert_eq!(plan.new, VersionSpec::Worktree);

        let plan = source_plan(DiffSource::commit("abc")).unwrap();
        assert_eq!(plan.old, VersionSpec::Rev("abc^".into()));
        assert_eq!(plan.new, VersionSpec::Rev("abc".into()));

        let plan = source_plan(DiffSource::Range {
            base: "main".into(),
            head: "feature".into(),
        })
        .unwrap();
        assert_eq!(
            plan.old,
            VersionSpec::MergeBase {
                base: "main".into(),
                head: "feature".into()
            }
        );
        assert_eq!(plan.new, VersionSpec::Rev("feature".into()));

        assert!(
            source_plan(DiffSource::Patch {
                id: "o/r#1".into(),
                label: None
            })
            .is_none()
        );
    }

    #[test]
    fn renames_read_the_two_real_paths() {
        let plan = plan_for(&DiffSource::Worktree, "old/name.rs", "new/name.rs").unwrap();
        assert_eq!(plan.old_path, "old/name.rs");
        assert_eq!(plan.new_path, "new/name.rs");
    }

    #[test]
    fn a_landing_from_a_retired_instance_is_rejected() {
        let mut tracker = ContentFetchTracker::default();
        let retired = lyrel_core::host::local::new();
        let live = lyrel_core::host::local::new();
        assert_eq!(retired.id(), live.id());
        assert!(!Arc::ptr_eq(&retired, &live));
        let key = ContentFetchKey {
            host: retired.id(),
            cwd: PathBuf::from("/repo"),
            source: DiffSource::Worktree,
            path: "a.rs".into(),
            epoch: 3,
        };
        assert_eq!(tracker.request(&retired, &key), ContentRequest::Spawn);
        assert_eq!(tracker.request(&retired, &key), ContentRequest::Coalesce);
        // A reconnect's request supersedes the retired read.
        assert_eq!(tracker.request(&live, &key), ContentRequest::Spawn);
        assert_eq!(
            tracker.complete(&key, &retired, Some(&live)),
            ContentCompletion::Superseded
        );
        assert_eq!(
            tracker.complete(&key, &live, Some(&live)),
            ContentCompletion::Deliver
        );
        assert_eq!(tracker.inflight(), 0);
    }

    #[test]
    fn a_landing_after_the_host_left_is_retired() {
        let mut tracker = ContentFetchTracker::default();
        let host = lyrel_core::host::local::shared();
        let key = ContentFetchKey {
            host: host.id(),
            cwd: PathBuf::from("/repo"),
            source: DiffSource::Head,
            path: "a.rs".into(),
            epoch: 0,
        };
        assert_eq!(tracker.request(&host, &key), ContentRequest::Spawn);
        assert_eq!(
            tracker.complete(&key, &host, None),
            ContentCompletion::Retired
        );
        assert_eq!(tracker.inflight(), 0);
    }

    #[test]
    fn the_epoch_is_part_of_the_read_identity() {
        let a = ContentFetchKey {
            host: HostId::LOCAL,
            cwd: PathBuf::from("/repo"),
            source: DiffSource::Worktree,
            path: "a.rs".into(),
            epoch: 1,
        };
        let b = ContentFetchKey {
            epoch: 2,
            ..a.clone()
        };
        assert_ne!(a, b, "a new snapshot invalidates the bytes being read");
        let c = ContentFetchKey {
            path: "b.rs".into(),
            ..a.clone()
        };
        assert_ne!(a, c);
        let d = ContentFetchKey {
            source: DiffSource::Staged,
            ..a.clone()
        };
        assert_ne!(a, d);
        // Two commits are two revisions however much they share; a result
        // for one can never fill the other.
        let first = ContentFetchKey {
            source: DiffSource::commit("aaaa"),
            ..a.clone()
        };
        let second = ContentFetchKey {
            source: DiffSource::commit("bbbb"),
            ..a
        };
        assert_ne!(first, second);
    }

    #[test]
    fn a_failed_version_read_keeps_the_reason_it_found() {
        assert_eq!(
            ReadBudget::Text.failure(std::io::ErrorKind::Unsupported, true),
            ContentFailure::RemoteUnsupported,
            "a capability gap on a managed remote host is not an ordinary read failure"
        );
        assert_eq!(
            ReadBudget::Text.failure(std::io::ErrorKind::Unsupported, false),
            ContentFailure::RequiresManagedRemote,
            "an unmanaged SSH/SFTP session explains that a Managed Remote Workspace is required"
        );
        assert_eq!(
            ReadBudget::Text.failure(std::io::ErrorKind::FileTooLarge, true),
            ContentFailure::TextByteLimit
        );
        assert_eq!(
            ReadBudget::NonText.failure(std::io::ErrorKind::ConnectionReset, true),
            ContentFailure::ReadFailed
        );
    }

    #[test]
    fn the_svg_sniff_covers_hints_roots_and_plain_text() {
        let plan = |allow_non_text_budget| FetchPlan {
            old_path: "a".into(),
            new_path: "b".into(),
            old: VersionSpec::Worktree,
            new: VersionSpec::Worktree,
            allow_non_text_budget,
        };
        assert!(may_rasterize_svg(&plan(true), b"text", b"text"));
        assert!(may_rasterize_svg(
            &plan(false),
            b"",
            b"  <svg viewBox='0 0 1 1'/>"
        ));
        assert!(may_rasterize_svg(
            &plan(false),
            b"\xef\xbb\xbf<svg></svg>",
            b""
        ));
        assert!(!may_rasterize_svg(
            &plan(false),
            b"fn main() {}",
            b"let svg = 1;"
        ));
        assert!(!may_rasterize_svg(
            &plan(false),
            b"<html><body/></html>",
            b""
        ));
    }

    #[test]
    fn failure_messages_name_their_reason() {
        assert_eq!(
            ContentFailure::PatchOnly.message(),
            L10nKey::DiffContentPatchOnly
        );
        assert_eq!(
            ContentFailure::Unsupported.message(),
            L10nKey::DiffContentUnsupported
        );
        assert_eq!(
            ContentFailure::OverBudget.message(),
            L10nKey::DiffContentOverBudget
        );
        assert_eq!(
            ContentFailure::RemoteUnsupported.message(),
            L10nKey::DiffContentRemoteUnsupported
        );
        assert_eq!(
            ContentFailure::Binary.message(),
            L10nKey::DiffContentUnknownBinary
        );
        assert_eq!(
            ContentFailure::ReadFailed.message(),
            L10nKey::DiffContentReadFailed
        );
    }
}
