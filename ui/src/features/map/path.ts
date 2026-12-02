import { neighborhood } from "./layout/neighborhood";
import type { MapModel } from "./model";
import type { SceneEdge, SceneLine } from "./scene";

/**
 * The path of a hovered, focused or selected node (map layouts spec §5.3): what an object map
 * draws around it at depth 2 (spec E §7.2). Null for no id, or an id the model does not hold.
 */
export function pathOf(
  model: MapModel,
  id: string | null,
): ReadonlySet<string> | null {
  if (id === null || !model.byId.has(id)) return null;
  return new Set(neighborhood(model, id, 2));
}

/** True when one of the graph edges `e` stands for has both ends on the path (plan decision 10). */
export function edgeOnPath(e: SceneEdge, path: ReadonlySet<string>): boolean {
  if (e.members) {
    return e.members.some((m) => {
      const [from, , to] = m.split(">");
      return path.has(from) && path.has(to);
    });
  }
  return (
    (path.has(e.from) && path.has(e.to)) ||
    e.ids.filter((id) => path.has(id)).length >= 2
  );
}

/** True when the path reaches both of the line's namespaces and holds its Application, if any. */
export function lineOnPath(
  l: SceneLine,
  path: ReadonlySet<string>,
  model: MapModel,
): boolean {
  if (l.app !== null && !path.has(l.app)) return false;
  const spaces = new Set([...path].map((id) => model.byId.get(id)?.namespace));
  return spaces.has(l.namespaces[0]) && spaces.has(l.namespaces[1]);
}
