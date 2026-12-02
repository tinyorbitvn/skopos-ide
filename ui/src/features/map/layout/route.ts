import type { Box, Pt } from "../scene";

/**
 * Orthogonal routes through the gutters beside containers and the channels above their rows, and
 * the nudge that spreads runs apart (map layouts spec §6), ported from the board's logic
 * (`mcPoly`, `mcPort`, `mcInner`, `mcCross`, `mcRoom`, `mcNudge`).
 */

const r1 = (n: number) => Math.round(n * 10) / 10;
const same = (a: number, b: number) => Math.abs(a - b) < 0.05;

/** An orthogonal polyline with rounded bends, and an arrow head at its end when `arrow`. */
export function ortho(
  points: readonly Pt[],
  arrow: boolean,
): { d: string; head: string; pts: Pt[] } {
  const p: Pt[] = [];
  for (const q of points) {
    const l = p[p.length - 1];
    if (l && same(l[0], q[0]) && same(l[1], q[1])) continue;
    p.push([q[0], q[1]]);
  }
  for (let i = p.length - 2; i > 0; i--) {
    const [a, b, c] = [p[i - 1], p[i], p[i + 1]];
    if (
      (same(a[0], b[0]) && same(b[0], c[0])) ||
      (same(a[1], b[1]) && same(b[1], c[1]))
    ) {
      p.splice(i, 1);
    }
  }
  const n = p.length;
  if (n < 2) return { d: "", head: "", pts: p };
  const [xe, ye] = p[n - 1];
  const [xa, ya] = p[n - 2];
  const len = Math.max(Math.abs(xe - xa), Math.abs(ye - ya)) || 1;
  const ux = (xe - xa) / len;
  const uy = (ye - ya) / len;
  const ah = arrow ? Math.min(7, len * 0.6) : 0;
  const bx = xe - ux * ah;
  const by = ye - uy * ah;
  let d = `M${r1(p[0][0])} ${r1(p[0][1])}`;
  for (let i = 1; i < n - 1; i++) {
    const [x0, y0] = p[i - 1];
    const [x1, y1] = p[i];
    const [x2, y2] = p[i + 1];
    const toward = (tx: number, ty: number): Pt => {
      const l = Math.max(Math.abs(tx - x1), Math.abs(ty - y1)) || 1;
      const r = Math.min(6, l / 2);
      return [x1 + ((tx - x1) / l) * r, y1 + ((ty - y1) / l) * r];
    };
    const a = toward(x0, y0);
    const b = toward(x2, y2);
    d += ` L${r1(a[0])} ${r1(a[1])} Q${r1(x1)} ${r1(y1)} ${r1(b[0])} ${r1(b[1])}`;
  }
  d += ` L${r1(bx)} ${r1(by)}`;
  const head = arrow
    ? ` M${r1(xe)} ${r1(ye)} L${r1(bx - uy * 3.5)} ${r1(by + ux * 3.5)} L${r1(bx + uy * 3.5)} ${r1(by - ux * 3.5)} Z`
    : "";
  return { d, head, pts: p };
}

export type Side = "L" | "R";

/** What a route attaches to; a square's `box` is its owner's, and the route ends under `squareX`. */
export interface End {
  key: string;
  box: Box;
  side: Side;
  /** The sides a route may attach on, `side` first; only `side` when absent. */
  sides?: readonly Side[];
  /** The y of the middle of the free band under the item, for a route crossing its container. */
  below?: number;
  squareX?: number;
}

const sidesOf = (e: End): readonly Side[] => e.sides ?? [e.side];
/** The y a route meets `e` at, before ports spread it: its middle, or its bottom for a square. */
const meetY = (e: End) =>
  e.squareX !== undefined ? e.box.y + e.box.h : e.box.y + e.box.h / 2;
/** The x a route meets `e` at on `side`. */
const meetX = (e: End, side: Side) =>
  e.squareX ?? (side === "R" ? e.box.x + e.box.w : e.box.x);
/** How far above the target a route crosses its container when no free band is known. */
const CROSS_ABOVE = 4;

/** A card or a platform namespace's block, with its gutters and the channel above its row. */
export interface Container {
  box: Box;
  /** x of the gutters inside it, left and right. */
  inner: [number, number];
  /** x of the gutters outside it, left and right. */
  outer: [number, number];
  /** y of the channel above its row. */
  channel: number;
}

const SIDE_OFFSETS = [0, 6, -6, 12, -12];
const BOTTOM_OFFSETS = [0, 8, -8, 16, -16];

/** Where edges meet an item: one point per class on each side, each further class off it. */
export class Ports {
  private used = new Map<string, string[]>();

  private index(key: string, cls: string): number {
    const list = this.used.get(key) ?? [];
    if (!list.includes(cls)) list.push(cls);
    this.used.set(key, list);
    return list.indexOf(cls);
  }

  y(end: End, side: Side, cls: string): number {
    const i = this.index(`${end.key}|${side}`, cls);
    const lim = Math.max(0, end.box.h / 2 - 5);
    const off = SIDE_OFFSETS[i % SIDE_OFFSETS.length];
    return end.box.y + end.box.h / 2 + Math.max(-lim, Math.min(lim, off));
  }

  bottomX(end: End, cls: string): number {
    const i = this.index(`${end.key}|B`, cls);
    return (
      end.box.x + end.box.w / 2 + BOTTOM_OFFSETS[i % BOTTOM_OFFSETS.length]
    );
  }
}

/** The points from the gutter at x `g` into `end` on `side`. */
function approach(
  end: End,
  side: Side,
  g: number,
  ports: Ports,
  cls: string,
): Pt[] {
  if (end.squareX !== undefined) {
    const bottom = end.box.y + end.box.h;
    return [
      [g, bottom + 3],
      [end.squareX, bottom + 3],
      [end.squareX, bottom],
    ];
  }
  const y = ports.y(end, side, cls);
  return [
    [g, y],
    [side === "R" ? end.box.x + end.box.w : end.box.x, y],
  ];
}

const back = (pts: Pt[]): Pt[] => [...pts].reverse();

/**
 * Both ends in one container. Level items (row neighbours) join by a straight line between their
 * facing sides, as the board's `mcInner`. Otherwise the route runs along the inside gutter of a
 * side both ends may attach on, `b`'s first; only when each end has one side and they differ does
 * it cross the container, in the free band under the upper of the two (so between their rows,
 * never through a section's label).
 */
export function routeInside(
  a: End,
  b: End,
  c: Container,
  ports: Ports,
  cls: string,
): Pt[] {
  if (
    a.squareX === undefined &&
    b.squareX === undefined &&
    Math.abs(meetY(a) - meetY(b)) < 3
  ) {
    const y = meetY(a);
    return a.box.x < b.box.x
      ? [
          [a.box.x + a.box.w, y],
          [b.box.x, y],
        ]
      : [
          [a.box.x, y],
          [b.box.x + b.box.w, y],
        ];
  }
  const sa = sidesOf(a);
  const sb = sidesOf(b);
  const shared = [b.side, a.side, ...sb].find(
    (s) => sa.includes(s) && sb.includes(s),
  );
  if (shared) {
    const g = shared === "R" ? c.inner[1] : c.inner[0];
    return [
      ...back(approach(a, shared, g, ports, cls)),
      ...approach(b, shared, g, ports, cls),
    ];
  }
  const ga = a.side === "R" ? c.inner[1] : c.inner[0];
  const gb = b.side === "R" ? c.inner[1] : c.inner[0];
  const start = back(approach(a, a.side, ga, ports, cls));
  const finish = approach(b, b.side, gb, ports, cls);
  const upper = a.box.y <= b.box.y ? a : b;
  const ch = upper.below ?? b.box.y - CROSS_ABOVE;
  return [...start, [ga, ch], [gb, ch], ...finish];
}

/**
 * Ends in two containers: out to an outside gutter of `a`'s, then straight along it when `b` may
 * face the same gutter, else along the channel above one of the two rows and down a gutter of
 * `b`'s. Of the sides each end may attach on and the two channels, the shortest way wins; ties
 * keep each end's own side and the channel above `b`'s row.
 */
export function routeAcross(
  a: End,
  ca: Container,
  b: End,
  cb: Container,
  ports: Ports,
  cls: string,
): Pt[] {
  const gutter = (c: Container, s: Side) =>
    s === "R" ? c.outer[1] : c.outer[0];
  let best: { sa: Side; sb: Side; ch: number | null; cost: number } | null =
    null;
  for (const sa of sidesOf(a)) {
    for (const sb of sidesOf(b)) {
      const ga = gutter(ca, sa);
      const gb = gutter(cb, sb);
      const stubs = Math.abs(meetX(a, sa) - ga) + Math.abs(meetX(b, sb) - gb);
      const ay = meetY(a);
      const by = meetY(b);
      const ways: (number | null)[] = same(ga, gb)
        ? [null]
        : [cb.channel, ca.channel];
      for (const ch of ways) {
        const cost =
          stubs +
          (ch === null
            ? Math.abs(ay - by)
            : Math.abs(ay - ch) + Math.abs(ga - gb) + Math.abs(ch - by));
        if (best === null || cost < best.cost - 0.5)
          best = { sa, sb, ch, cost };
      }
    }
  }
  const { sa, sb, ch } = best ?? { sa: a.side, sb: b.side, ch: cb.channel };
  const ga = gutter(ca, sa);
  const gb = gutter(cb, sb);
  const start = back(approach(a, sa, ga, ports, cls));
  const finish = approach(b, sb, gb, ports, cls);
  return ch === null
    ? [...start, ...finish]
    : [...start, [ga, ch], [gb, ch], ...finish];
}

/** From a strip tile's bottom along the channel under the strip, then down `b`'s outside gutter. */
export function routeFromTile(
  tile: End,
  b: End,
  cb: Container,
  channelY: number,
  ports: Ports,
  cls: string,
): Pt[] {
  const x = ports.bottomX(tile, cls);
  // The side of `b` whose gutter is nearer the tile, counting the way into `b`; ties keep `b`'s own.
  const cost = (s: Side) => {
    const g = s === "R" ? cb.outer[1] : cb.outer[0];
    return Math.abs(x - g) + Math.abs(meetX(b, s) - g);
  };
  const side = sidesOf(b).reduce((p, s) => (cost(s) < cost(p) - 0.5 ? s : p));
  const gb = side === "R" ? cb.outer[1] : cb.outer[0];
  return [
    [x, tile.box.y + tile.box.h],
    [x, channelY],
    [gb, channelY],
    ...approach(b, side, gb, ports, cls),
  ];
}

/** Between two strip tiles, through the channel under the strip. */
export function routeTiles(
  t: End,
  u: End,
  channelY: number,
  ports: Ports,
  cls: string,
): Pt[] {
  const x1 = ports.bottomX(t, cls);
  const x2 = ports.bottomX(u, cls);
  return [
    [x1, t.box.y + t.box.h],
    [x1, channelY],
    [x2, channelY],
    [x2, u.box.y + u.box.h],
  ];
}

/** A route the nudge may move: its corners, its class and the drawn keys at its ends. */
export interface Routed {
  pts: Pt[];
  cls: string;
  ends: [string, string];
}

interface Seg {
  ed: number;
  i: number;
  c: number;
  lo: number;
  hi: number;
  fixed: boolean;
  dir: number;
  min: number;
  max: number;
  cc: number;
  rank: number;
}

/**
 * Spreads runs that would lie on top of each other into lanes 4 px apart (2.5 px where the room is
 * tight), inside the room the frames leave, 3 px from items and 8 px from the items the edge joins.
 * Edges of one class that share an end may share a run. The first and last segment of a route
 * stay where they attach. Three passes over both axes, as the board's `mcNudge`.
 * The first `pinned` routes never move: every segment of theirs counts as fixed, so the others
 * keep 4 px off them.
 */
export function nudge(
  edges: Routed[],
  obstacles: readonly Box[],
  frames: readonly Box[],
  boxOf: (key: string) => Box | undefined,
  pinned = 0,
): void {
  const share = (p: Routed, q: Routed) =>
    p.cls === q.cls && p.ends.some((k) => q.ends.includes(k));
  const ov = (s: Seg, t: Seg) =>
    Math.min(s.hi, t.hi) - Math.max(s.lo, t.lo) > 1;
  for (let pass = 0; pass < 3; pass++) {
    for (const ax of [0, 1] as const) {
      const o = 1 - ax;
      /** Moves a free segment to `v`, when its room is not empty. */
      const move = (s: Seg, v: number) => {
        if (s.min > s.max || !Number.isFinite(v)) return;
        const P = edges[s.ed].pts;
        P[s.i - 1][ax] = v;
        P[s.i][ax] = v;
      };
      const span = (r: Box): [number, number, number, number] =>
        ax === 0
          ? [r.x, r.x + r.w, r.y, r.y + r.h]
          : [r.y, r.y + r.h, r.x, r.x + r.w];
      const segs: Seg[] = [];
      edges.forEach((e, ed) => {
        const P = e.pts;
        for (let i = 1; i < P.length; i++) {
          const p = P[i - 1];
          const q = P[i];
          if (!same(p[ax], q[ax]) || same(p[o], q[o])) continue;
          let dir = 0;
          if (i >= 2) dir += Math.sign(P[i - 2][ax] - p[ax]);
          if (i + 1 < P.length) dir += Math.sign(P[i + 1][ax] - p[ax]);
          segs.push({
            ed,
            i,
            c: p[ax],
            lo: Math.min(p[o], q[o]),
            hi: Math.max(p[o], q[o]),
            fixed: ed < pinned || i === 1 || i === P.length - 1,
            dir,
            min: Number.NEGATIVE_INFINITY,
            max: Number.POSITIVE_INFINITY,
            cc: p[ax],
            rank: 0,
          });
        }
      });
      const attached = segs.filter((s) => s.fixed);
      const room = (t: Seg): [number, number] => {
        const e = edges[t.ed];
        const ends = e.ends.map(boxOf);
        // 8 px off the items the edge joins, 3 px off the rest; where the gap between rows of
        // items leaves less than a lane for that (a route crossing between its own two items),
        // 3 px off all.
        const between = (own: number): [number, number] => {
          let l = Number.NEGATIVE_INFINITY;
          let h = Number.POSITIVE_INFINITY;
          for (const n of obstacles) {
            const [c0, c1, o0, o1] = span(n);
            if (o1 <= t.lo + 0.5 || o0 >= t.hi - 0.5) continue;
            const gap = ends.includes(n) ? own : 3;
            if (c1 <= t.c + 0.5) l = Math.max(l, c1 + gap);
            else if (c0 >= t.c - 0.5) h = Math.min(h, c0 - gap);
          }
          return [l, h];
        };
        let [lo, hi] = between(8);
        if (hi - lo < 4) [lo, hi] = between(3);
        for (const f of frames) {
          const [c0, c1, o0, o1] = span(f);
          if (o1 <= t.lo + 0.5 || o0 >= t.hi - 0.5) continue;
          if (t.c > c0 + 0.5 && t.c < c1 - 0.5) {
            lo = Math.max(lo, c0 + 2);
            hi = Math.min(hi, c1 - 2);
          } else if (t.c <= c0 + 0.5) hi = Math.min(hi, c0 - 2);
          else lo = Math.max(lo, c1 + 2);
        }
        const wall: [number, number] = [lo, hi];
        const near: number[] = [];
        for (const f of attached) {
          if (f.hi <= t.lo + 1 || f.lo >= t.hi - 1 || f.ed === t.ed) continue;
          if (share(edges[f.ed], e)) continue;
          near.push(f.c);
          if (f.c <= t.c) lo = Math.max(lo, f.c + 4);
          else hi = Math.min(hi, f.c - 4);
        }
        if (lo <= hi) return [lo, hi];
        // Squeezed between fixed runs: the nearest gap the walls leave beside them.
        const cs = [...new Set(near)].sort((a, b) => a - b);
        const gaps: [number, number][] = [];
        let from = wall[0];
        for (const c of cs) {
          gaps.push([from, c - 4]);
          from = Math.max(from, c + 4);
        }
        gaps.push([from, wall[1]]);
        const dist = (g: [number, number]) =>
          Math.max(0, g[0] - t.c, t.c - g[1]);
        const fit = gaps
          .filter((g) => g[0] <= g[1])
          .sort((a, b) => dist(a) - dist(b) || b[1] - b[0] - (a[1] - a[0]));
        return fit[0] ?? [lo, hi];
      };
      const free = segs.filter((s) => !s.fixed);
      for (const s of free) {
        [s.min, s.max] = room(s);
        s.cc = Math.min(s.max, Math.max(s.min, s.c));
      }
      // Groups: free segments in one channel (each, moved into its own room, lies in the other's)
      // whose runs overlap.
      const parent = free.map((_, i) => i);
      const find = (i: number): number => {
        while (parent[i] !== i) {
          parent[i] = parent[parent[i]];
          i = parent[i];
        }
        return i;
      };
      const together = (s: Seg, t: Seg) =>
        ov(s, t) &&
        s.cc >= t.min - 0.5 &&
        s.cc <= t.max + 0.5 &&
        t.cc >= s.min - 0.5 &&
        t.cc <= s.max + 0.5;
      for (let x = 0; x < free.length; x++) {
        for (let y = x + 1; y < free.length; y++) {
          if (free[x].ed !== free[y].ed && together(free[x], free[y])) {
            parent[find(x)] = find(y);
          }
        }
      }
      const groups = new Map<number, Seg[]>();
      free.forEach((s, i) => {
        const r = find(i);
        groups.set(r, [...(groups.get(r) ?? []), s]);
      });
      for (const list of groups.values()) {
        if (list.length < 2) {
          // A run alone in its channel only moves into its room, off the fixed runs beside it.
          move(list[0], list[0].cc);
          continue;
        }
        // Lanes by interval colouring: a segment joins the first lane where it clashes with
        // nothing. Shorter runs whose neighbours turn toward the lower side take the lower
        // lanes, so lanes nest instead of crossing.
        const clash = (p: Seg, q: Seg) =>
          p.ed !== q.ed && ov(p, q) && !share(edges[p.ed], edges[q.ed]);
        for (const s of list) {
          s.rank =
            s.dir < 0 ? s.hi - s.lo - 1e5 : s.dir > 0 ? 1e5 - (s.hi - s.lo) : 0;
        }
        list.sort((p, q) => p.rank - q.rank || p.lo - q.lo);
        const lanes: { segs: Seg[]; c: number; min: number; max: number }[] =
          [];
        for (const s of list) {
          let lane = lanes.find((l) => !l.segs.some((t) => clash(s, t)));
          if (!lane) {
            lane = { segs: [], c: 0, min: 0, max: 0 };
            lanes.push(lane);
          }
          lane.segs.push(s);
        }
        if (lanes.length < 2) {
          for (const s of list) move(s, s.cc);
          continue;
        }
        for (const l of lanes) {
          l.c = l.segs.reduce((a, s) => a + s.c, 0) / l.segs.length;
          l.min = Math.max(...l.segs.map((s) => s.min));
          l.max = Math.min(...l.segs.map((s) => s.max));
        }
        const n = lanes.length - 1;
        const min = Math.max(...lanes.map((l) => l.min));
        const max = Math.min(...lanes.map((l) => l.max));
        const sp = max - min >= n * 4 ? 4 : Math.max(2.5, (max - min) / n);
        const mean = lanes.reduce((a, l) => a + l.c, 0) / lanes.length;
        const start = Math.min(
          Math.max(mean - (n * sp) / 2, min),
          max - n * sp,
        );
        lanes.forEach((l, k) => {
          const v = Math.min(l.max, Math.max(l.min, start + k * sp));
          for (const s of l.segs) {
            const P = edges[s.ed].pts;
            P[s.i - 1][ax] = v;
            P[s.i][ax] = v;
          }
        });
      }
    }
  }
}
