import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Button,
  createRichEditor,
  RichEditor,
  Surface,
  type RichEditorRef,
} from "../ui";
import { extractPlainTextFromRichDoc } from "./timeline_utils";

export interface BasicComposerProps {
  /** Whether the host connection is live and ready to accept prompts. */
  connected: boolean;
  /** Whether an agent turn is currently running. */
  isRunning: boolean;
  /** Sends a real prompt string with a stable client idempotency key. */
  onSend: (text: string, clientMessageId: string) => Promise<void>;
  /** Stops/interrupts the active turn. */
  onStop?: () => Promise<void>;
  /** Optional ref hook for tests or parent focus restoration. */
  editorRef?: (ref: RichEditorRef) => void;
  /** Optional stable test identifier. */
  testID?: string;
}

const EMPTY_RICH_DOC = {
  type: "doc",
  content: [{ type: "paragraph" }],
};

let clientMsgSeq = 1;

function nextClientMessageId(): string {
  clientMsgSeq += 1;
  return `cmsg_${Date.now()}_${clientMsgSeq}`;
}

/**
 * Basic `RichEditor`-backed Composer (Slice 1 Ticket 08).
 * Handles draft ownership in TSX, explicit empty/pending/disconnected/error states,
 * per-message idempotency key rotation, and clean Enter/button submission.
 */
export function BasicComposer(props: BasicComposerProps): JSX.Element {
  const session = createRichEditor({
    content: EMPTY_RICH_DOC,
  });
  const sending = signal(false);
  const errorMessage = signal<string | null>(null);
  let activeRef: RichEditorRef | null = null;
  let currentClientMsgId = nextClientMessageId();

  const submitDraft = async () => {
    if (sending()) return;
    if (!props.connected) {
      errorMessage.set(t("composer.disconnected"));
      return;
    }

    let text = "";
    try {
      const doc = activeRef ? await activeRef.docJson() : null;
      text = extractPlainTextFromRichDoc(doc).trim();
    } catch {
      text = "";
    }

    if (!text) {
      errorMessage.set(t("composer.emptyError"));
      return;
    }

    sending.set(true);
    errorMessage.set(null);
    const idempotencyKey = currentClientMsgId;
    try {
      await props.onSend(text, idempotencyKey);
      // Clear draft and rotate idempotency key ONLY after daemon acceptance.
      currentClientMsgId = nextClientMessageId();
      if (activeRef) {
        await activeRef.setDocJson(EMPTY_RICH_DOC);
      }
    } catch (err) {
      errorMessage.set(t("composer.sendFailed", { error: String(err) }));
    } finally {
      sending.set(false);
    }
  };

  const handleStop = async () => {
    try {
      await props.onStop?.();
    } catch (err) {
      errorMessage.set(String(err));
    }
  };

  const bindEditorRef = (ref: RichEditorRef) => {
    activeRef = ref;
    props.editorRef?.(ref);
  };

  return (
    <Surface
      testID={props.testID ?? "basic-composer"}
      variant="card"
      class="gap-2 border-t border-border bg-card p-3"
    >
      {() => {
        const err = errorMessage();
        if (!err && props.connected) return null;
        return (
          <View
            testID="composer-error-banner"
            class="rounded-sm bg-destructive/10 px-2.5 py-1.5"
          >
            <Text class="text-xs text-destructive">
              {err ?? t("composer.disconnected")}
            </Text>
          </View>
        );
      }}

      <View class="flex-row items-end gap-2">
        <View class="min-h-12 min-w-0 flex-1 rounded-md border border-input bg-background px-2.5 py-1.5">
          <RichEditor
            ref={bindEditorRef}
            testID="composer-rich-editor"
            editor={session}
            editable={props.connected && !sending()}
            placeholder={t("composer.placeholder")}
            accessibilityLabel={t("composer.inputLabel")}
            autoCorrect
            autoCapitalize="sentences"
            onChange={() => {
              if (errorMessage()) {
                errorMessage.set(null);
              }
            }}
          />
        </View>

        <View class="flex-row items-center gap-1.5">
          {() =>
            props.isRunning ? (
              <Button
                testID="composer-stop-btn"
                variant="outline"
                size="sm"
                onPress={() => void handleStop()}
              >
                {t("composer.stop")}
              </Button>
            ) : null
          }
          <Button
            testID="composer-send-btn"
            variant="primary"
            size="sm"
            disabled={!props.connected || sending()}
            loading={sending()}
            onPress={() => void submitDraft()}
          >
            {sending() ? t("composer.sending") : t("composer.send")}
          </Button>
        </View>
      </View>
    </Surface>
  );
}
