import type { Scene } from "../scene";
import { type LanesInput, layoutLanes } from "./lanes";
import { finishScene, graphEdges, type Resolved } from "./partsEdges";
import { Ports } from "./route";

/**
 * Lanes' scene (map layouts spec §7): every graph edge routed; at rest only the edges whose two
 * ends sit in one band (decision 5). Edges to the strip and between bands draw on the path.
 */
export function lanesScene(input: LanesInput): Scene {
  const layout = layoutLanes(input);
  const atRest = (a: Resolved, b: Resolved) =>
    a.container !== null && a.container === b.container;
  return finishScene(
    layout,
    graphEdges(input, layout, new Ports(), atRest),
    [],
  );
}
