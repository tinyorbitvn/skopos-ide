import { focusedTab, tabPath } from "../app/tabs/layout";
import { useWindowLayout } from "../stores/windowLayout";

/** The location each tab of the window shows, pane by pane. */
export function tabPaths(): string[] {
  return useWindowLayout
    .getState()
    .layout.panes.flatMap((p) => p.tabs.map((t) => tabPath(t)));
}

/** The location of the focused tab, or null in an empty window. */
export function focusedPath(): string | null {
  const tab = focusedTab(useWindowLayout.getState().layout);
  return tab === null ? null : tabPath(tab);
}
