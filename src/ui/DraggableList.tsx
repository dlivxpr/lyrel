import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Icon } from "./icons";
import { IconButton } from "./controls";

export interface DraggableListItem {
  readonly id: string;
}

export interface DraggableListProps<T extends DraggableListItem> {
  readonly items: readonly T[];
  readonly renderItem: (item: T, index: number) => JSX.Element;
  readonly onReorder: (event: { items: T[]; from: number; to: number }) => void;
  readonly accessibilityLabel: string;
  readonly testID?: string;
}

/** Reorders identified rows by pointer drag or accessible move-up/down actions. */
export function DraggableList<T extends DraggableListItem>(props: DraggableListProps<T>): JSX.Element {
  const move = (from: number, to: number) => {
    const items = props.items.slice();
    if (from === to || from < 0 || to < 0 || from >= items.length || to >= items.length) return;
    const [item] = items.splice(from, 1);
    items.splice(to, 0, item);
    props.onReorder({ items, from, to });
  };
  const moveById = (id: string, to: number) => {
    const from = props.items.findIndex((candidate) => candidate.id === id);
    move(from, to);
  };
  return <View testID={props.testID} accessibilityLabel={props.accessibilityLabel} class="gap-1">
    <Each of={props.items} key={(item) => item.id}>
      {(item, rowIndex) => {
        const id = () => item().id;
        const index = () => rowIndex();
        return <View
          testID={props.testID ? `${props.testID}-${id()}` : undefined}
          accessibilityLabel={t("ui.draggable.position", { id: id(), position: index() + 1 })}
          dragValue={id()}
          canDrop={(value) => typeof value === "string" && value !== id()}
          onDrop={({ value, y, height }) => {
            if (typeof value !== "string") return;
            const from = props.items.findIndex((candidate) => candidate.id === value);
            const insertion = y < height / 2 ? index() : index() + 1;
            const to = from < insertion ? insertion - 1 : insertion;
            move(from, to);
          }}
          class="group flex-row items-center gap-2 rounded-md border border-border bg-card px-2 py-1 data-dragging:opacity-50 data-drag-over:bg-accent"
        >
          <Icon name="layers" size="sm" tone="muted-foreground" accessibilityLabel={t("ui.draggable.move", { id: id() })} />
          <View class="min-w-0 flex-1">{props.renderItem(item(), index())}</View>
          <IconButton icon="chevron-up" accessibilityLabel={t("ui.draggable.moveUp", { id: id() })} size="sm" disabled={index() === 0} onPress={() => moveById(id(), index() - 1)} />
          <IconButton icon="chevron-down" accessibilityLabel={t("ui.draggable.moveDown", { id: id() })} size="sm" disabled={index() === props.items.length - 1} onPress={() => moveById(id(), index() + 1)} />
        </View>;
      }}
    </Each>
  </View>;
}
