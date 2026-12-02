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
import {
  type ArchInput,
  type ArchLayout,
  GAP,
  layoutArchitecture,
  toScene,
} from "./architecture";
import type { Point } from "./grouped";
import {
  type End,
  nudge,
  ortho,
  Ports,
  type Routed,
  routeAcross,
  routeFromTile,
  routeInside,
  routeTiles,
  type Side,
} from "./route";

/**
 * Architecture's edges (every graph edge, routed; only load balancer lines at rest) and its lines
 * (served by, Argo CD), map layouts spec §6 and the plan's decisions 6, 8, 10 and 11.
 */

interface Resolved {
  end: End;
  /** The card or block the end sits in; null for a strip tile. */
  container: string | null;
}

/** The height of a frame's band that lines end on: its header's. */
const BAND = 52;
/** A header or a card's band spans its frame, so a route may meet it on either side. */
const BOTH: readonly Side[] = ["R", "L"];

function resolver(input: ArchInput, layout: ArchLayout) {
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
        container: h.frame,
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

export function architectureEdges(
  input: ArchInput,
  layout: ArchLayout,
): { edges: SceneEdge[]; lines: SceneLine[] } {
  const { model } = input;
  const { parts, containers } = layout;
  const resolve = resolver(input, layout);
  const ports = new Ports();
  const items = new Map(parts.items.map((i) => [i.key, i]));
  const tiles = new Map(parts.tiles.map((t) => [t.key, t]));

  const route = (a: Resolved, b: Resolved, cls: string): Pt[] => {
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
  };
  const atRest = (a: Resolved, b: Resolved) =>
    tiles.get(a.end.key)?.tile === "lb" &&
    (items.get(b.end.key)?.frame.endsWith(":entry") ?? false);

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
  for (const e of model.edges) {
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
    const r = ortho(route(g.a, g.b, style), true);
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

  const lines: SceneLine[] = [];
  const roleOf = new Map(
    parts.frames
      .filter((f) => f.kind === "card")
      .map((f) => [f.namespace, f.role]),
  );
  const band = (key: string): End | null => {
    const c = containers[key];
    return c
      ? {
          key,
          box: { x: c.box.x, y: c.box.y, w: c.box.w, h: BAND },
          side: "R",
          sides: BOTH,
        }
      : null;
  };

  // Served-by lines: card → platform namespace of a used class's controller.
  const served = new Map<
    string,
    { card: string; block: string; classes: Set<string> }
  >();
  for (const it of parts.items) {
    const n = it.node;
    if (!n || (n.kind !== "Ingress" && n.kind !== "Gateway")) continue;
    if (roleOf.get(n.namespace) !== "application") continue;
    for (const l of linksOf(model, n.id)) {
      if (!l.out || l.rel !== "class") continue;
      const cls = model.byId.get(l.other);
      if (!cls) continue;
      for (const c of linksOf(model, cls.id)) {
        const svc =
          c.out && c.rel === "controller" ? model.byId.get(c.other) : undefined;
        if (!svc || roleOf.get(svc.namespace) !== "platform") continue;
        const k = `${n.namespace}>${svc.namespace}`;
        const pair = served.get(k) ?? {
          card: n.namespace,
          block: svc.namespace,
          classes: new Set<string>(),
        };
        pair.classes.add(cls.name);
        served.set(k, pair);
      }
    }
  }
  for (const [k, p] of served) {
    const card = containers[`card:${p.card}`];
    const block = containers[`card:${p.block}`];
    const to = band(`card:${p.block}`);
    if (!card || !block || !to) continue;
    const from: End = { key: `card:${p.card}`, box: card.box, side: "R" };
    const x = ports.bottomX(from, "servedBy");
    const bottom = card.box.y + card.box.h;
    // The block's header is the band; its port is taken under the header's key, so this line
    // lands beside an edge that already enters the header (the load balancer's) and not on it.
    const y = ports.y({ ...to, key: `head:${p.block}` }, "R", "servedBy");
    const r = ortho(
      [
        [x, bottom],
        [x, bottom + GAP],
        [card.outer[1], bottom + GAP],
        [card.outer[1], block.channel],
        [block.outer[1], block.channel],
        [block.outer[1], y],
        [block.box.x + block.box.w, y],
      ],
      false,
    );
    lines.push({
      key: `served:${k}`,
      kind: "servedBy",
      from: from.key,
      to: to.key,
      pts: r.pts,
      d: r.d,
      head: "",
      title: `Entry served by ${p.block}: ${[...p.classes].sort().join(", ")}`,
      namespaces: [p.card, p.block],
      app: null,
    });
  }

  // Argo CD lines: an Application's item → each other card it deploys into.
  for (const rec of input.namespaces) {
    const to = band(`card:${rec.namespace}`);
    if (!to || roleOf.get(rec.namespace) !== "application") continue;
    for (const app of rec.deployedBy) {
      const node = model.byId.get(app);
      const a =
        node && node.namespace !== rec.namespace ? resolve(app, "") : null;
      if (!node || !a || a.end.key !== app || a.container === null) continue;
      const r = ortho(
        routeAcross(
          a.end,
          containers[a.container],
          to,
          containers[to.key],
          ports,
          "argo",
        ),
        true,
      );
      lines.push({
        key: `argo:${app}>${rec.namespace}`,
        kind: "argo",
        from: app,
        to: to.key,
        pts: r.pts,
        d: r.d,
        head: r.head,
        title: `Argo CD Application ${node.name} deploys into ${rec.namespace}`,
        namespaces: [node.namespace, rec.namespace],
        app,
      });
    }
  }
  return { edges, lines };
}

/** What `nudge` keeps routes off: items, headers and tiles; the frames that hold them; boxes by key. */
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
    frames: parts.frames.filter((f) => f.kind !== "section").map((f) => f.box),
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

/** Architecture's whole scene: the layout, every edge, and the rest edges and lines spread apart. */
export function architectureScene(input: ArchInput): Scene {
  const layout = layoutArchitecture(input);
  const { edges, lines } = architectureEdges(input, layout);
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
