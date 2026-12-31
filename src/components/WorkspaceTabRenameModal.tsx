import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { AdaptiveModalSheet, Button, Field, Input } from "../ui";

export interface RenamingWorkspaceTab {
  readonly id: string;
  readonly kind: "agent" | "terminal";
  readonly currentTitle: string;
}

export interface WorkspaceTabRenameModalProps {
  /** Tab currently being renamed, or `null` when closed. */
  renamingTab: RenamingWorkspaceTab | null;
  /** Called when the modal is cancelled or dismissed. */
  onClose: () => void;
  /** Submits the trimmed title and resolves when persisted. */
  onSubmit: (nextTitle: string) => Promise<void>;
}

/**
 * Paseo-aligned rename modal for workspace Agent and Terminal tabs
 * (`workspace-tab-rename-modal.tsx`), rendered as a centered `Dialog` on desktop
 * and bottom `Sheet` at compact viewports via `AdaptiveModalSheet`.
 */
export function WorkspaceTabRenameModal(props: WorkspaceTabRenameModalProps): JSX.Element {
  const draft = signal("");
  const submitting = signal(false);
  const error = signal<string | null>(null);
  let lastTabKey: string | null = null;

  effect(() => {
    const tab = props.renamingTab;
    const key = tab ? `${tab.kind}:${tab.id}` : null;
    if (key !== lastTabKey) {
      lastTabKey = key;
      queueMicrotask(() => {
        draft.set(tab?.currentTitle ?? "");
        submitting.set(false);
        error.set(null);
      });
    }
  });

  const handleSave = async () => {
    if (submitting()) return;
    const trimmed = draft().trim();
    if (!trimmed) {
      error.set(t("common.errors.nameRequired"));
      return;
    }
    submitting.set(true);
    error.set(null);
    try {
      await props.onSubmit(trimmed);
      props.onClose();
    } catch (err) {
      error.set(err instanceof Error ? err.message : String(err));
    } finally {
      submitting.set(false);
    }
  };

  const title = () =>
    props.renamingTab?.kind === "terminal"
      ? t("workspace.tabs.menu.renameTerminal")
      : t("workspace.tabs.menu.renameAgent");

  const modalTestId = () =>
    props.renamingTab
      ? `workspace-tab-rename-modal-${props.renamingTab.kind}-${props.renamingTab.id}`
      : "workspace-tab-rename-modal";

  return (
    <AdaptiveModalSheet
      open={props.renamingTab !== null}
      testID={modalTestId()}
      title={title()}
      maxWidth={420}
      height={240}
      onOpenChange={({ open }) => {
        if (!open && !submitting()) {
          props.onClose();
        }
      }}
      footer={
        <View class="flex-row items-center justify-end gap-2">
          <Button
            testID="workspace-tab-rename-cancel"
            variant="ghost"
            size="sm"
            disabled={submitting()}
            onPress={() => props.onClose()}
          >
            {t("common.actions.cancel")}
          </Button>
          <Button
            testID="workspace-tab-rename-submit"
            variant="primary"
            size="sm"
            loading={submitting()}
            disabled={submitting() || !draft().trim()}
            onPress={() => void handleSave()}
          >
            {() =>
              submitting() ? t("renameModal.saving") : t("workspace.tabs.menu.rename")
            }
          </Button>
        </View>
      }
    >
      <Field
        label={title()}
        error={error() ?? undefined}
        invalid={Boolean(error())}
      >
        <Input
          testID="workspace-tab-rename-input"
          autoFocus
          maxLength={200}
          value={draft()}
          disabled={submitting()}
          onChange={({ value }) => {
            draft.set(value);
            if (error()) error.set(null);
          }}
          onSubmit={() => void handleSave()}
        />
      </Field>
    </AdaptiveModalSheet>
  );
}
