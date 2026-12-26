import { Overlay, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, IconButton } from "../controls";
import {
  Avatar,
  Badge,
  createToastQueue,
  DataTable,
  Empty,
  ListItem,
  Separator,
  Skeleton,
  Spinner,
  StatusPill,
  Surface,
  Toast,
  ToastStack,
  Tree,
  type DataTableColumn,
  type DataTableSelection,
  type DataTableSort,
  type ToastVariant,
  type TreeItem,
} from "../data";
import { currentDensity } from "../density";
import { Icon } from "../icons";

interface GalleryWorkspaceRow {
  name: string;
  status: string;
  mode: string;
  lines: number;
}

function galleryTableRows(): GalleryWorkspaceRow[] {
  return [
    {
      name: "lyrel-shell",
      status: t("gallery.feedbackDataGallery.tableStatusActive"),
      mode: t("gallery.modes.planning"),
      lines: 142,
    },
    {
      name: "lyrel-protocol",
      status: t("gallery.feedbackDataGallery.tableStatusSynced"),
      mode: t("gallery.modes.moderate"),
      lines: 88,
    },
    {
      name: "lyrel-crypto",
      status: t("gallery.feedbackDataGallery.tableStatusPending"),
      mode: t("gallery.modes.planning"),
      lines: 36,
    },
    {
      name: "lyrel-native",
      status: t("gallery.feedbackDataGallery.tableStatusWarning"),
      mode: t("gallery.modes.dangerous"),
      lines: 215,
    },
  ];
}

const GALLERY_TREE_ITEMS: TreeItem[] = [
  {
    id: "src",
    label: "src",
    children: [
      {
        id: "src/ui",
        label: "ui",
        children: [
          { id: "src/ui/index.ts", label: "index.ts" },
          { id: "src/ui/density.ts", label: "density.ts" },
          {
            id: "src/ui/data",
            label: "data",
            children: [
              { id: "src/ui/data/Toast.tsx", label: "Toast.tsx" },
              { id: "src/ui/data/DataTable.tsx", label: "DataTable.tsx" },
              { id: "src/ui/data/Tree.tsx", label: "Tree.tsx" },
            ],
          },
        ],
      },
    ],
  },
  {
    id: "locales",
    label: "locales",
    children: [
      { id: "locales/en.yml", label: "en.yml" },
      { id: "locales/zh-CN.yml", label: "zh-CN.yml" },
    ],
  },
  { id: "Cargo.toml", label: "Cargo.toml" },
];

/**
 * Interactive showcase of all 12 Slice 0 feedback, surface, and data
 * collection controls inside the UI Gallery.
 */
export function FeedbackDataSection(): JSX.Element {
  const queue = createToastQueue({ limit: 4, defaultTimeout: 4000 });
  const selectedRowId = signal("row-1");
  const listActionCount = signal(0);
  const tableMode = signal<"data" | "empty" | "loading">("data");
  const tableSort = signal<DataTableSort | null>(null);
  const tableSelection = signal<DataTableSelection | null>({ row: 0 });
  const treeExpanded = signal<string[]>(["src", "src/ui"]);
  const treeSelected = signal<string | null>("src/ui/index.ts");
  const treeEmpty = signal(false);

  const columns = (): DataTableColumn[] => [
    { key: "name", title: t("gallery.feedbackDataGallery.tableColName"), sortable: true, width: 160, grow: 1 },
    { key: "status", title: t("gallery.feedbackDataGallery.tableColStatus"), sortable: true, width: 110 },
    { key: "mode", title: t("gallery.feedbackDataGallery.tableColMode"), sortable: true, width: 110 },
    { key: "lines", title: t("gallery.feedbackDataGallery.tableColLines"), sortable: true, align: "end", width: 88 },
  ];

  const sortedRows = (): GalleryWorkspaceRow[] => {
    if (tableMode() === "empty") return [];
    const activeSort = tableSort();
    const copy = galleryTableRows();
    if (!activeSort) return copy;
    const dir = activeSort.direction === "descending" ? -1 : 1;
    const key = activeSort.key as keyof GalleryWorkspaceRow;
    copy.sort((a, b) => {
      const av = a[key];
      const bv = b[key];
      if (typeof av === "number" && typeof bv === "number") return (av - bv) * dir;
      return String(av).localeCompare(String(bv)) * dir;
    });
    return copy;
  };

  const pushSampleToast = (variant: ToastVariant) => {
    const copyMap: Record<ToastVariant, { title: string; description: string }> = {
      default: {
        title: t("gallery.feedbackDataGallery.toastTitleDefault"),
        description: t("gallery.feedbackDataGallery.toastDescDefault"),
      },
      success: {
        title: t("gallery.feedbackDataGallery.toastTitleSuccess"),
        description: t("gallery.feedbackDataGallery.toastDescSuccess"),
      },
      warning: {
        title: t("gallery.feedbackDataGallery.toastTitleWarning"),
        description: t("gallery.feedbackDataGallery.toastDescWarning"),
      },
      info: {
        title: t("gallery.feedbackDataGallery.toastTitleInfo"),
        description: t("gallery.feedbackDataGallery.toastDescInfo"),
      },
      destructive: {
        title: t("gallery.feedbackDataGallery.toastTitleDestructive"),
        description: t("gallery.feedbackDataGallery.toastDescDestructive"),
      },
    };
    const copy = copyMap[variant];
    queue.show({
      variant,
      title: copy.title,
      description: copy.description,
      dismissLabel: t("gallery.feedbackDataGallery.toastDismissLabel"),
    });
  };

  const overlayAlignClass = () =>
    currentDensity().family === "mobile"
      ? "pointer-events-box-none absolute inset-x-0 bottom-3 items-center"
      : "pointer-events-box-none absolute right-4 bottom-4 items-end";

  return (
    <View testID="gallery-feedback-data-section" class="gap-3">
      <Text role="header" class="text-sm font-semibold text-foreground">
        {t("gallery.sections.feedbackData")}
      </Text>

      <Surface bordered padded class="gap-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.feedbackDataGallery.toastHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID="gallery-toast-trigger-default"
            variant="secondary"
            size="sm"
            onPress={() => pushSampleToast("default")}
          >
            {t("gallery.feedbackDataGallery.toastDefault")}
          </Button>
          <Button
            testID="gallery-toast-trigger-success"
            variant="outline"
            size="sm"
            onPress={() => pushSampleToast("success")}
          >
            {t("gallery.feedbackDataGallery.toastSuccess")}
          </Button>
          <Button
            testID="gallery-toast-trigger-warning"
            variant="outline"
            size="sm"
            onPress={() => pushSampleToast("warning")}
          >
            {t("gallery.feedbackDataGallery.toastWarning")}
          </Button>
          <Button
            testID="gallery-toast-trigger-info"
            variant="outline"
            size="sm"
            onPress={() => pushSampleToast("info")}
          >
            {t("gallery.feedbackDataGallery.toastInfo")}
          </Button>
          <Button
            testID="gallery-toast-trigger-destructive"
            variant="destructive"
            size="sm"
            onPress={() => pushSampleToast("destructive")}
          >
            {t("gallery.feedbackDataGallery.toastDestructive")}
          </Button>
          <Button
            testID="gallery-toast-dismiss-all"
            variant="ghost"
            size="sm"
            onPress={() => queue.dismissAll()}
          >
            {t("gallery.feedbackDataGallery.toastDismissAll")}
          </Button>
        </View>
      </Surface>

      <Surface bordered padded class="gap-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.feedbackDataGallery.badgesHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-2">
          <Badge variant="default">{t("gallery.feedbackDataGallery.badgeDefault")}</Badge>
          <Badge variant="secondary">{t("gallery.feedbackDataGallery.badgeSecondary")}</Badge>
          <Badge variant="outline">{t("gallery.feedbackDataGallery.badgeOutline")}</Badge>
          <Badge variant="success">{t("gallery.feedbackDataGallery.badgeSuccess")}</Badge>
          <Badge variant="warning">{t("gallery.feedbackDataGallery.badgeWarning")}</Badge>
          <Badge variant="info">{t("gallery.feedbackDataGallery.badgeInfo")}</Badge>
          <Badge variant="destructive">{t("gallery.feedbackDataGallery.badgeDestructive")}</Badge>
          <Badge variant="success" size="sm">SM</Badge>
        </View>
        <Separator />
        <View class="flex-row flex-wrap items-center gap-2">
          <StatusPill tone="success" dot>{t("gallery.feedbackDataGallery.pillConnected")}</StatusPill>
          <StatusPill tone="warning" icon="alert-triangle">{t("gallery.feedbackDataGallery.pillPending")}</StatusPill>
          <StatusPill tone="info" dot>{t("gallery.feedbackDataGallery.pillSyncing")}</StatusPill>
          <StatusPill tone="destructive" icon="alert-circle">{t("gallery.feedbackDataGallery.pillOffline")}</StatusPill>
          <StatusPill tone="muted">{t("gallery.feedbackDataGallery.pillIdle")}</StatusPill>
          <StatusPill mode="planning" dot>{t("gallery.modes.planning")}</StatusPill>
          <StatusPill mode="moderate" dot>{t("gallery.modes.moderate")}</StatusPill>
          <StatusPill mode="dangerous" dot>{t("gallery.modes.dangerous")}</StatusPill>
        </View>
      </Surface>

      <Surface bordered padded class="gap-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.feedbackDataGallery.surfacesHeading")}
        </Text>
        <View class="flex-row flex-wrap gap-2">
          <Surface variant="card" bordered padded class="min-w-28 flex-1">
            <Text class="text-xs text-card-foreground">{t("gallery.feedbackDataGallery.surfaceCard")}</Text>
          </Surface>
          <Surface variant="muted" bordered padded class="min-w-28 flex-1">
            <Text class="text-xs text-muted-foreground">{t("gallery.feedbackDataGallery.surfaceMuted")}</Text>
          </Surface>
          <Surface variant="popover" bordered padded class="min-w-28 flex-1">
            <Text class="text-xs text-popover-foreground">{t("gallery.feedbackDataGallery.surfacePopover")}</Text>
          </Surface>
          <Surface variant="sidebar" bordered padded class="min-w-28 flex-1">
            <Text class="text-xs text-sidebar-foreground">{t("gallery.feedbackDataGallery.surfaceSidebar")}</Text>
          </Surface>
        </View>
        <View class="h-11 flex-row items-center gap-3">
          <Avatar name="Ada Lovelace" size="sm" />
          <Separator orientation="vertical" />
          <Avatar name="Grace Hopper" size="md" />
          <Separator orientation="vertical" />
          <Avatar name="Alan Turing" size="lg" />
        </View>
      </Surface>

      <Surface bordered padded class="gap-2">
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("gallery.feedbackDataGallery.listHeading")}
          </Text>
          <Text class="text-xs text-muted-foreground tabular-nums">
            {t("gallery.feedbackDataGallery.listActionCount", { count: listActionCount() })}
          </Text>
        </View>
        <ListItem
          testID="gallery-list-item-1"
          title={t("gallery.feedbackDataGallery.listRowPrimary")}
          description={t("gallery.feedbackDataGallery.listRowPrimaryDesc")}
          selected={selectedRowId() === "row-1"}
          leading={<Icon name="folder" size="sm" tone="muted-foreground" />}
          trailing={<StatusPill tone="success" size="sm" dot>{t("gallery.feedbackDataGallery.pillConnected")}</StatusPill>}
          actions={
            <IconButton
              icon="copy"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("gallery.feedbackDataGallery.listActionLabel")}
              onPress={() => listActionCount.update((c) => c + 1)}
            />
          }
          onPress={() => selectedRowId.set("row-1")}
        />
        <Separator />
        <ListItem
          testID="gallery-list-item-2"
          title={t("gallery.feedbackDataGallery.listRowSecondary")}
          description={t("gallery.feedbackDataGallery.listRowSecondaryDesc")}
          selected={selectedRowId() === "row-2"}
          leading={<Icon name="terminal" size="sm" tone="muted-foreground" />}
          actions={
            <Button
              size="sm"
              variant="outline"
              onPress={() => listActionCount.update((c) => c + 1)}
            >
              {t("gallery.feedbackDataGallery.listActionCopy")}
            </Button>
          }
          onPress={() => selectedRowId.set("row-2")}
        />
        <Separator />
        <ListItem
          testID="gallery-list-item-disabled"
          title={t("gallery.feedbackDataGallery.listRowDisabled")}
          description={t("gallery.feedbackDataGallery.listRowDisabledDesc")}
          disabled
          leading={<Icon name="file" size="sm" tone="muted-foreground" />}
        />
      </Surface>

      <Surface bordered padded class="gap-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.feedbackDataGallery.feedbackHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-4">
          <View class="flex-1 min-w-52 gap-2">
            <Skeleton height={14} class="w-3/4" />
            <Skeleton height={12} class="w-full" />
            <View class="flex-row items-center gap-2">
              <Skeleton shape="circle" size={28} />
              <Spinner size="md" tone="primary" accessibilityLabel={t("gallery.feedbackDataGallery.spinnerLabel")} />
              <Spinner size="sm" tone="muted-foreground" reducedMotion accessibilityLabel={t("gallery.feedbackDataGallery.spinnerLabel")} />
            </View>
          </View>
          <Surface variant="muted" radius="md" class="flex-1 min-w-52">
            <Empty
              icon="sparkles"
              title={t("gallery.feedbackDataGallery.emptyTitle")}
              description={t("gallery.feedbackDataGallery.emptyDesc")}
              action={
                <Button size="sm" variant="primary" onPress={() => pushSampleToast("info")}>
                  {t("gallery.feedbackDataGallery.emptyAction")}
                </Button>
              }
            />
          </Surface>
        </View>
      </Surface>

      <Surface bordered padded class="gap-3">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("gallery.feedbackDataGallery.tableHeading")}
          </Text>
          <View class="flex-row items-center gap-1.5">
            <Button
              testID="gallery-table-mode-data"
              size="sm"
              variant="secondary"
              selected={tableMode() === "data"}
              onPress={() => tableMode.set("data")}
            >
              {t("gallery.feedbackDataGallery.tableModeData")}
            </Button>
            <Button
              testID="gallery-table-mode-empty"
              size="sm"
              variant="secondary"
              selected={tableMode() === "empty"}
              onPress={() => tableMode.set("empty")}
            >
              {t("gallery.feedbackDataGallery.tableModeEmpty")}
            </Button>
            <Button
              testID="gallery-table-mode-loading"
              size="sm"
              variant="secondary"
              selected={tableMode() === "loading"}
              onPress={() => tableMode.set("loading")}
            >
              {t("gallery.feedbackDataGallery.tableModeLoading")}
            </Button>
          </View>
        </View>

        <DataTable
          testID="gallery-data-table"
          columns={columns()}
          data={sortedRows()}
          sort={tableSort()}
          selection={tableSelection()}
          loading={tableMode() === "loading"}
          emptyTitle={t("gallery.feedbackDataGallery.tableEmptyTitle")}
          emptyDescription={t("gallery.feedbackDataGallery.tableEmptyDesc")}
          loadingLabel={t("gallery.feedbackDataGallery.tableLoadingLabel")}
          accessibilityLabel={t("gallery.feedbackDataGallery.tableHeading")}
          onSortChange={({ sort }) => tableSort.set(sort)}
          onSelectionChange={({ selection }) => tableSelection.set(selection)}
          class="h-48 w-full"
        />
        <Text class="text-xs text-muted-foreground tabular-nums">
          {t("gallery.feedbackDataGallery.tableSelectionSummary", {
            row: tableSelection()?.row !== undefined && tableSelection()?.row !== null
              ? String(tableSelection()?.row)
              : t("gallery.controlsGallery.noneValue"),
            sort: tableSort()
              ? `${tableSort()?.key}:${tableSort()?.direction ?? "ascending"}`
              : t("gallery.controlsGallery.noneValue"),
          })}
        </Text>
      </Surface>

      <Surface bordered padded class="gap-3">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("gallery.feedbackDataGallery.treeHeading")}
          </Text>
          <Button
            testID="gallery-tree-toggle-empty"
            size="sm"
            variant="outline"
            selected={treeEmpty()}
            onPress={() => treeEmpty.update((v) => !v)}
          >
            {t("gallery.feedbackDataGallery.treeEmptyToggle")}
          </Button>
        </View>

        <Tree
          testID="gallery-tree"
          items={treeEmpty() ? [] : GALLERY_TREE_ITEMS}
          expanded={treeExpanded()}
          selected={treeSelected()}
          emptyTitle={t("gallery.feedbackDataGallery.treeEmptyTitle")}
          emptyDescription={t("gallery.feedbackDataGallery.treeEmptyDesc")}
          accessibilityLabel={t("gallery.feedbackDataGallery.treeHeading")}
          onExpandedChange={({ expanded }) => treeExpanded.set(expanded)}
          onSelectedChange={({ selected }) => treeSelected.set(selected)}
          class="h-52 w-full"
        />
        <Text class="text-xs text-muted-foreground tabular-nums">
          {t("gallery.feedbackDataGallery.treeSelectionSummary", {
            selected: treeSelected() ?? t("gallery.controlsGallery.noneValue"),
            count: treeExpanded().length,
          })}
        </Text>
      </Surface>

      <If when={queue.toasts().length > 0}>
        <Overlay class={overlayAlignClass()}>
          <ToastStack
            testID="gallery-toast-stack"
            onExpandedChange={({ expanded }) => queue.setExpanded(expanded)}
            onCancel={() => queue.dismissNewest()}
          >
            <Each of={queue.toasts()} key={(item) => item.id}>
              {(item) => (
                <Toast
                  testID={`gallery-toast-${item().id}`}
                  variant={item().variant}
                  title={item().title}
                  description={item().description}
                  transitionStatus={item().status}
                  dismissLabel={item().dismissLabel}
                  onDismissRequest={() => queue.dismiss(item().id)}
                />
              )}
            </Each>
          </ToastStack>
        </Overlay>
      </If>
    </View>
  );
}
