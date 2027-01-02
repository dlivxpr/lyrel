import { signal, Text, View, type JSX } from "nsh";
import { HostRuntime } from "lyrel-native";
import { t } from "nsh/i18n";
import {
  AdaptiveModalSheet,
  Button,
  IconButton,
  identityColor,
  identityColorLabel,
  IDENTITY_COLOR_IDS,
  Input,
  Select,
} from "../ui";
import { hostsMirror, mergedLabelsMirror, refreshDirectoryMirror, workspacesMirror } from "../store/workspace_catalog_store";

/** Props for the cross-host Workspace label manager. */
export interface WorkspaceLabelManagerModalProps {
  /** Whether the manager is visible. */
  readonly open: boolean;
  /** Closes the manager after dismissal or a completed operation. */
  readonly onClose: () => void;
}

/** Modal for searching, recoloring, renaming, and deleting host-local workspace labels. */
export function WorkspaceLabelManagerModal(props: WorkspaceLabelManagerModalProps): JSX.Element {
  const query = signal("");
  const hostId = signal("__all__");
  const editingKey = signal<string | null>(null);
  const draftName = signal("");
  const draftColor = signal("muted");
  const pendingDelete = signal<string | null>(null);

  const labels = () => {
    const q = query().trim().toLowerCase();
    return mergedLabelsMirror().filter((label) =>
      (hostId() === "__all__" || label.hostId === hostId()) &&
      (!q || label.name.toLowerCase().includes(q)),
    );
  };

  const save = async (host: string, original: string) => {
    const name = draftName().trim();
    if (!name) return;
    await HostRuntime.getApi(host).updateWorkspaceLabel(original, name === original ? null : name, draftColor());
    editingKey.set(null);
    await refreshDirectoryMirror();
  };

  const affectedCount = (host: string, name: string): number => workspacesMirror().filter((workspace) => workspace.hostId === host && workspace.labels.some((label) => label.toLowerCase() === name.toLowerCase())).length;

  const remove = async (host: string, name: string) => {
    await HostRuntime.getApi(host).deleteWorkspaceLabel(name);
    pendingDelete.set(null);
    await refreshDirectoryMirror();
  };

  return (
    <AdaptiveModalSheet
      testID="workspace-label-manager-modal"
      open={props.open}
      title={t("shell.sidebar.workspaceLabels")}
      description={t("shell.sidebar.workspaceLabelsDesc")}
      maxWidth={520}
      onOpenChange={({ open }) => { if (!open) props.onClose(); }}
      footer={<Button variant="outline" size="sm" onPress={props.onClose}>{t("shell.sidebar.done")}</Button>}
    >
      <View class="gap-3">
        <View class="flex-row gap-2">
          <Input
            testID="workspace-label-manager-search"
            class="min-w-0 flex-1"
            value={query()}
            placeholder={t("shell.sidebar.searchLabels")}
            accessibilityLabel={t("shell.sidebar.searchLabels")}
            onChange={({ value }) => query.set(value)}
          />
          <Select
            testID="workspace-label-manager-host"
            size="sm"
            presentation="auto"
            value={hostId()}
            accessibilityLabel={t("shell.sidebar.hostFilterLabel")}
            items={[
              { value: "__all__", title: t("shell.sidebar.allHosts") },
              ...hostsMirror().map((host) => ({ value: host.hostId, title: host.label })),
            ]}
            onChange={({ value }) => {
              if (value) hostId.set(value);
            }}
          />
        </View>
        <View class="gap-1">
          {() => labels().length === 0 ? (
            <Text class="px-2 py-4 text-sm text-muted-foreground">{t("shell.sidebar.noLabels")}</Text>
          ) : labels().map((label) => {
            const editing = editingKey() === label.key;
            const deleting = pendingDelete() === label.key;
            return (
              <View testID={`workspace-label-row-${label.key}`} class="gap-2 rounded-md border border-border p-2">
                {editing ? (
                  <>
                    <Input value={draftName()} accessibilityLabel={t("shell.sidebar.labelNameFor", { name: label.name })} onChange={({ value }) => draftName.set(value)} />
                    <View class="flex-row flex-wrap gap-1">
                      {IDENTITY_COLOR_IDS.map((id) => (
                        <Button
                          testID={`workspace-label-color-${label.key}-${id}`}
                          size="sm"
                          variant={draftColor() === id ? "secondary" : "ghost"}
                          accessibilityLabel={t("shell.sidebar.colorOption", { color: identityColorLabel(id) })}
                          onPress={() => draftColor.set(id)}
                        >
                          <View class="size-3 rounded-full" style={{ backgroundColor: identityColor(id) }} />
                        </Button>
                      ))}
                    </View>
                    <View class="flex-row justify-end gap-2">
                      <Button variant="ghost" size="sm" onPress={() => editingKey.set(null)}>{t("shell.sidebar.cancel")}</Button>
                      <Button variant="primary" size="sm" onPress={() => void save(label.hostId, label.name)}>{t("shell.sidebar.save")}</Button>
                    </View>
                  </>
                ) : deleting ? (
                  <View class="gap-2">
                    <Text class="text-sm text-foreground">{t("shell.sidebar.deleteLabelConfirm", { name: label.name, count: affectedCount(label.hostId, label.name) })}</Text>
                    <View class="flex-row justify-end gap-2">
                      <Button variant="ghost" size="sm" onPress={() => pendingDelete.set(null)}>{t("shell.sidebar.cancel")}</Button>
                      <Button variant="destructive" size="sm" onPress={() => void remove(label.hostId, label.name)}>{t("shell.sidebar.delete")}</Button>
                    </View>
                  </View>
                ) : (
                  <View class="flex-row items-center gap-2">
                    <View class="size-3 rounded-full" style={{ backgroundColor: label.color }} />
                    <Text class="min-w-0 flex-1 truncate text-sm text-foreground">{label.name}</Text>
                    <IconButton icon="pencil" size="sm" variant="ghost" accessibilityLabel={`${t("shell.sidebar.edit")} ${label.name}`} onPress={() => { editingKey.set(label.key); draftName.set(label.name); draftColor.set(label.color); }} />
                    <IconButton icon="trash" size="sm" variant="ghost" accessibilityLabel={`${t("shell.sidebar.delete")} ${label.name}`} onPress={() => pendingDelete.set(label.key)} />
                  </View>
                )}
              </View>
            );
          })}
        </View>
      </View>
    </AdaptiveModalSheet>
  );
}
