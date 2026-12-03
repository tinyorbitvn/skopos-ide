import {
  type Box,
  CIRCLE_R,
  circleCentre,
  type Pt,
  type Scene,
  type SceneEdge,
} from "../scene";

/**
 * The geometry rules of map layouts spec §5.7, ported from the board's smoke. Used by tests only:
 * every layout fixture must give `[]`.
 */

const near = 0.5;
const inside = (a: Box, b: Box) =>
  a.x >= b.x - near &&
  a.y >= b.y - near &&
  a.x + a.w <= b.x + b.w + near &&
  a.y + a.h <= b.y + b.h + near;
const overlap = (a: Box, b: Box) =>
  a.x < b.x + b.w - near &&
  b.x < a.x + a.w - near &&
  a.y < b.y + b.h - near &&
  b.y < a.y + a.h - near;

/** Whether a point lies on the border of `r`. */
function onEdge([x, y]: Pt, r: Box): boolean {
  const e = 1.2;
  const inX = x >= r.x - e && x <= r.x + r.w + e;
  const inY = y >= r.y - e && y <= r.y + r.h + e;
  return (
    (inY && (Math.abs(x - r.x) < e || Math.abs(x - r.x - r.w) < e)) ||
    (inX && (Math.abs(y - r.y) < e || Math.abs(y - r.y - r.h) < e))
  );
}

/**
 * Whether a route ends on `r`: on its border, or for a Grouped circle on its rim or under its
 * name (the bottom of its box).
 */
function endsOn(p: Pt, r: Box, circle: boolean): boolean {
  if (!circle) return onEdge(p, r);
  const c = circleCentre(r);
  if (Math.abs(Math.hypot(p[0] - c.x, p[1] - c.y) - CIRCLE_R) < 1.5)
    return true;
  const e = 1.2;
  return (
    Math.abs(p[1] - r.y - r.h) < e && p[0] >= r.x - e && p[0] <= r.x + r.w + e
  );
}

/** Whether the segment p–q runs through `r`, 2 px inside its border. */
function crosses(p: Pt, q: Pt, r: Box): boolean {
  const s = 2;
  const x0 = r.x + s;
  const x1 = r.x + r.w - s;
  const y0 = r.y + s;
  const y1 = r.y + r.h - s;
  if (Math.abs(p[1] - q[1]) < 0.05) {
    const lo = Math.min(p[0], q[0]);
    const hi = Math.max(p[0], q[0]);
    return p[1] > y0 && p[1] < y1 && hi > x0 && lo < x1;
  }
  const lo = Math.min(p[1], q[1]);
  const hi = Math.max(p[1], q[1]);
  return p[0] > x0 && p[0] < x1 && hi > y0 && lo < y1;
}

const segments = (pts: readonly Pt[]): [Pt, Pt][] =>
  pts.slice(1).map((q, i): [Pt, Pt] => [pts[i], q]);

/** Two segments on one line that share more than 2 px. */
function collinear([p, q]: [Pt, Pt], [r, u]: [Pt, Pt]): boolean {
  const flat = (a: Pt, b: Pt, k: 0 | 1) => Math.abs(a[k] - b[k]) < 0.05;
  for (const k of [1, 0] as const) {
    const o = 1 - k;
    if (flat(p, q, k) && flat(r, u, k) && Math.abs(p[k] - r[k]) < 1.5) {
      const shared =
        Math.min(Math.max(p[o], q[o]), Math.max(r[o], u[o])) -
        Math.max(Math.min(p[o], q[o]), Math.min(r[o], u[o]));
      return shared > 2;
    }
  }
  return false;
}

interface Routed {
  name: string;
  style: string;
  pts: readonly Pt[];
  ends: readonly [string, string];
}

export function sceneProblems(scene: Scene, extra: SceneEdge[] = []): string[] {
  return problems(scene, extra, true);
}

/**
 * What a scene moved by hand must still keep (map layouts spec §5.7): every part in its frame,
 * squares and chips in their owners, and every edge orthogonal from item to item. Overlaps,
 * crossings and runs on top of each other are the person's own doing, so they are not checked.
 */
export function movedProblems(scene: Scene): string[] {
  return problems(scene, [], false);
}

function problems(scene: Scene, extra: SceneEdge[], strict: boolean): string[] {
  const parts = scene.parts;
  if (!parts) return ["the scene has no parts"];
  const out: string[] = [];
  const frames = new Map(parts.frames.map((f) => [f.key, f]));

  // 1. Inside frames, tiles and parents.
  const placed: { key: string; box: Box; frame: string }[] = [
    ...parts.items,
    ...parts.headers,
    ...parts.tiles,
  ];
  for (const p of placed) {
    const f = frames.get(p.frame);
    if (!f) out.push(`${p.key} has no frame ${p.frame}`);
    else if (!inside(p.box, f.box))
      out.push(`${p.key} is outside its frame ${p.frame}`);
  }
  for (const f of parts.frames) {
    if (f.parent === "") continue;
    const p = frames.get(f.parent);
    if (!p || !inside(f.box, p.box))
      out.push(`frame ${f.key} is outside ${f.parent}`);
  }
  for (const t of parts.tiles) {
    for (const r of t.rows) {
      if (!inside(r.box, t.box)) out.push(`row ${r.id} is outside ${t.key}`);
    }
  }
  for (const it of parts.items) {
    for (const r of it.rows ?? []) {
      if (!inside(r.box, it.box)) out.push(`row ${r.id} is outside ${it.key}`);
    }
  }

  // 2. No overlaps.
  for (let i = 0; strict && i < placed.length; i++) {
    for (let j = i + 1; j < placed.length; j++) {
      if (overlap(placed[i].box, placed[j].box)) {
        out.push(`${placed[i].key} overlaps ${placed[j].key}`);
      }
    }
  }

  // 3. Squares and chips in their owners.
  const owners = new Map(parts.items.map((it) => [it.key, it.box]));
  for (const s of parts.squares) {
    const o = owners.get(s.owner);
    if (!o || !inside(s.box, o))
      out.push(`square ${s.id} is outside ${s.owner}`);
  }
  // A chip is kept by its owner, by an owner box's row (aliased to the box) or by an Argo CD frame.
  for (const c of parts.chips) {
    const o =
      owners.get(c.owner) ??
      owners.get(parts.alias[c.owner] ?? "") ??
      frames.get(c.owner)?.box;
    if (!o || !inside(c.box, o))
      out.push(`fold chip of ${c.owner} is outside it`);
  }

  // 4. Routes.
  const drawn = new Map<string, Box>();
  for (const f of parts.frames) drawn.set(f.key, f.box);
  for (const p of placed) drawn.set(p.key, p.box);
  for (const s of parts.squares) {
    const o = owners.get(s.owner);
    if (o) drawn.set(s.id, o);
  }
  const ownerOf = new Map(parts.squares.map((s) => [s.id, s.owner]));
  const circles = new Set(
    parts.items.filter((it) => it.look === "circle").map((it) => it.key),
  );
  const asRouted = (e: SceneEdge): Routed | null =>
    e.pts && e.ends
      ? { name: `edge ${e.key}`, style: e.style, pts: e.pts, ends: e.ends }
      : null;
  const lines: Routed[] = parts.lines.map((l) => ({
    name: `line ${l.key}`,
    style: "line",
    pts: l.pts,
    ends: [l.from, l.to],
  }));
  const all = [...scene.edges, ...extra]
    .map(asRouted)
    .filter((r): r is Routed => r !== null);
  for (const r of [...all, ...lines]) {
    const [a, b] = r.ends;
    const ab = drawn.get(a);
    const bb = drawn.get(b);
    if (
      segments(r.pts).some(
        ([p, q]) =>
          Math.abs(p[0] - q[0]) > 0.05 && Math.abs(p[1] - q[1]) > 0.05,
      )
    ) {
      out.push(`${r.name} is not orthogonal`);
    }
    if (!ab) out.push(`${r.name} starts on nothing drawn (${a})`);
    else if (!endsOn(r.pts[0], ab, circles.has(a)))
      out.push(`${r.name} starts off ${a}`);
    if (!bb) out.push(`${r.name} ends on nothing drawn (${b})`);
    else if (!endsOn(r.pts[r.pts.length - 1], bb, circles.has(b)))
      out.push(`${r.name} ends off ${b}`);
    const skip = new Set([a, b, ownerOf.get(a) ?? a, ownerOf.get(b) ?? b]);
    for (const p of strict ? placed : []) {
      if (skip.has(p.key)) continue;
      if (segments(r.pts).some(([s, t]) => crosses(s, t, p.box))) {
        out.push(`${r.name} crosses ${p.key}`);
      }
    }
  }

  // 5. Runs on top of each other: rest edges, lines and the path handed in.
  const restAll = [...scene.edges.filter((e) => e.rest), ...extra]
    .map(asRouted)
    .filter((r): r is Routed => r !== null);
  const checked = strict ? [...restAll, ...lines] : [];
  for (let i = 0; i < checked.length; i++) {
    for (let j = i + 1; j < checked.length; j++) {
      const p = checked[i];
      const q = checked[j];
      if (p.style === q.style && p.ends.some((k) => q.ends.includes(k)))
        continue;
      if (
        segments(p.pts).some((s) =>
          segments(q.pts).some((t) => collinear(s, t)),
        )
      ) {
        out.push(
          `${p.name.replace(/^(edge|line) /, "edges ")} and ${q.name.replace(/^(edge|line) /, "")} run on top of each other`,
        );
      }
    }
  }
  return out;
}
