//! Signature help: the parameters of the call the cursor is in, shown in a
//! popover once `(` or `,` is typed and kept current while typing goes on
//! inside the call. The server decides when the cursor has left it (it
//! answers with nothing), and Escape puts the popover away.

use gpui_kit::component::RopeExt as _;
use gpui_kit::{AnyWindowHandle, Context, Window};
use lsp_types::{Documentation, ParameterLabel, SignatureHelp, SignatureHelpTriggerKind};

use super::convert::{self, Encoding};
use super::{Freshen, LspCapability, LspStore};
use crate::code_editor::{DocumentBufferGroup, EditorPanelState, LspFile};

/// Characters that open signature help when the server names none.
const DEFAULT_TRIGGERS: [&str; 2] = ["(", ","];

fn documentation(doc: &Documentation) -> &str {
    match doc {
        Documentation::String(s) => s,
        Documentation::MarkupContent(m) => &m.value,
    }
}

/// Markdown's own punctuation, escaped so a signature reads as written —
/// `*const T` is not emphasis.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>' | '#' | '|'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The popover's text: the active signature with the active parameter in
/// bold, then what the server says about that parameter and the function.
pub fn markdown(help: &SignatureHelp) -> Option<String> {
    let index = help.active_signature.unwrap_or(0) as usize;
    markdown_for_index(help, index, true)
}

/// Renders a specific overload `index` of `help` as Markdown, optionally
/// prefixing the inline `i/n` overload counter.
pub fn markdown_for_index(
    help: &SignatureHelp,
    index: usize,
    include_counter: bool,
) -> Option<String> {
    let clamped = if help.signatures.is_empty() {
        return None;
    } else {
        index.min(help.signatures.len() - 1)
    };
    let signature = help.signatures.get(clamped)?;
    let label = signature.label.as_str();
    let active = signature.active_parameter.or(help.active_parameter);
    let span = active
        .and_then(|ix| signature.parameters.as_ref()?.get(ix as usize))
        .and_then(|param| match &param.label {
            ParameterLabel::Simple(name) => {
                let start = label.find(name.as_str())?;
                Some((start, start + name.len(), param))
            }
            ParameterLabel::LabelOffsets([start, end]) => {
                // Offsets into the label, in UTF-16 units whatever the
                // position encoding.
                let start = convert::byte_of_column(label, *start, Encoding::Utf16);
                let end = convert::byte_of_column(label, *end, Encoding::Utf16).max(start);
                Some((start, end, param))
            }
        });
    let mut out = String::new();
    if include_counter && help.signatures.len() > 1 {
        out.push_str(&format!("{}/{}  ", clamped + 1, help.signatures.len()));
    }
    match span {
        Some((start, end, _)) if start < end => {
            out.push_str(&escape(&label[..start]));
            out.push_str("**");
            out.push_str(&escape(&label[start..end]));
            out.push_str("**");
            out.push_str(&escape(&label[end..]));
        }
        _ => out.push_str(&escape(label)),
    }
    if let Some(doc) = span.and_then(|(_, _, p)| p.documentation.as_ref()) {
        let doc = documentation(doc).trim();
        if !doc.is_empty() {
            out.push_str("\n\n");
            out.push_str(doc);
        }
    }
    if let Some(doc) = signature.documentation.as_ref() {
        let doc = documentation(doc).trim();
        if !doc.is_empty() {
            out.push_str("\n\n");
            out.push_str(doc);
        }
    }
    Some(out)
}

impl EditorPanelState {
    fn request_signature_help(
        &self,
        f: &LspFile,
        trigger_kind: SignatureHelpTriggerKind,
        trigger_character: Option<String>,
        is_retrigger: bool,
        window_handle: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = {
            let state = f.input.read(cx);
            (state.text().clone(), state.cursor())
        };
        let Some(doc) = LspStore::context_for_capability(
            f.host.id(),
            &f.path,
            f.id,
            LspCapability::SignatureHelp,
            Freshen::Text(&text),
            window_handle,
            cx,
        ) else {
            return;
        };
        let context = lsp_types::SignatureHelpContext {
            trigger_kind,
            trigger_character,
            is_retrigger,
            active_signature_help: None,
        };
        let input = f.input.clone();
        let popup = f.popups.downgrade();
        // Drop any previous in-flight signature-help task before issuing the
        // new request so `$/cancelRequest` reaches the server first.
        let sequence = f.popups.update(cx, |popup, _| popup.begin_signature());
        let request = doc
            .client
            .request::<lsp_types::request::SignatureHelpRequest>(lsp_types::SignatureHelpParams {
                context: Some(context),
                text_document_position_params: lsp_types::TextDocumentPositionParams::new(
                    lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                    convert::offset_to_lsp(&text, cursor, doc.encoding),
                ),
                work_done_progress_params: Default::default(),
            });
        let task = cx.spawn(async move |_, cx| {
            let shown = match request.await {
                Ok(help) => help,
                Err(e) => {
                    log::debug!("lsp: signatureHelp: {e:#}");
                    None
                }
            };
            let _ = popup.update(cx, |popup, cx| {
                // Escape, a caret move or a newer request invalidates this result.
                if popup.signature_seq != sequence {
                    return;
                }
                let state = input.read(cx);
                if *state.text() != text || state.cursor() != cursor {
                    return;
                }
                popup.show_signature_help(shown, cx);
            });
        });
        f.popups
            .update(cx, |popup, _| popup.set_signature_task(task));
    }

    /// Manual trigger (`Ctrl+Shift+Space` / `Cmd+Shift+Space`): invokes
    /// signature help on demand at the cursor.
    pub fn lsp_trigger_signature_help(
        &self,
        code: &DocumentBufferGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.active_lsp_file(code) else {
            return;
        };
        self.lsp_trigger_signature_help_for_file(&f, Some(window.window_handle()), cx);
    }

    /// Manual trigger for a specific [`LspFile`] buffer.
    pub fn lsp_trigger_signature_help_for_file(
        &self,
        f: &LspFile,
        window_handle: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        self.lsp_opt_in_if_on_demand(f, cx);
        let visible = f.popups.read(cx).signature_visible();
        self.request_signature_help(
            f,
            SignatureHelpTriggerKind::INVOKED,
            None,
            visible,
            window_handle,
            cx,
        );
    }

    /// After an edit: opens signature help on a trigger character, and
    /// keeps an open one current.
    pub fn lsp_signature_help_after_edit(&self, f: &LspFile, cx: &mut Context<Self>) {
        let (text, cursor, visible) = {
            let state = f.input.read(cx);
            (
                state.text().clone(),
                state.cursor(),
                f.popups.read(cx).signature_visible(),
            )
        };
        let point = text.offset_to_point(cursor);
        let line = text.slice_line(point.row).to_string();
        let Some(before) = line.get(..point.column).and_then(|l| l.chars().next_back()) else {
            return;
        };
        // Looked at without sending the edit: most keystrokes stop here, and
        // the server hears about them on the usual debounce.
        let Some(doc) = LspStore::context_for_capability(
            f.host.id(),
            &f.path,
            f.id,
            LspCapability::SignatureHelp,
            Freshen::Skip,
            None,
            cx,
        ) else {
            return;
        };
        let Some(options) = doc.caps.signature_help_provider.as_ref() else {
            return;
        };
        let typed = before.to_string();
        let is_trigger = match &options.trigger_characters {
            Some(chars) => chars.contains(&typed),
            None => DEFAULT_TRIGGERS.contains(&typed.as_str()),
        };
        if !is_trigger && !visible {
            return;
        }
        self.request_signature_help(
            f,
            if is_trigger {
                SignatureHelpTriggerKind::TRIGGER_CHARACTER
            } else {
                SignatureHelpTriggerKind::CONTENT_CHANGE
            },
            is_trigger.then_some(typed),
            visible,
            None,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{ParameterInformation, SignatureInformation};

    fn help(params: Vec<ParameterLabel>, active: Option<u32>) -> SignatureHelp {
        SignatureHelp {
            signatures: vec![SignatureInformation {
                label: "fn copy(src: *const u8, n: usize)".into(),
                documentation: Some(Documentation::String("Copies.".into())),
                parameters: Some(
                    params
                        .into_iter()
                        .map(|label| ParameterInformation {
                            label,
                            documentation: None,
                        })
                        .collect(),
                ),
                active_parameter: None,
            }],
            active_signature: Some(0),
            active_parameter: active,
        }
    }

    #[test]
    fn the_active_parameter_is_bold_and_markdown_is_escaped() {
        let by_name = help(
            vec![
                ParameterLabel::Simple("src: *const u8".into()),
                ParameterLabel::Simple("n: usize".into()),
            ],
            Some(1),
        );
        assert_eq!(
            markdown(&by_name).unwrap(),
            "fn copy(src: \\*const u8, **n: usize**)\n\nCopies."
        );
        let by_offset = help(
            vec![
                ParameterLabel::LabelOffsets([8, 22]),
                ParameterLabel::LabelOffsets([24, 32]),
            ],
            Some(0),
        );
        assert_eq!(
            markdown(&by_offset).unwrap(),
            "fn copy(**src: \\*const u8**, n: usize)\n\nCopies."
        );
        assert!(
            markdown(&SignatureHelp {
                signatures: vec![],
                active_signature: None,
                active_parameter: None
            })
            .is_none()
        );
    }
}
