import { mount, Overlay, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button, IconButton } from "../controls";
import { MotionPreferenceContext } from "../controls/styles";
import { currentDensity } from "../density";
import { Avatar } from "./Avatar";
import { Badge } from "./Badge";
import {
  DataTable,
  type DataTableColumn,
  type DataTableRef,
  type DataTableSelection,
  type DataTableSort,
} from "./DataTable";
import { Empty } from "./Empty";
import { ListItem } from "./ListItem";
import { Separator } from "./Separator";
import { Skeleton } from "./Skeleton";
import { Spinner } from "./Spinner";
import { StatusPill } from "./StatusPill";
import { Surface } from "./Surface";
import { createToastQueue, Toast, ToastStack } from "./Toast";
import { Tree, type TreeItem, type TreeRef } from "./Tree";

const TABLE_COLUMNS: DataTableColumn[] = [
  { key: "name", title: "Workspace", sortable: true, width: 180, grow: 1 },
  { key: "status", title: "Status", sortable: true, width: 120 },
  { key: "lines", title: "Lines", sortable: true, align: "end", width: 90 },
];

const TABLE_DATA = [
  { name: "alpha", status: "Active", lines: 42 },
  { name: "beta", status: "Pending", lines: 18 },
  { name: "gamma", status: "Synced", lines: 95 },
];

const TREE_ITEMS: TreeItem[] = [
  {
    id: "src",
    label: "src",
    children: [
      { id: "src/app.tsx", label: "app.tsx" },
      { id: "src/index.ts", label: "index.ts" },
    ],
  },
  { id: "readme.md", label: "readme.md" },
];

function FeedbackDataFixture() {
  const avatarStatus = signal<string>("none");
  const emptyActions = signal(0);
  const reduced = signal(false);
  const listSelected = signal("row-1");
  const listActionHits = signal(0);
  const queue = createToastQueue({ limit: 3, defaultTimeout: null, reducedMotion: reduced });
  const tableMode = signal<"data" | "empty" | "loading">("data");
  const tableSort = signal<DataTableSort | null>(null);
  const tableSelection = signal<DataTableSelection | null>({ row: 0 });
  const tableActivated = signal<number | null>(null);
  const treeExpanded = signal<string[]>([]);
  const treeSelected = signal<string | null>("src");
  const treeActionId = signal<string>("none");
  const treeEmpty = signal(false);
  let tableRef: DataTableRef | null = null;
  let treeRef: TreeRef | null = null;

  const sortedData = () => {
    if (tableMode() === "empty") return [];
    const s = tableSort();
    const copy = [...TABLE_DATA];
    if (!s) return copy;
    const dir = s.direction === "descending" ? -1 : 1;
    const key = s.key as keyof (typeof TABLE_DATA)[number];
    copy.sort((a, b) => {
      const av = a[key];
      const bv = b[key];
      if (typeof av === "number" && typeof bv === "number") return (av - bv) * dir;
      return String(av).localeCompare(String(bv)) * dir;
    });
    return copy;
  };

  return (
    <MotionPreferenceContext.Provider value={reduced}>
      <Scroll testID="feedback-scroll" class="flex-1 bg-background" fadingEdgeLength={12}>
        <View class="gap-4 p-4">
          <Surface testID="surface-card" variant="card" bordered padded>
            <View class="flex-row flex-wrap items-center gap-2">
              <Badge testID="badge-default" variant="default">Default</Badge>
              <Badge testID="badge-secondary" variant="secondary">Secondary</Badge>
              <Badge testID="badge-outline" variant="outline">Outline</Badge>
              <Badge testID="badge-success" variant="success">Success</Badge>
              <Badge testID="badge-warning" variant="warning">Warning</Badge>
              <Badge testID="badge-info" variant="info">Info</Badge>
              <Badge testID="badge-destructive" variant="destructive" size="sm">Error</Badge>
            </View>
          </Surface>

          <Surface testID="surface-muted" variant="muted" padded radius="lg">
            <View class="flex-row flex-wrap items-center gap-2">
              <StatusPill testID="pill-success" tone="success" dot>Connected</StatusPill>
              <StatusPill testID="pill-warning" tone="warning" icon="alert-triangle">Pending</StatusPill>
              <StatusPill testID="pill-info" tone="info">Syncing</StatusPill>
              <StatusPill testID="pill-destructive" tone="destructive">Offline</StatusPill>
              <StatusPill testID="pill-muted" tone="muted">Idle</StatusPill>
              <StatusPill testID="pill-mode-planning" mode="planning" dot>Planning</StatusPill>
              <StatusPill testID="pill-mode-moderate" mode="moderate" dot>Moderate</StatusPill>
              <StatusPill testID="pill-mode-dangerous" mode="dangerous" dot>Dangerous</StatusPill>
            </View>
          </Surface>

          <Separator testID="sep-horizontal" orientation="horizontal" />
          <View class="h-11 flex-row items-center gap-3">
            <Avatar
              testID="avatar-initials"
              name="Ada Lovelace"
              size="md"
              onStatusChange={({ status }) => avatarStatus.set(status)}
            />
            <Separator testID="sep-vertical" orientation="vertical" />
            <Avatar testID="avatar-sm" name="Grace Hopper" size="sm" />
            <Avatar testID="avatar-lg" name="Alan Turing" size="lg" />
            <Text testID="avatar-status" class="text-xs text-muted-foreground">
              {`AvatarStatus: ${avatarStatus()}`}
            </Text>
          </View>

          <View class="gap-1">
            <ListItem
              testID="list-row-1"
              title="Explorer row"
              description="Workspace item"
              selected={listSelected() === "row-1"}
              onPress={() => listSelected.set("row-1")}
              actions={
                <IconButton
                  testID="list-row-1-copy"
                  icon="copy"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel="Copy explorer row"
                  onPress={() => listActionHits.update((c) => c + 1)}
                />
              }
            />
            <ListItem
              testID="list-row-2"
              title="Disabled row"
              disabled
              onPress={() => listSelected.set("row-2")}
            />
            <Text testID="list-status" class="text-xs text-muted-foreground">
              {`ListSelected: ${listSelected()} | Actions: ${listActionHits()}`}
            </Text>
          </View>

          <View class="flex-row flex-wrap gap-2">
            <Button
              testID="btn-show-toast"
              variant="primary"
              size="sm"
              onPress={() =>
                queue.show({
                  id: "toast-ok",
                  variant: "success",
                  title: "Saved workspace",
                  description: "Changes synced locally.",
                  dismissLabel: "Dismiss saved toast",
                })
              }
            >
              Show toast
            </Button>
            <Button
              testID="btn-show-error-toast"
              variant="destructive"
              size="sm"
              onPress={() =>
                queue.show({
                  id: "toast-err",
                  variant: "destructive",
                  title: "Sync error",
                  description: "Retry when daemon reconnects.",
                  dismissLabel: "Dismiss error toast",
                })
              }
            >
              Show error toast
            </Button>
            <Button
              testID="btn-dismiss-all-toasts"
              variant="outline"
              size="sm"
              onPress={() => queue.dismissAll()}
            >
              Dismiss all toasts
            </Button>
            <Button
              testID="btn-toggle-reduced"
              variant="ghost"
              size="sm"
              onPress={() => reduced.update((r) => !r)}
            >
              Toggle reduced motion
            </Button>
          </View>
          <Text testID="toast-count" class="text-xs text-muted-foreground">
            {`Toasts: ${queue.toasts().length}`}
          </Text>

          <Empty
            testID="empty-state"
            icon="folder"
            title="No workspaces yet"
            description="Create a workspace to get started."
            action={
              <Button
                testID="empty-action-btn"
                size="sm"
                variant="outline"
                onPress={() => emptyActions.update((c) => c + 1)}
              >
                {`EmptyActions: ${emptyActions()}`}
              </Button>
            }
          />

          <View class="flex-row items-center gap-3">
            <Skeleton testID="skeleton-line" width={120} height={14} />
            <Skeleton testID="skeleton-circle" shape="circle" size={32} />
            <Spinner testID="spinner-default" size="md" accessibilityLabel="Loading items" />
            <Spinner testID="spinner-reduced" size="sm" reducedMotion accessibilityLabel="Loading reduced" />
          </View>

          <View class="gap-2">
            <View class="flex-row flex-wrap gap-2">
              <Button size="sm" variant="secondary" onPress={() => tableMode.set("data")}>
                Table data
              </Button>
              <Button size="sm" variant="secondary" onPress={() => tableMode.set("empty")}>
                Table empty
              </Button>
              <Button size="sm" variant="secondary" onPress={() => tableMode.set("loading")}>
                Table loading
              </Button>
              <Button size="sm" variant="outline" onPress={() => tableRef?.focus()}>
                Focus table
              </Button>
            </View>
            <DataTable
              ref={(ref) => {
                tableRef = ref;
              }}
              testID="fixture-table"
              columns={TABLE_COLUMNS}
              data={sortedData()}
              sort={tableSort()}
              selection={tableSelection()}
              loading={tableMode() === "loading"}
              emptyTitle="No table rows"
              emptyDescription="Add a row to inspect data."
              loadingLabel="Fetching rows"
              accessibilityLabel="Workspaces table"
              onSortChange={({ sort }) => tableSort.set(sort)}
              onSelectionChange={({ selection }) => tableSelection.set(selection)}
              onRowActivate={({ row }) => tableActivated.set(row)}
              class="h-44 w-full"
            />
            <Text testID="table-status" class="text-xs text-muted-foreground">
              {`TableRow: ${tableSelection()?.row ?? "none"} | Activated: ${tableActivated() ?? "none"} | Sort: ${tableSort()?.key ?? "none"}`}
            </Text>
          </View>

          <View class="gap-2">
            <View class="flex-row flex-wrap gap-2">
              <Button size="sm" variant="outline" onPress={() => treeEmpty.update((v) => !v)}>
                Toggle tree empty
              </Button>
              <Button size="sm" variant="outline" onPress={() => treeRef?.focus()}>
                Focus tree
              </Button>
            </View>
            <Tree
              ref={(ref) => {
                treeRef = ref;
              }}
              testID="fixture-tree"
              items={treeEmpty() ? [] : TREE_ITEMS}
              expanded={treeExpanded()}
              selected={treeSelected()}
              emptyTitle="No tree files"
              emptyDescription="Directory is empty."
              accessibilityLabel="Project tree"
              onExpandedChange={({ expanded }) => treeExpanded.set(expanded)}
              onSelectedChange={({ selected }) => treeSelected.set(selected)}
              onAction={({ id }) => treeActionId.set(id)}
              class="h-44 w-full"
            />
            <Text testID="tree-status" class="text-xs text-muted-foreground">
              {`TreeSelected: ${treeSelected() ?? "none"} | Expanded: ${treeExpanded().join(",")} | Action: ${treeActionId()}`}
            </Text>
          </View>
        </View>
      </Scroll>

      <If when={queue.toasts().length > 0}>
        <Overlay
          class={
            currentDensity().family === "mobile"
              ? "pointer-events-box-none absolute inset-x-0 bottom-3 items-center"
              : "pointer-events-box-none absolute right-4 bottom-4 items-end"
          }
        >
          <ToastStack
            testID="fixture-toast-stack"
            onExpandedChange={({ expanded }) => queue.setExpanded(expanded)}
            onCancel={() => queue.dismissNewest()}
          >
            <Each of={queue.toasts()} key={(item) => item.id}>
              {(item) => (
                <Toast
                  testID={`fixture-toast-${item().id}`}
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
    </MotionPreferenceContext.Provider>
  );
}

mount(() => <Window id="feedback-data-fixture">{FeedbackDataFixture}</Window>);
