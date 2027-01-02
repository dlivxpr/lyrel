/**
 * Virtualized Files tree tab for [`ExplorerSidebar`].
 *
 * Strictly zero persistent `signal()` or `effect()` calls inside `renderFileRow`.
 */
import { cleanup, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { joinAbsPath, type ExternalTarget } from "../editor";
import {
  ContextMenu,
  FileIcon,
  Icon,
  MenuItem,
  MenuSeparator,
  Spinner,
  Tree,
  type TreeEntry,
  type TreeItem,
  type TreeRef,
} from "../ui";
import {
  normalizeRelPath,
  parentRelPath,
  TREE_INDENT_PER_LEVEL,
  treeIndentGuideOffsets,
} from "./explorer_types";

export interface ExplorerFilesTabProps {
  readonly rootId: () => string;
  readonly cwd: string;
  readonly isMobile: () => boolean;
  readonly showSpinner: () => boolean;
  readonly items: () => TreeItem[];
  readonly expandedPaths: () => string[];
  readonly selectedPath: () => string | null;
  readonly reducedMotion?: boolean;
  readonly editors: () => readonly ExternalTarget[];
  readonly canUseNativePathActions: () => boolean;
  readonly revealTargetLabel: () => string;
  readonly hasAddToChat: boolean;
  readonly lookupEntryKind: (relPath: string) => "file" | "directory";
  readonly onExpandedChange: (expanded: string[]) => void;
  readonly onSelectedChange: (selected: string | null) => void;
  readonly onOpenFile: (relPath: string, pinned: boolean) => void;
  readonly onNewFile: (parentPath: string) => void;
  readonly onNewFolder: (parentPath: string) => void;
  readonly onAddToChat?: (payload: { path: string; kind: "file" | "directory" }) => void;
  readonly onCopyPath: (value: string, label: string) => void;
  readonly onNativePathAction: (relPath: string, action: "open" | "reveal") => void;
  readonly onDownload: (relPath: string) => void;
  readonly onOpenUpload: () => void;
  readonly onRename: (relPath: string, currentLabel: string) => void;
  readonly onDuplicate: (relPath: string) => void;
  readonly onDelete: (relPath: string) => void;
}

/**
 * Renders the virtualized repository Files `<Tree>` tab with row context menus.
 */
export function ExplorerFilesTab(props: ExplorerFilesTabProps): JSX.Element {
  let filesTreeRef: TreeRef | null = null;
  let disposed = false;
  let focusTimer: ReturnType<typeof setTimeout> | null = null;

  cleanup(() => {
    disposed = true;
    if (focusTimer !== null) {
      clearTimeout(focusTimer);
      focusTimer = null;
    }
  });

  const renderFileRow = (entry: TreeEntry): JSX.Element => {
    const rootId = props.rootId();
    const relPath = entry.id;
    const parentForNew = entry.folder ? relPath : parentRelPath(relPath);
    const kindText = entry.folder
      ? t("explorer.files.folderKind")
      : t("explorer.files.fileKind");
    const rowA11y = t("explorer.files.itemA11y", {
      kind: kindText,
      path: relPath,
    });
    const guideOffsets = treeIndentGuideOffsets(entry.depth);

    const rowBody = (
      <View
        testID={`${rootId}-file-row-${relPath}`}
        accessibilityLabel={rowA11y}
        class="relative flex-1 flex-row items-center gap-2"
        style={{ paddingLeft: entry.depth * TREE_INDENT_PER_LEVEL }}
      >
        {guideOffsets.map((left) => (
          <View
            testID="tree-indent-guide"
            class="pointer-events-none absolute bottom-0 top-0 w-px bg-tree-guide"
            style={{ left }}
          />
        ))}
        <View
          class={
            entry.folder
              ? "shrink-0 items-center justify-center transition-transform duration-120 group-aria-expanded:rotate-90"
              : "shrink-0 items-center justify-center opacity-0"
          }
          style={{ width: 16, height: 16 }}
        >
          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
        </View>
        {!entry.folder ? <FileIcon fileName={entry.label} isFolder={false} size="sm" /> : null}
        <Text
          class={
            props.isMobile()
              ? "min-w-0 flex-1 truncate text-base text-foreground/80 group-hover:text-foreground group-selected:font-medium group-selected:text-accent-foreground"
              : "min-w-0 flex-1 truncate text-sm text-foreground/80 group-hover:text-foreground group-selected:font-medium group-selected:text-accent-foreground"
          }
        >
          {entry.label}
        </Text>
      </View>
    );

    const editors = props.editors();

    return (
      <ContextMenu
        testID={`${rootId}-file-ctx-${relPath}`}
        trigger={rowBody}
      >
        <MenuItem
          testID={`${rootId}-ctx-new-file`}
          icon="file-plus"
          onSelect={() => props.onNewFile(parentForNew)}
        >
          {t("explorer.files.newFile")}
        </MenuItem>
        <MenuItem
          testID={`${rootId}-ctx-new-folder`}
          icon="folder-plus"
          onSelect={() => props.onNewFolder(parentForNew)}
        >
          {t("explorer.files.newFolder")}
        </MenuItem>
        {props.hasAddToChat ? (
          <MenuItem
            testID={`${rootId}-ctx-add-to-chat`}
            icon="message-square-plus"
            onSelect={() =>
              props.onAddToChat?.({
                path: normalizeRelPath(relPath),
                kind: entry.folder ? "directory" : "file",
              })
            }
          >
            {t("workspace.fileActions.addToChat")}
          </MenuItem>
        ) : null}
        <MenuSeparator />
        <MenuItem
          testID={`${rootId}-ctx-copy-path`}
          icon="copy"
          onSelect={() =>
            props.onCopyPath(
              joinAbsPath(props.cwd, normalizeRelPath(relPath)),
              t("workspace.fileActions.pathCopiedLabel"),
            )
          }
        >
          {t("workspace.fileActions.copyPath")}
        </MenuItem>
        <MenuItem
          testID={`${rootId}-ctx-copy-rel-path`}
          icon="copy"
          onSelect={() =>
            props.onCopyPath(
              normalizeRelPath(relPath),
              t("workspace.fileActions.relativePathCopiedLabel"),
            )
          }
        >
          {t("workspace.fileActions.copyRelativePath")}
        </MenuItem>
        <MenuSeparator />
        {editors.map((editor) => (
          <MenuItem
            testID={`${rootId}-ctx-open-in-${editor.id}`}
            icon="external-link"
            disabled={!props.canUseNativePathActions()}
            onSelect={() => props.onNativePathAction(relPath, "open")}
          >
            {t("workspace.fileActions.openIn", { target: editor.label })}
          </MenuItem>
        ))}
        <MenuItem
          testID={`${rootId}-ctx-open-default`}
          icon="external-link"
          disabled={!props.canUseNativePathActions()}
          onSelect={() => props.onNativePathAction(relPath, "open")}
        >
          {t("workspaceHeader.openInDefaultApp")}
        </MenuItem>
        <MenuItem
          testID={`${rootId}-ctx-reveal-file-manager`}
          icon="folder-open"
          disabled={!props.canUseNativePathActions()}
          onSelect={() => props.onNativePathAction(relPath, "reveal")}
        >
          {props.revealTargetLabel()}
        </MenuItem>
        {!entry.folder ? (
          <MenuItem
            testID={`${rootId}-ctx-download`}
            icon="download"
            onSelect={() => props.onDownload(relPath)}
          >
            {t("explorer.files.download")}
          </MenuItem>
        ) : null}
        <MenuItem
          testID={`${rootId}-ctx-upload`}
          icon="upload"
          onSelect={props.onOpenUpload}
        >
          {t("explorer.files.upload")}
        </MenuItem>
        <MenuSeparator />
        <MenuItem
          testID={`${rootId}-ctx-rename`}
          icon="pencil"
          onSelect={() => props.onRename(relPath, entry.label)}
        >
          {t("explorer.files.rename")}
        </MenuItem>
        <MenuItem
          testID={`${rootId}-ctx-duplicate`}
          icon="copy-plus"
          onSelect={() => props.onDuplicate(relPath)}
        >
          {t("explorer.files.duplicate")}
        </MenuItem>
        <MenuSeparator />
        <MenuItem
          testID={`${rootId}-ctx-delete`}
          icon="trash"
          destructive
          onSelect={() => props.onDelete(relPath)}
        >
          {t("explorer.files.delete")}
        </MenuItem>
      </ContextMenu>
    );
  };

  return (
    <View class="min-h-0 flex-1">
      {() =>
        props.showSpinner() ? (
          <View class="flex-1 items-center justify-center gap-2 p-4">
            <Spinner />
            <Text class="text-xs text-muted-foreground">
              {t("explorer.loading")}
            </Text>
          </View>
        ) : (
          <Tree
            ref={(ref) => {
              filesTreeRef = ref;
            }}
            testID={`${props.rootId()}-files-tree`}
            class="flex-1"
            reveal={false}
            reducedMotion={props.reducedMotion}
            items={props.items()}
            expanded={props.expandedPaths()}
            selected={props.selectedPath()}
            accessibilityLabel={t("explorer.files.treeLabel")}
            emptyTitle={t("explorer.files.emptyTitle")}
            emptyDescription={t("explorer.files.emptyDesc")}
            renderItem={renderFileRow}
            onExpandedChange={({ expanded }) => props.onExpandedChange(expanded)}
            onSelectedChange={({ selected }) => props.onSelectedChange(selected)}
            onItemPress={({ id }) => {
              filesTreeRef?.focus();
              if (props.lookupEntryKind(id) === "file") {
                props.onOpenFile(id, false);
                if (focusTimer !== null) {
                  clearTimeout(focusTimer);
                }
                focusTimer = setTimeout(() => {
                  focusTimer = null;
                  if (!disposed) {
                    filesTreeRef?.focus();
                  }
                }, 0);
              }
            }}
            onAction={({ id }) => {
              if (props.lookupEntryKind(id) === "file") {
                props.onOpenFile(id, true);
              }
            }}
          />
        )
      }
    </View>
  );
}
