# 非 Markdown 原生视图的源码面统一到代码编辑器

- 状态：accepted

## 背景与决策

原先 JSON/JSONC/JSONL、YAML、TOML、XML、SVG 与 CSV 六类原生视图在 `buffers.rs` 中绕过了 `EditorInput::Code`（`gpui_kit::component::input::EditorState`），改用 `lyrel_markdown_editor::Document` 与 `EditorState`（`plain_source = true`）承载源码模式。这导致结构化模式有按节点类型手工分配的**结构着色**，切到源码模式反而退化为无语法高亮的纯文本，并同时失去代码折叠、查找替换、诊断与 LSP 接入能力。

我们决定将上述 **6 类非 Markdown 原生视图统一以 `gpui_kit::component::input::EditorState` 作为唯一可变文本缓冲**，各格式的结构化树、表格与预览均作为订阅该缓冲变更的派生投影；结构化编辑直接将局部范围替换写入同一 `EditorState`（共享 Undo/Redo，保存时保留原 `TextFormat` 换行符与 BOM）。这 6 类文件保持各自既有默认打开模式，并在打开时即挂载到 `LspStore`。Markdown 富文本编辑器仍保留在 `lyrel-markdown-editor`，不纳入本次合并。

## 备选方案与取舍

- **被否决方案（保留 `lyrel_markdown_editor::EditorState` 并为 `plain_source` 补只读高亮）**：改动较小，但仍需维护两套代码编辑器，源码模式依然缺少代码折叠、诊断 gutter 与 LSP 能力，无法根本解决结构化文件与代码文件体验割裂的问题。
- **被否决方案（保留 `lyrel_markdown_editor::Document` 与 `gpui_kit::EditorState` 双向同步）**：引入双份可变文本与两套 Undo/Redo 栈，同步与版本漂移风险高。
- **后果**：后续新增带预览或结构树视图的文本格式（非富文本写作类）应默认复用 `gpui_kit::EditorState` + 派生投影的模式，不再接入 `lyrel_markdown_editor::EditorState::set_plain_source`。
