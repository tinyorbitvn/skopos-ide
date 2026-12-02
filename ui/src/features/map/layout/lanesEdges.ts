import type { Scene, SceneEdge } from "../scene";
import { gutterFor, ITEM_RIGHT, type LanesInput, layoutLanes } from "./lanes";
import type { PartsLayout } from "./partsBuilder";
import { finishScene, graphEdges, type Resolved } from "./partsEdges";
import { Ports } from "./route";

/** Lanes' edges on `layout`, with the band (container) each edge at rest runs in. */
function routed(
  input: LanesInput,
  layout: PartsLayout,
): { edges: SceneEdge[]; load: Map<string, number> } {
  const within = new Map<string, string | null>();
  const atRest = (a: Resolved, b: Resolved) => {
    within.set(a.end.key, a.container);
    return a.container !== null && a.container === b.container;
  };
  const edges = graphEdges(input, layout, new Ports(), atRest);
  const spans = new Map<string, [number, number][]>();
  for (const e of edges) {
    if (e.rel === "manages") e.rest = false;
    const band = within.get(e.ends?.[0] ?? "");
    const ys = (e.pts ?? []).map(([, y]) => y);
    if (!e.rest || !band || ys.length === 0) continue;
    const list = spans.get(band) ?? [];
    list.push([Math.min(...ys), Math.max(...ys)]);
    spans.set(band, list);
  }
  const load = new Map([...spans].map(([band, s]) => [band, depth(s)]));
  return { edges, load };
}

/**
 * How many of a band's runs pass one height at most: the lanes its gutter needs. Each edge at
 * rest leaves its item to the right, runs up or down the gutter, and comes back to the other
 * item, so its run spans its route's heights.
 */
function depth(spans: readonly [number, number][]): number {
  const marks = spans.flatMap(([lo, hi]): [number, number][] => [
    [lo, 1],
    [hi, -1],
  ]);
  // Ends before starts at one height: runs that only touch there do not share it.
  marks.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  let now = 0;
  let most = 0;
  for (const [, step] of marks) {
    now += step;
    most = Math.max(most, now);
  }
  return most;
}

/**
 * Lanes' scene (map layouts spec §7): every graph edge routed; at rest only the edges whose two
 * ends sit in one band (decision 5). Edges to the strip and between bands draw on the path, and
 * so does every `manages` edge: the band's `Argo CD` badge stands for it at rest.
 * A band's own edges run in its right gutter, a lane of 4 px each, so a band where more of them
 * pass one height than ITEM_RIGHT holds is laid out again with a wider gutter (spec §5.7: no edge
 * on another).
 */
export function lanesScene(input: LanesInput): Scene {
  let layout = layoutLanes(input);
  let { edges, load } = routed(input, layout);
  const gutters = new Map(
    [...load]
      .map(([band, runs]) => [band, gutterFor(runs)] as const)
      .filter(([, gutter]) => gutter > ITEM_RIGHT),
  );
  if (gutters.size > 0) {
    layout = layoutLanes(input, gutters);
    ({ edges } = routed(input, layout));
  }
  return finishScene(layout, edges, []);
}
