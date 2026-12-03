import type { Pt, Scene, SceneEdge } from "../scene";
import type { Positions } from "./geometry";
import {
  type GroupedInput,
  type GroupedLayout,
  layoutGrouped,
  type Room,
} from "./groupedLayout";
import { moveGrouped } from "./groupedMoves";
import { atRest, groupedRouter } from "./groupedRoutes";
import { toScene } from "./partsBuilder";
import { finishScene, graphEdges } from "./partsEdges";
import { Ports } from "./route";

/** A channel of the layout: a line routes run along, the span it covers and its width as laid out. */
export interface Channel {
  key: string;
  /** `v`: a vertical line at x `c`; `h`: a horizontal line at y `c`. */
  axis: "v" | "h";
  c: number;
  lo: number;
  hi: number;
  width: number;
}

/** Every channel of `layout` (decision D7), keyed as `Room` keys them. */
export function channels(layout: GroupedLayout): Channel[] {
  const w = layout.widths;
  const out: Channel[] = [];
  const e = layout.extent;
  const [right, bottom] = [e.x + e.w, e.y + e.h];
  out.push({
    key: "lane",
    axis: "v",
    c: layout.lane,
    lo: e.y,
    hi: bottom,
    width: w.lane,
  });
  if (layout.boxes["strip:cluster"])
    out.push({
      key: "strip",
      axis: "h",
      c: layout.stripChannel,
      lo: e.x,
      hi: right,
      width: w.strip,
    });
  layout.shelves.forEach((y, i) => {
    out.push({
      key: `shelf:${i}`,
      axis: "h",
      c: y,
      lo: layout.lane,
      hi: right,
      width: w[`shelf:${i}`],
    });
  });
  for (const s of layout.slots)
    out.push({
      key: "slot",
      axis: "v",
      c: s.x,
      lo: s.lo,
      hi: s.hi,
      width: w.slot,
    });
  for (const g of Object.values(layout.grids)) {
    const b = layout.boxes[g.frame];
    g.gaps.forEach((x, i) => {
      const key = `gap:${g.frame}:${i}`;
      out.push({ key, axis: "v", c: x, lo: b.y, hi: b.y + b.h, width: w[key] });
    });
    const key = `top:${g.frame}`;
    out.push({
      key,
      axis: "h",
      c: g.top,
      lo: b.x,
      hi: b.x + b.w,
      width: w[key],
    });
  }
  for (const a of Object.values(layout.argos)) {
    const b = layout.boxes[a.frame];
    const [m, s] = [`margin:${a.frame}`, `astrip:${a.frame}`];
    out.push({
      key: m,
      axis: "v",
      c: a.margin,
      lo: b.y,
      hi: b.y + b.h,
      width: w[m],
    });
    out.push({
      key: s,
      axis: "h",
      c: a.strip,
      lo: b.x,
      hi: b.x + b.w,
      width: w[s],
    });
  }
  return out;
}

/** The width a channel needs for `runs` lanes: 4 px a lane, and 8 px off the items on each side. */
export const needFor = (runs: number) => 4 * runs + 16;

/**
 * How many lanes each channel's rest edges need at most at one point, by key: the most of any
 * channel of that key. Runs of one class that share an end may share a lane (as `nudge` lets
 * them), so each such group counts once over its span.
 */
export function channelDepths(
  layout: GroupedLayout,
  edges: readonly SceneEdge[],
): Map<string, number> {
  const all = channels(layout);
  // By channel instance: the slots share one key (and one width) but each has its own runs.
  const runs = new Map<number, { lo: number; hi: number; tags: string[] }[]>();
  for (const e of edges) {
    if (!e.rest || !e.pts) continue;
    const tags = (e.ends ?? [e.from, e.to]).map((k) => `${e.style}|${k}`);
    for (let i = 1; i < e.pts.length; i++) {
      const [p, q] = [e.pts[i - 1], e.pts[i]];
      const axis = Math.abs(p[0] - q[0]) < 0.05 ? "v" : "h";
      const [c, a, b] = axis === "v" ? [p[0], p[1], q[1]] : [p[1], p[0], q[0]];
      all.forEach((ch, at) => {
        if (ch.axis !== axis || Math.abs(ch.c - c) > 0.05) return;
        const lo = Math.max(ch.lo, Math.min(a, b));
        const hi = Math.min(ch.hi, Math.max(a, b));
        if (hi - lo <= 0.5) return;
        const list = runs.get(at) ?? [];
        list.push({ lo, hi, tags });
        runs.set(at, list);
      });
    }
  }
  const out = new Map<string, number>();
  for (const [at, list] of runs) {
    const key = all[at].key;
    // Runs that share a tag and overlap merge into one lane over their joint span.
    const groups: { lo: number; hi: number; tags: Set<string> }[] = [];
    for (const r of [...list].sort((x, y) => x.lo - y.lo)) {
      const g = groups.find(
        (x) =>
          r.tags.some((t) => x.tags.has(t)) && r.lo <= x.hi && r.hi >= x.lo,
      );
      if (g) {
        g.lo = Math.min(g.lo, r.lo);
        g.hi = Math.max(g.hi, r.hi);
        for (const t of r.tags) g.tags.add(t);
      } else groups.push({ lo: r.lo, hi: r.hi, tags: new Set(r.tags) });
    }
    const marks = groups.flatMap((g): [number, number][] => [
      [g.lo, 1],
      [g.hi, -1],
    ]);
    marks.sort((x, y) => x[0] - y[0] || x[1] - y[1]);
    let now = 0;
    let most = 0;
    for (const [, step] of marks) {
      now += step;
      most = Math.max(most, now);
    }
    out.set(key, Math.max(out.get(key) ?? 0, most));
  }
  return out;
}

/** The channels whose rest edges need more lanes than their width holds. */
export function overCapacity(
  layout: GroupedLayout,
  edges: readonly SceneEdge[],
): string[] {
  const depth = channelDepths(layout, edges);
  return [...depth]
    .filter(([key, d]) => needFor(d) > (layout.widths[key] ?? 0) + 0.5)
    .map(([key, d]) => `${key} needs ${needFor(d)}, has ${layout.widths[key]}`);
}

/** Grouped's edges on `layout`: every graph edge routed, at rest but for decision D6's. */
export function groupedEdges(
  input: GroupedInput,
  layout: GroupedLayout,
): SceneEdge[] {
  const route = groupedRouter(layout);
  const ports = new Ports();
  // Routes that leave their frame ask for their ports first: they take a side's middle, and a
  // route between neighbours in one frame, which arrives level, takes the side's next port.
  graphEdges(
    input,
    layout,
    ports,
    () => true,
    (a, b, p, cls) =>
      oneGrid(layout, a.end.key, b.end.key) ? [] : route(a, b, p, cls),
  );
  const edges = graphEdges(input, layout, ports, () => true, route);
  for (const e of edges) e.rest = atRest(layout, e.rel, e.from, e.to);
  return edges;
}

/** Whether the drawn keys `a` and `b` sit in one namespace frame's columns. */
function oneGrid(layout: GroupedLayout, a: string, b: string): boolean {
  const pa = layout.places[a];
  const pb = layout.places[b];
  return pa?.kind === "cell" && pb?.kind === "cell" && pa.grid === pb.grid;
}

/** How many times the layout widens its channels before it settles. */
const PASSES = 4;

/**
 * Grouped's layout and edges (decision D7): every edge routed, and the channels widened until
 * each holds the lanes its rest edges need (spec §5.7: no edge on another), at most `PASSES` times.
 */
export function routeGrouped(input: GroupedInput): {
  layout: GroupedLayout;
  edges: SceneEdge[];
} {
  const room = new Map<string, number>();
  let layout = layoutGrouped(input, room as Room);
  let edges = groupedEdges(input, layout);
  for (let pass = 0; pass < PASSES; pass++) {
    let grew = false;
    for (const [key, d] of channelDepths(layout, edges)) {
      const need = needFor(d);
      if (need > (layout.widths[key] ?? 0) + 0.5) {
        room.set(key, Math.max(room.get(key) ?? 0, need));
        grew = true;
      }
    }
    if (!grew) break;
    layout = layoutGrouped(input, room);
    edges = groupedEdges(input, layout);
  }
  return { layout, edges };
}

/**
 * Grouped's scene (map layouts spec §8): the settled layout and edges of `rest`, with the units in
 * `moved` moved by hand and their edges routed again (no channel widens for a move), then the
 * nudge that spreads the runs. A drag on a big scene may leave the nudge out (`nudge` false) until
 * the pointer is up. `rest` is kept as it is, so a caller can keep it between moves.
 */
export function groupedScene(
  input: GroupedInput,
  rest: { layout: GroupedLayout; edges: SceneEdge[] } = routeGrouped(input),
  moved: Positions = {},
  nudge = true,
): Scene {
  const layout = moveGrouped(rest.layout, moved);
  if (layout !== rest.layout) {
    const edges = groupedEdges(input, layout);
    return nudge ? finishScene(layout, edges, []) : toScene(layout, edges);
  }
  const edges = rest.edges.map((e) => ({
    ...e,
    pts: e.pts?.map(([x, y]): Pt => [x, y]),
  }));
  return finishScene(structuredClone(layout), edges, []);
}
