import { openPath } from "../../app/tabs/navigation";
import { useTabContext } from "../../app/tabs/TabView";
import type { ApiResourceInfo } from "../../ipc/generated/ApiResourceInfo";
import type { GraphNode } from "../../ipc/generated/GraphNode";
import { ownerTarget } from "../details/ownerLinks";
import type { MapModel } from "./model";

/**
 * The list of a node's kind with the node in its drawer, or null when it has no list: a
 * load balancer, or a kind that discovery does not list.
 */
export function nodePath(
  clusterId: string,
  node: GraphNode,
  resources: ApiResourceInfo[],
): string | null {
  if (node.plural === "") return null;
  const target = ownerTarget(
    {
      kind: node.kind,
      name: node.name,
      apiVersion: node.group === "" ? "v1" : `${node.group}/v1`,
    },
    node.namespace,
    resources,
  );
  return target === null ? null : `/cluster/${clusterId}${target}`;
}

/**
 * Opens a node of `model` in a new tab beside the map's own, as Ctrl+click on a link does.
 * A node with no list opens nothing.
 */
export function useOpenNode(
  clusterId: string,
  model: MapModel | null,
  resources: ApiResourceInfo[],
): (id: string) => void {
  const tab = useTabContext();
  return (id) => {
    const node = model?.byId.get(id);
    const path = node ? nodePath(clusterId, node, resources) : null;
    if (path !== null) openPath(path, "newTab", { fromTab: tab?.tabId });
  };
}
