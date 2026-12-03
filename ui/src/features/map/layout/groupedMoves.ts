import type { Box, FrameKind } from "../scene";
import type { Point, Positions } from "./geometry";
import { DEFAULT_ROOM, type GroupedLayout } from "./groupedLayout";
import { measureParts } from "./partsBuilder";

/**
 * Moving Grouped's parts by hand (decision D8). A unit is an item (a circle or an owner box), a
 * namespace frame, an Argo CD frame or a cluster row group; a move is an offset from where the
 * layout put it, kept on the unit dragged and added to its frames' offsets. So a layout that
 * reflows (a chip opened, a Pod added) keeps the moves on top of the new places, and the
 * contents of a moved frame keep flowing inside it.
 */

/** Frames no move takes: they hold the units and grow around them. */
const DERIVED: ReadonlySet<FrameKind> = new Set(["strip", "platform"]);

/**
 * What a pointer on each drawn key moves: a unit key. A header moves its namespace frame, a tab or
 * chip its Argo CD frame, an owner box's rows and Pods the box; the cluster row's strip and the
 * Platform frame move nothing.
 */
export function moveHandles(layout: GroupedLayout): Record<string, string> {
  const p = layout.parts;
  const out: Record<string, string> = {};
  const kindOf = new Map(p.frames.map((f) => [f.key, f.kind]));
  for (const f of p.frames) if (!DERIVED.has(f.kind)) out[f.key] = f.key;
  for (const h of p.headers) if (out[h.frame]) out[h.key] = out[h.frame];
  for (const i of p.items) {
    out[i.key] = kindOf.get(i.frame) === "argo" ? i.frame : i.key;
    for (const r of i.rows ?? []) out[r.id] = out[i.key];
  }
  for (const s of p.squares) if (out[s.owner]) out[s.id] = out[s.owner];
  for (const [id, key] of Object.entries(p.alias))
    if (out[key] && !out[id]) out[id] = out[key];
  return out;
}

const grow = (b: Box, c: Box, pad: number) => {
  const x0 = Math.min(b.x, c.x - pad);
  const y0 = Math.min(b.y, c.y - pad);
  const x1 = Math.max(b.x + b.w, c.x + c.w + pad);
  const y1 = Math.max(b.y + b.h, c.y + c.h + pad);
  Object.assign(b, { x: x0, y: y0, w: x1 - x0, h: y1 - y0 });
};
const within = (a: Box, b: Box) =>
  a.x >= b.x && a.y >= b.y && a.x + a.w <= b.x + b.w && a.y + a.h <= b.y + b.h;

/**
 * `layout` with the units in `moved` shifted by their offsets (each with its frames' offsets), its
 * channels with their frames, and every frame grown to hold what moved out of it. The lane, the
 * strip channel and the Platform shelf's channels stay where they are. With nothing moved it is
 * `layout` itself.
 */
export function moveGrouped(
  layout: GroupedLayout,
  moved: Positions,
): GroupedLayout {
  const own = new Map<string, Point>();
  for (const [k, p] of Object.entries(moved))
    if (p.x !== 0 || p.y !== 0) own.set(k, p);
  if (own.size === 0) return layout;
  const l: GroupedLayout = structuredClone(layout);
  const p = l.parts;
  const parentOf = new Map<string, string>();
  for (const f of p.frames) parentOf.set(f.key, f.parent);
  for (const i of p.items) parentOf.set(i.key, i.frame);
  const memo = new Map<string, Point>();
  const off = (key: string): Point => {
    const hit = memo.get(key);
    if (hit) return hit;
    const up = parentOf.get(key);
    const base = up ? off(up) : { x: 0, y: 0 };
    const mine = own.get(key);
    const o = mine ? { x: base.x + mine.x, y: base.y + mine.y } : base;
    memo.set(key, o);
    return o;
  };
  const shift = (b: Box, o: Point) => {
    b.x += o.x;
    b.y += o.y;
  };

  for (const f of p.frames) shift(f.box, off(f.key));
  for (const h of p.headers) shift(h.box, off(h.frame));
  const items = new Set<string>();
  for (const i of p.items) {
    items.add(i.key);
    const o = off(i.key);
    shift(i.box, o);
    for (const r of i.rows ?? []) shift(r.box, o);
  }
  for (const s of p.squares) shift(s.box, off(s.owner));
  for (const c of p.chips)
    shift(
      c.box,
      off(items.has(c.owner) ? c.owner : (p.alias[c.owner] ?? c.owner)),
    );
  for (const t of p.tiles) {
    const o = off(t.frame);
    shift(t.box, o);
    for (const r of t.rows) shift(r.box, o);
  }
  for (const g of Object.values(l.grids)) {
    const o = off(g.frame);
    g.gaps = g.gaps.map((x) => x + o.x);
    g.top += o.y;
  }
  for (const a of Object.values(l.argos)) {
    const o = off(a.frame);
    a.margin += o.x;
    a.strip += o.y;
  }

  // Frames grow around what moved out of them, the deepest first.
  const depth = (key: string): number => {
    const up = parentOf.get(key);
    return up ? 1 + depth(up) : 0;
  };
  const kids = new Map<string, Box[]>();
  const add = (frame: string, b: Box) => {
    const list = kids.get(frame) ?? [];
    list.push(b);
    kids.set(frame, list);
  };
  for (const i of p.items) add(i.frame, i.box);
  for (const h of p.headers) add(h.frame, h.box);
  for (const t of p.tiles) add(t.frame, t.box);
  for (const f of p.frames) if (f.parent !== "") add(f.parent, f.box);
  const order = [...p.frames].sort((a, b) => depth(b.key) - depth(a.key));
  for (const f of order)
    for (const c of kids.get(f.key) ?? [])
      if (!within(c, f.box)) grow(f.box, c, DEFAULT_ROOM.pad);

  Object.assign(l, measureParts(p));
  return l;
}
