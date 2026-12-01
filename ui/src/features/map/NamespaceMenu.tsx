import { Ellipsis } from "../../design/icons";
import { Menu, type MenuItem } from "../../design/Menu";
import styles from "./NamespaceMenu.module.css";
import type { RoleAction } from "./namespaceRoles";
import type { Box } from "./scene";

/**
 * A namespace header's `Namespace actions` menu (map layouts spec §5.5), placed in scene
 * coordinates inside `ArchOverlay`.
 */
export function NamespaceMenu(props: {
  namespace: string;
  /** True when one of the cluster's two lists holds the name. */
  listed: boolean;
  box: Box;
  onAction(namespace: string, action: RoleAction): void;
}) {
  const choose = (action: RoleAction) => () =>
    props.onAction(props.namespace, action);
  const items: MenuItem[] = [
    {
      id: "treat-platform",
      label: "Treat as platform",
      onSelect: choose("platform"),
    },
    {
      id: "treat-application",
      label: "Treat as application",
      onSelect: choose("application"),
    },
    ...(props.listed
      ? [
          {
            id: "default-rule",
            label: "Use the default rule",
            onSelect: choose("default"),
          },
        ]
      : []),
  ];
  const b = props.box;
  return (
    <Menu
      trigger={
        <button
          type="button"
          className={styles.trigger}
          data-testid="map-namespace-menu"
          data-namespace={props.namespace}
          aria-label="Namespace actions"
          title="Namespace actions"
          style={{ left: b.x, top: b.y, width: b.w, height: b.h }}
        >
          <Ellipsis size={14} aria-hidden="true" />
        </button>
      }
      items={items}
    />
  );
}
