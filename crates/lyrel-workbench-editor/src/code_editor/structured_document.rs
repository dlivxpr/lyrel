//! 共享结构化文档编排：一份共享 [`EditorState`] 代码编辑缓冲，加上按 revision
//! 派生的无损结构投影。
//!
//! JSON／JSONC／JSONL、TOML、YAML 与 XML 的文档侧只有三件事是真共享的：
//! 订阅共享 [`EditorState`]、把解析放到 UI 线程外单飞执行、只安装与当前
//! revision／generation 匹配的结果。格式自己的解析与投影模型由
//! [`StructuredDocumentFormat`] 提供；这里不持有任何格式的节点语义，也不
//! 复制第二份可变内容。
//!
//! 解析输入有界、每份文档最多一个 worker 与一次在途解析；解析失败或超预算
//! 时源码仍然可编辑。结构视图的展开、选择、源码定位和完整值属于每个
//! presentation（见 `structured_view`）；文件自己只持有共享 `EditorState`、
//! 逐行行尾追踪、格式壳与最新的投影。

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{EditorState, InputEditsEvent, InputEvent};
use gpui_kit::{App, Context, Entity, EntityId, Subscription, Task, Window};
use lyrel_document::state::CancelToken;
use lyrel_document::text::{EncodeError, TextFormat};
use lyrel_document::tree::Treelike;
use lyrel_document::{ProjectionResult, ProjectionState};

use super::source_buffer::LineEndingTrack;
use crate::lsp::popups::EditorPopups;

/// 合并连续输入；每份文档最多一个 worker 与一次在途解析。
const PARSE_DEBOUNCE: Duration = Duration::from_millis(120);

/// 结构化文档格式壳：只提供格式自己的解析与投影/失败类型。
///
/// `lyrel-document` 里的 per-format projection/mutation 模型保持独立无损；
/// 共享代码只依赖 [`Treelike`] 遍历投影，不引入跨格式的最小公分母节点。
pub trait StructuredDocumentFormat: Clone + Send + 'static {
    /// 按 revision 安装的保真投影。
    type Projection: Treelike + Send + 'static;
    /// 解析失败或超出预算的失败标记。
    type Failure: Clone + Send + 'static;

    /// 在后台线程解析给定文本；`cancel` 置位时这次结果必须作废，不得安装。
    fn parse(&self, text: &str, cancel: &CancelToken) -> Result<Self::Projection, Self::Failure>;
}

/// 一份结构化文件的内容：共享 `EditorState`、逐行行尾/编码元数据、格式壳与
/// 按最新 revision 安装的投影。
pub struct StructuredDocument<F: StructuredDocumentFormat> {
    editor: Entity<EditorState>,
    popups: Entity<EditorPopups>,
    track: LineEndingTrack,
    revision: u64,
    format: F,
    state: ProjectionState<F::Projection, F::Failure>,
    source_mode_count: Rc<Cell<usize>>,
    hidden_mount_owner: Rc<Cell<Option<EntityId>>>,
    _worker: Option<Task<()>>,
    _editor: Subscription,
    _edits: Subscription,
}

impl<F: StructuredDocumentFormat> Drop for StructuredDocument<F> {
    fn drop(&mut self) {
        self.state.cancel();
    }
}

impl<F: StructuredDocumentFormat> StructuredDocument<F> {
    pub(crate) fn new(
        editor: Entity<EditorState>,
        popups: Entity<EditorPopups>,
        track: LineEndingTrack,
        format: F,
        cx: &mut Context<Self>,
    ) -> Self {
        let watch_editor = cx.subscribe(&editor, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.revision = this.revision.wrapping_add(1);
                this.invalidate(cx);
            }
        });
        let watch_edits = cx.subscribe(&editor, |this, _, ev: &InputEditsEvent, _cx| {
            this.track.apply_input_edits(ev.edits());
        });
        let mut this = Self {
            editor,
            popups,
            track,
            revision: 0,
            format,
            state: ProjectionState::new(),
            source_mode_count: Rc::new(Cell::new(0)),
            hidden_mount_owner: Rc::new(Cell::new(None)),
            _worker: None,
            _editor: watch_editor,
            _edits: watch_edits,
        };
        this.invalidate(cx);
        this
    }

    pub(crate) fn source_mode_count(&self) -> Rc<Cell<usize>> {
        self.source_mode_count.clone()
    }

    pub(crate) fn hidden_mount_owner(&self) -> Rc<Cell<Option<EntityId>>> {
        self.hidden_mount_owner.clone()
    }

    /// 共享的代码编辑器缓冲；保存、撤销、LSP、语法高亮与折叠共用此实体。
    pub fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    pub(crate) fn popups(&self) -> &Entity<EditorPopups> {
        &self.popups
    }

    /// 单调递增的文本变更修订号；用于过期投影守卫与保存/重载租约。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn text_format(&self) -> TextFormat {
        self.track.format()
    }

    pub fn set_text_format(&mut self, format: TextFormat, cx: &mut Context<Self>) {
        self.track.set_format(format);
        cx.notify();
    }

    pub fn representation_fingerprint(&self) -> u64 {
        self.track.representation_fingerprint()
    }

    pub fn encode(&self, cx: &App) -> Result<Vec<u8>, EncodeError> {
        let text = self.editor.read(cx).text().to_string();
        self.track.encode(&text)
    }

    pub(crate) fn prepare_replacements(
        &mut self,
        pre_edit_text: &str,
        replacements: &[(Range<usize>, String)],
    ) {
        self.track.prepare_replacements(pre_edit_text, replacements);
    }

    pub fn reload(
        &mut self,
        raw_text: String,
        format: TextFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lf_text = self.track.reset(raw_text, format);
        self.editor.update(cx, |state, cx| {
            state.set_value(lf_text, window, cx);
        });
        self.revision = self.revision.wrapping_add(1);
        self.invalidate(cx);
    }

    /// 这份文档的格式壳（JSON 家族带具体 `JsonFormat`，TOML 等为单位壳）。
    pub fn format(&self) -> &F {
        &self.format
    }

    pub fn projection(&self) -> Option<&F::Projection> {
        self.state.projection()
    }

    pub fn shared_projection(&self) -> Option<Arc<F::Projection>> {
        self.state.shared_projection()
    }

    pub fn failure(&self) -> Option<F::Failure> {
        self.state.failure()
    }

    pub fn is_parsing(&self) -> bool {
        self.state.is_parsing()
    }

    pub fn installed_revision(&self) -> Option<u64> {
        self.state.installed_revision()
    }

    fn invalidate(&mut self, cx: &mut Context<Self>) {
        if self.state.invalidate() {
            self.start_worker(cx);
        }
        cx.notify();
    }

    /// 单飞 worker：debounce 后取最新待解析快照，只安装 generation 与
    /// revision 都仍匹配的结果；debounce 合并掉全部编辑时收工。
    fn start_worker(&mut self, cx: &mut Context<Self>) {
        self.state.begin_worker();
        self._worker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PARSE_DEBOUNCE).await;
                let job = this
                    .update(cx, |this, cx| {
                        let Some(job) = this.state.take_job() else {
                            cx.notify();
                            return None;
                        };
                        let text = this.editor.read(cx).text().to_string();
                        Some((text, this.revision, this.format.clone(), job))
                    })
                    .ok()
                    .flatten();
                let Some((text, revision, format, job)) = job else {
                    break;
                };
                let generation = job.generation();
                let cancel = job.cancel().clone();
                #[cfg(any(test, feature = "test-support"))]
                let gate = test_support::take_next_parse();
                let result = lyrel_ui_base::host_ops::off_thread(move || {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    if let Some(gate) = gate {
                        gate.block();
                    }
                    Some(format.parse(&text, &cancel))
                })
                .await
                .flatten();
                let result = match result {
                    Some(Ok(projection)) => ProjectionResult::Ready(projection),
                    Some(Err(failure)) => ProjectionResult::Failed(failure),
                    None => ProjectionResult::Cancelled,
                };
                let keep_going = this
                    .update(cx, |this, cx| {
                        let current = this.revision;
                        let keep_going = this.state.install(generation, revision, current, result);
                        cx.notify();
                        keep_going
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }
}

/// 解析的确定性单元测试门闩，不编译进产品或独立 native 消费者。
///
/// 一个门闩只暂停下一次 worker 解析：发送端释放它，`entered` 报告 worker
/// 已到达。JSON／TOML／YAML／XML 共用同一线程本地槽，因为同一测试线程上
/// 任意时刻只有一个解析会被暂停。
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::{cell::RefCell, sync::mpsc, time::Duration};

    pub struct ParseGate {
        receiver: mpsc::Receiver<()>,
        entered: Arc<AtomicBool>,
    }

    thread_local! {
        static GATE: RefCell<Option<ParseGate>> = const { RefCell::new(None) };
    }

    /// Pauses the next worker parse before it reads the projection. The
    /// returned sender releases it; the flag reports that the worker arrived.
    pub fn pause_next_parse() -> (mpsc::Sender<()>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel();
        let entered = Arc::new(AtomicBool::new(false));
        GATE.with_borrow_mut(|gate| {
            *gate = Some(ParseGate {
                receiver: rx,
                entered: entered.clone(),
            })
        });
        (tx, entered)
    }

    pub fn take_next_parse() -> Option<ParseGate> {
        GATE.with_borrow_mut(Option::take)
    }

    impl ParseGate {
        pub fn block(self) {
            self.entered.store(true, Ordering::SeqCst);
            let _ = self.receiver.recv_timeout(Duration::from_secs(20));
        }
    }
}
