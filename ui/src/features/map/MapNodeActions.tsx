import { useEffect, useRef, useState } from "react";
import { api } from "../../ipc/api";
import type { ApiResourceInfo } from "../../ipc/generated/ApiResourceInfo";
import type { GraphNode } from "../../ipc/generated/GraphNode";
import type { KubeObject } from "../../kinds/objects";
import { findResource } from "../../stores/resources";
import { DrawerObjectActions } from "../resources/DrawerObjectActions";

interface Fetched {
  /** Which cluster, resource and object `object` belongs to. */
  key: string;
  object: KubeObject | null;
}

/**
 * The whole object of a map node, read when the node is selected and again when its status
 * or facts change. The last object stays while it is read again. Null before the first answer,
 * after a first read failed, and for a node with no list (`info` undefined).
 */
function useNodeObject(
  clusterId: string,
  info: ApiResourceInfo | undefined,
  node: GraphNode,
): KubeObject | null {
  const key =
    info === undefined
      ? ""
      : `${clusterId}\n${node.group}/${node.plural}\n${node.namespace}/${node.name}`;
  const signature = `${node.status}\n${node.statusText ?? ""}\n${JSON.stringify(node.facts)}`;
  const [fetched, setFetched] = useState<Fetched>({ key: "", object: null });
  // The effect runs on `key` and `signature`; it reads the rest here.
  const latest = useRef({ clusterId, info, node });
  latest.current = { clusterId, info, node };

  // biome-ignore lint/correctness/useExhaustiveDependencies: `signature` re-reads the object.
  useEffect(() => {
    const { clusterId: cluster, info: found, node: shown } = latest.current;
    if (key === "" || found === undefined) return;
    // Only the answer to the latest read is kept.
    let current = true;
    api
      .resourceGet(
        cluster,
        found.resource,
        shown.namespace === "" ? null : shown.namespace,
        shown.name,
      )
      .then(
        (value) => {
          if (current) setFetched({ key, object: value as KubeObject });
        },
        () => {
          if (current) {
            setFetched((f) => (f.key === key ? f : { key, object: null }));
          }
        },
      );
    return () => {
      current = false;
    };
  }, [key, signature]);

  return fetched.key === key ? fetched.object : null;
}

/**
 * The drawer's actions for the node selected on the drawer's resource map: Edit YAML, the
 * kind's actions, Delete and More actions, as the drawer's header shows them for its own
 * object. They show once the object is read. A load balancer, a kind discovery does not list
 * and an object that cannot be read have none. The bar leaves the drawer's own object to the
 * agent, and its test ids start with `map-card`.
 */
export function MapNodeActions({
  clusterId,
  node,
  resources,
}: {
  clusterId: string;
  node: GraphNode;
  resources: ApiResourceInfo[];
}) {
  const info =
    node.plural === ""
      ? undefined
      : findResource(resources, node.group, node.plural);
  const object = useNodeObject(clusterId, info, node);
  if (info === undefined || object === null) return null;
  return (
    <DrawerObjectActions
      clusterId={clusterId}
      info={info}
      object={object}
      attachAsk={false}
      testId="map-card"
    />
  );
}
