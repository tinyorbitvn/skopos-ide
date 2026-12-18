import { IconButton, Menu } from "../../design";
import { Ellipsis } from "../../design/icons";
import type { ObjectRef } from "../../ipc/generated/ObjectRef";
import { useAskAgentItem } from "../agents/askAgent";
import styles from "./ObjectActionBar.module.css";
import { DELETE_ACTION_ID, type ObjectActionItem } from "./objectActions";
import { menuItems } from "./ResourceActions";

function ActionButton(props: { item: ObjectActionItem; testId: string }) {
  const { item, testId } = props;
  const Icon = item.icon;
  return (
    <IconButton
      label={item.label}
      icon={<Icon size={16} aria-hidden="true" />}
      disabled={item.disabled}
      onClick={item.run}
      data-testid={`${testId}-action-${item.id}`}
    />
  );
}

/**
 * The drawer header's actions: an icon button for each top item, then Delete, then More
 * actions with the rest of the list: the one the row menu shows, without Delete.
 */
export function ObjectActionBar(props: {
  items: ObjectActionItem[];
  /** The object `Ask the agent` attaches; the item goes last in More actions. */
  ask?: ObjectRef | null;
  /** False when another bar in the same drawer attaches the drawer's own object. */
  attachAsk?: boolean;
  /** The prefix of the test ids, `detail` by default: `detail-actions`, `detail-action-<id>`. */
  testId?: string;
}) {
  const testId = props.testId ?? "detail";
  const askItem = useAskAgentItem(props.ask ?? null, props.attachAsk ?? true);
  const all = askItem ? [...props.items, askItem] : props.items;
  const remove = all.find((it) => it.id === DELETE_ACTION_ID);
  const items = all.filter((it) => it !== remove);
  return (
    // biome-ignore lint/a11y/useSemanticElements: a fieldset brings a border and a legend that a header toolbar does not want.
    <div
      role="group"
      aria-label="Actions"
      className={styles.bar}
      data-testid={`${testId}-actions`}
    >
      {items
        .filter((it) => it.top)
        .map((it) => (
          <ActionButton key={it.id} item={it} testId={testId} />
        ))}
      {remove ? <ActionButton item={remove} testId={testId} /> : null}
      {items.some((it) => !it.top) ? (
        <Menu
          trigger={
            <IconButton
              label="More actions"
              tooltip={false}
              icon={<Ellipsis size={16} aria-hidden="true" />}
              data-testid={`${testId}-more-actions`}
            />
          }
          items={menuItems(items)}
        />
      ) : null}
    </div>
  );
}
