import type { GraphRel } from "../../../ipc/generated/GraphRel";
import { linksOf } from "../model";
import {
  type Box,
  type Pt,
  type Scene,
  type SceneEdge,
  type SceneItem,
  type SceneLine,
  type SceneParts,
  styleOf,
} from "../scene";
import type { Point } from "./geometry";
import {
  GAP,
  type PartsInput,
  type PartsLayout,
  toScene,
} from "./partsBuilder";
import {
  type End,
  nudge,
  ortho,
  type Ports,
  type Routed,
  routeAcross,
  routeFromTile,
  routeInside,
  routeTiles,
  type Side,
} from "./route";

/**
 * The edges of a parts layout (Architecture, Lanes): every graph edge routed between the items,
 * squares, headers and tiles that draw its ends, one edge per owner for what all its Pods share
 * (decision 8 of the phase 2 plan), and the nudge that spreads what is drawn at rest.
 */

export interface Resolved {
  end: End;
  /** The container (card, block or band) the end sits in; null for a strip tile. */
  container: string | null;
}

/** A header spans its frame, so a route may meet it on either side. */
export const BOTH: readonly Side[] = ["R", "L"];

export function resolver(input: PartsInput, layout: PartsLayout) {
  const { parts, containerOf } = layout;
  const items = new Map(parts.items.map((i) => [i.key, i]));
  const headers = new Map(parts.headers.map((h) => [h.key, h]));
  const tiles = new Map(parts.tiles.map((t) => [t.key, t]));
  const squares = new Map(parts.squares.map((s) => [s.id, s]));
  const signs = (pod: string) =>
    new Set(
      linksOf(input.model, pod)
        .filter((l) => l.rel !== "owns")
        .map((l) => `${l.out ? ">" : "<"}${l.rel}|${l.other}`),
    );
  const common = new Map<string, Set<string>>();
  const commonOf = (owner: string) => {
    let set = common.get(owner);
    if (!set) {
      const all = (layout.strips[owner] ?? []).map(signs);
      set = new Set(
        all.length === 0
          ? []
          : [...all[0]].filter((s) => all.every((t) => t.has(s))),
      );
      common.set(owner, set);
    }
    return set;
  };
  // An item may also attach on its other side when nothing else in its frame stands beside it there.
  const byFrame = new Map<string, SceneItem[]>();
  for (const it of parts.items) {
    const list = byFrame.get(it.frame);
    if (list) list.push(it);
    else byFrame.set(it.frame, [it]);
  }
  const frameBox = new Map(parts.frames.map((f) => [f.key, f.box]));
  /** The middle of the free band under `it`: down to the next item in its frame, or the frame's edge. */
  const belowOf = (it: SceneItem): number => {
    const bottom = it.box.y + it.box.h;
    let next = Number.POSITIVE_INFINITY;
    for (const j of byFrame.get(it.frame) ?? []) {
      if (j.box.y >= bottom - 0.5) next = Math.min(next, j.box.y);
    }
    if (!Number.isFinite(next)) {
      const f = frameBox.get(it.frame);
      next = f ? f.y + f.h : bottom + GAP;
    }
    return (bottom + next) / 2;
  };
  const sideMemo = new Map<string, readonly Side[]>();
  const sidesOf = (it: SceneItem): readonly Side[] => {
    const known = sideMemo.get(it.key);
    if (known) return known;
    const b = it.box;
    const other: Side = it.side === "L" ? "R" : "L";
    const blocked = (byFrame.get(it.frame) ?? []).some(
      (j) =>
        j !== it &&
        j.box.y < b.y + b.h - 0.5 &&
        j.box.y + j.box.h > b.y + 0.5 &&
        (other === "R"
          ? j.box.x >= b.x + b.w - 0.5
          : j.box.x + j.box.w <= b.x + 0.5),
    );
    const sides: readonly Side[] = blocked ? [it.side] : [it.side, other];
    sideMemo.set(it.key, sides);
    return sides;
  };
  const ofKey = (key: string): Resolved | null => {
    const it = items.get(key);
    if (it)
      return {
        end: {
          key,
          box: it.box,
          side: it.side,
          sides: sidesOf(it),
          below: belowOf(it),
        },
        container: containerOf[key] ?? null,
      };
    const h = headers.get(key);
    if (h)
      return {
        end: { key, box: h.box, side: "R", sides: BOTH },
        container: containerOf[key] ?? h.frame,
      };
    const t = tiles.get(key);
    if (t) return { end: { key, box: t.box, side: "R" }, container: null };
    return null;
  };
  /** Where the end of an edge at `id` attaches; `sign` is the edge as `id` sees it. */
  return (id: string, sign: string): Resolved | null => {
    const sq = squares.get(id);
    if (!sq) return ofKey(parts.alias[id] ?? id);
    const owner = items.get(sq.owner);
    if (!owner) return null;
    if (commonOf(sq.owner).has(sign)) return ofKey(sq.owner);
    return {
      end: {
        key: sq.owner,
        box: owner.box,
        side: owner.side,
        sides: sidesOf(owner),
        squareX: sq.box.x + sq.box.w / 2,
      },
      container: containerOf[sq.owner] ?? null,
    };
  };
}

function midpoint(pts: readonly Pt[]): Point {
  const i = Math.max(0, Math.floor((pts.length - 1) / 2));
  const [a, b] = [pts[i], pts[Math.min(i + 1, pts.length - 1)]];
  return { x: (a[0] + b[0]) / 2, y: (a[1] + b[1]) / 2 };
}

/** The route between two resolved ends: inside one container, across two, or from a tile. */
export function routeBetween(
  layout: PartsLayout,
  a: Resolved,
  b: Resolved,
  ports: Ports,
  cls: string,
): Pt[] {
  const { containers } = layout;
  const ca = a.container === null ? null : containers[a.container];
  const cb = b.container === null ? null : containers[b.container];
  if (!ca && !cb)
    return routeTiles(a.end, b.end, layout.stripChannel, ports, cls);
  if (!ca && cb)
    return routeFromTile(a.end, b.end, cb, layout.stripChannel, ports, cls);
  if (ca && !cb)
    return routeFromTile(
      b.end,
      a.end,
      ca,
      layout.stripChannel,
      ports,
      cls,
    ).reverse();
  if (ca && cb && a.container === b.container)
    return routeInside(a.end, b.end, ca, ports, cls);
  if (ca && cb) return routeAcross(a.end, ca, b.end, cb, ports, cls);
  return [];
}

/**
 * Every graph edge between drawn ends, routed by `route` (Architecture's and Lanes' containers by
 * default): Pods' shared edges once from their owner, an edge between two keys drawn by one item
 * left out. `atRest` decides which draw without the path.
 */
export function graphEdges(
  input: PartsInput,
  layout: PartsLayout,
  ports: Ports,
  atRest: (a: Resolved, b: Resolved) => boolean,
  route: (a: Resolved, b: Resolved, ports: Ports, cls: string) => Pt[] = (
    a,
    b,
    p,
    cls,
  ) => routeBetween(layout, a, b, p, cls),
): SceneEdge[] {
  const resolve = resolver(input, layout);
  const groups = new Map<
    string,
    {
      a: Resolved;
      b: Resolved;
      rel: GraphRel;
      members: string[];
      via?: string[];
    }
  >();
  for (const e of input.model.edges) {
    const a = resolve(e.from, `>${e.rel}|${e.to}`);
    const b = resolve(e.to, `<${e.rel}|${e.from}`);
    if (!a || !b || a.end.key === b.end.key) continue;
    const key = `${a.end.key}|${a.end.squareX ?? ""}>${e.rel}>${b.end.key}|${b.end.squareX ?? ""}`;
    const member = `${e.from}>${e.rel}>${e.to}`;
    const g = groups.get(key);
    if (g) g.members.push(member);
    else
      groups.set(key, {
        a,
        b,
        rel: e.rel,
        members: [member],
        ...(e.via ? { via: e.via } : {}),
      });
  }
  const edges: SceneEdge[] = [];
  for (const [key, g] of groups) {
    const style = styleOf(g.rel);
    const r = ortho(route(g.a, g.b, ports, style), true);
    if (r.pts.length < 2) continue;
    edges.push({
      key,
      from: g.a.end.key,
      rel: g.rel,
      to: g.b.end.key,
      ids: [
        ...new Set(
          g.members.flatMap((m) => {
            const [from, , to] = m.split(">");
            return [from, to];
          }),
        ),
      ],
      d: r.d,
      head: r.head,
      style,
      across: g.a.container !== g.b.container,
      ...(g.via ? { via: g.via, mid: midpoint(r.pts) } : {}),
      rest: atRest(g.a, g.b),
      pts: r.pts,
      ends: [g.a.end.key, g.b.end.key],
      members: g.members,
    });
  }
  return edges;
}

/**
 * What `nudge` keeps routes off: items, headers and tiles; the frames that hold them (not a
 * card's sections or Lanes' lanes, which routes cross); boxes by key.
 */
function geometry(parts: SceneParts) {
  const byKey = new Map<string, Box>();
  for (const f of parts.frames) byKey.set(f.key, f.box);
  const obstacles: Box[] = [];
  for (const p of [...parts.items, ...parts.headers, ...parts.tiles]) {
    obstacles.push(p.box);
    byKey.set(p.key, p.box);
  }
  return {
    obstacles,
    frames: parts.frames
      .filter((f) => f.kind !== "section" && f.kind !== "lane")
      .map((f) => f.box),
    boxOf: (key: string) => byKey.get(key),
  };
}

const copy = (pts: readonly Pt[]): Pt[] => pts.map(([x, y]): Pt => [x, y]);
const routedOf = (e: SceneEdge): Routed => ({
  pts: copy(e.pts ?? []),
  cls: e.style,
  ends: e.ends ?? [e.from, e.to],
});
const lineRouted = (l: SceneLine): Routed => ({
  pts: copy(l.pts),
  cls: l.kind,
  ends: [l.from, l.to],
});

/** The layout's scene: its rest edges and lines spread apart, every edge kept for the path. */
export function finishScene(
  layout: PartsLayout,
  edges: SceneEdge[],
  lines: SceneLine[],
): Scene {
  const rest = edges.filter((e) => e.rest);
  const routed = [...rest.map(routedOf), ...lines.map(lineRouted)];
  const g = geometry(layout.parts);
  nudge(routed, g.obstacles, g.frames, g.boxOf);
  rest.forEach((e, i) => {
    const r = ortho(routed[i].pts, true);
    Object.assign(e, { pts: r.pts, d: r.d, head: r.head });
  });
  lines.forEach((l, i) => {
    const r = ortho(routed[rest.length + i].pts, l.kind === "argo");
    Object.assign(l, { pts: r.pts, d: r.d, head: r.head });
  });
  layout.parts.lines = lines;
  return toScene(layout, edges);
}

/** The path's edges, nudged off the rest edges and lines (which stay put) and off each other. */
export function settle(scene: Scene, path: readonly SceneEdge[]): SceneEdge[] {
  const parts = scene.parts;
  if (!parts || path.length === 0) return [...path];
  const fixed = [
    ...scene.edges.filter((e) => e.rest).map(routedOf),
    ...parts.lines.map(lineRouted),
  ];
  const moving = path.map(routedOf);
  const g = geometry(parts);
  nudge([...fixed, ...moving], g.obstacles, g.frames, g.boxOf, fixed.length);
  return path.map((e, i) => {
    const r = ortho(moving[i].pts, true);
    return { ...e, pts: r.pts, d: r.d, head: r.head };
  });
}
