import type { GraphNode } from "../../../ipc/generated/GraphNode";
import { nodeOf } from "../model";
import { type Box, FIT_PAD, type ItemLook, type SectionId } from "../scene";
import {
  CHIP_H,
  GAP,
  HEAD_H,
  HEAD_TOP,
  type PartsInput,
  type PartsLayout,
  partsBuilder,
  TILE_H,
  toScene,
} from "./partsBuilder";
import { ROW_SQUARES } from "./squares";
import { layoutStrip, stripTiles } from "./strip";

/**
 * Architecture (map layouts spec §6): the `Cluster services` strip, a card per application
 * namespace in a grid by name, and the `Platform` box with a block per platform namespace.
 * Decisions 1 to 9 and 13 of the plan pin what the spec leaves open; `partsBuilder` holds the
 * parts it shares with Lanes.
 */

export const CARD_W = 280;
export const COL_GAP = 28;
export const ROW_GAP = 28;
export { GAP };

/** Rows of two-column items are this far apart, so a route crossing between them has room. */
const ROW_SPACE = 16;
/** How far the strip and the platform frame reach past the grid: to the gutter's middle. */
const FRAME_PAD = COL_GAP / 2;
/** Card edge to section edge, and card edge to items. */
const PAD = 12;
const INSET = 20;
/** Section top to its first item, under the section's label. */
const SECTION_TOP = 22;
const PLATFORM_HEAD = 40;

/** How many card columns a canvas `width` px wide holds; 3 before it is measured. */
export function columnsFor(width: number | null): number {
  if (width === null || width <= 0) return 3;
  return Math.max(
    1,
    Math.floor((width - 2 * FIT_PAD + COL_GAP) / (CARD_W + COL_GAP)),
  );
}

/** A card's sections; the cluster row's groups are Grouped's. */
type CardSection = Extract<
  SectionId,
  "entry" | "workloads" | "config" | "storage"
>;
const SECTIONS: readonly CardSection[] = [
  "entry",
  "workloads",
  "config",
  "storage",
];
const SECTION_LABEL: Readonly<Record<CardSection, string>> = {
  entry: "Entry",
  workloads: "Workloads",
  config: "Config and access",
  storage: "Storage",
};
export interface ArchInput extends PartsInput {
  columns: number;
}

/** Architecture's layout: the parts and what its edges route through. */
export type ArchLayout = PartsLayout;

export function layoutArchitecture(input: ArchInput): ArchLayout {
  const { model, ids, open, keep } = input;
  const b = partsBuilder(input);
  const { parts, containers, byNs, apps, platforms } = b;
  const used = Math.max(
    1,
    Math.min(input.columns, Math.max(apps.length, platforms.length)),
  );
  const gridW = used * CARD_W + (used - 1) * COL_GAP;

  /** Items in two columns from `y`, the left one attached on the left; returns the last bottom. */
  function halves(
    list: GraphNode[],
    y: number,
    h: number,
    look: ItemLook,
    frame: string,
    within: string,
    sx: number,
    cw: number,
    sub: (n: GraphNode) => string,
  ): number {
    list.forEach((n, i) => {
      const col = i % 2;
      const box = {
        x: sx + col * (cw + GAP),
        y: y + Math.floor(i / 2) * (h + ROW_SPACE),
        w: cw,
        h,
      };
      b.pushNode(n, look, frame, within, box, col === 0 ? "L" : "R", sub(n));
    });
    return y + Math.ceil(list.length / 2) * (h + ROW_SPACE) - ROW_SPACE;
  }

  const headBox = (x: number, y: number): Box => ({
    x: x + 8,
    y: y + HEAD_TOP,
    w: CARD_W - 16,
    h: HEAD_H,
  });

  function container(key: string, box: Box, rowTop: number): void {
    containers[key] = {
      box,
      inner: [box.x + 6, box.x + box.w - 6],
      outer: [box.x - COL_GAP / 2, box.x + box.w + COL_GAP / 2],
      channel: rowTop - ROW_GAP / 2,
    };
  }

  /** An application namespace's card at (x, y); returns its height. */
  function card(ns: string, x: number, y: number): number {
    const list = byNs.get(ns) ?? [];
    const a = b.analyse(list);
    const key = `card:${ns}`;
    const frame = b.frameOf(key, "card", { x, y, w: CARD_W, h: 0 }, "", ns, ns);
    b.header(ns, key, headBox(x, y), a);
    const sx = x + INSET;
    const iw = CARD_W - 2 * INSET;
    const cw = (iw - GAP) / 2;
    const placedHpa = new Set<string>();
    const fill: Record<
      CardSection,
      ((top: number, frame: string) => number) | null
    > = {
      entry:
        a.entry.length === 0
          ? null
          : (t, f) =>
              halves(a.entry, t, TILE_H, "tile", f, key, sx, cw, (n) => n.kind),
      workloads:
        a.owners.length + a.bare.length + a.hpas.length + a.argo.length === 0
          ? null
          : (t, f) => {
              let cur = t;
              for (const o of a.owners) {
                cur =
                  b.ownerBox(
                    o,
                    ns,
                    a.podsOf.get(o.id) ?? [],
                    f,
                    key,
                    sx,
                    cur,
                    iw,
                  ) + GAP;
                const mine = a.hpas.filter((h) => {
                  const target = b.scaled(h);
                  return (
                    target !== undefined &&
                    (target === o.id || parts.alias[target] === o.id)
                  );
                });
                for (const h of mine) placedHpa.add(h.id);
                if (mine.length > 0)
                  cur =
                    halves(
                      mine,
                      cur,
                      CHIP_H,
                      "chip",
                      f,
                      key,
                      sx,
                      cw,
                      () => "",
                    ) + GAP;
              }
              if (a.bare.length > 0)
                cur = b.ownerBox(null, ns, a.bare, f, key, sx, cur, iw) + GAP;
              const rest = [
                ...a.hpas.filter((h) => !placedHpa.has(h.id)),
                ...a.argo,
              ];
              if (rest.length > 0)
                cur =
                  halves(rest, cur, CHIP_H, "chip", f, key, sx, cw, () => "") +
                  GAP;
              return cur - GAP;
            },
      config:
        a.config.length === 0
          ? null
          : (t, f) =>
              halves(a.config, t, CHIP_H, "chip", f, key, sx, cw, () => ""),
      storage:
        a.claims.length === 0
          ? null
          : (t, f) => {
              let cur = t;
              for (const c of a.claims) {
                b.pushNode(
                  c,
                  "chip",
                  f,
                  key,
                  { x: sx, y: cur, w: cw, h: CHIP_H },
                  "L",
                );
                const pv = b.boundPv(c.id);
                if (pv) {
                  b.pushNode(
                    nodeOf(model, pv),
                    "chip",
                    f,
                    key,
                    { x: sx + cw + GAP, y: cur, w: cw, h: CHIP_H },
                    "R",
                  );
                }
                cur += CHIP_H + ROW_SPACE;
              }
              return cur - ROW_SPACE;
            },
    };
    let cursor = y + HEAD_TOP + HEAD_H + GAP;
    for (const id of SECTIONS) {
      const draw = fill[id];
      if (!draw) continue;
      const sKey = `section:${ns}:${id}`;
      const section = b.frameOf(
        sKey,
        "section",
        { x: x + PAD, y: cursor, w: CARD_W - 2 * PAD, h: 0 },
        key,
        ns,
        SECTION_LABEL[id],
      );
      section.section = id;
      const bottom = draw(cursor + SECTION_TOP, sKey);
      section.box.h = bottom + GAP - cursor;
      cursor += section.box.h + GAP;
    }
    frame.box.h = cursor - y + 4;
    return frame.box.h;
  }

  /** A platform namespace's block at (x, y): a row per owner, Argo CD object and the bare Pods. */
  function block(ns: string, x: number, y: number): number {
    const list = byNs.get(ns) ?? [];
    const a = b.analyse(list);
    const key = `card:${ns}`;
    const frame = b.frameOf(
      key,
      "card",
      { x, y, w: CARD_W, h: 0 },
      "platform",
      ns,
      ns,
    );
    b.header(ns, key, headBox(x, y), a);
    const rx = x + 8;
    const rw = CARD_W - 16;
    let cursor = y + HEAD_TOP + HEAD_H + GAP;
    const rows: (GraphNode | null)[] = [
      ...a.owners,
      ...a.argo,
      ...(a.bare.length > 0 ? [null] : []),
    ];
    for (const o of rows) {
      const pods = o ? (a.podsOf.get(o.id) ?? []) : a.bare;
      cursor = b.row(o, ns, pods, key, key, rx, cursor, rw, ROW_SQUARES) + 4;
    }
    // Everything else of a platform namespace is drawn by its header (decision 5).
    for (const n of [...a.entry, ...a.config, ...a.hpas, ...a.claims])
      parts.alias[n.id] = `head:${ns}`;
    for (const c of a.claims) {
      const pv = b.boundPv(c.id);
      if (pv) parts.alias[pv] = `head:${ns}`;
    }
    frame.box.h =
      (rows.length > 0 ? cursor - 4 : y + HEAD_TOP + HEAD_H) - y + 8;
    return frame.box.h;
  }

  /** Lays `list` out in rows of `used` columns from `y0`; returns the bottom of the last row. */
  function grid(
    list: string[],
    y0: number,
    build: (ns: string, x: number, y: number) => number,
  ): number {
    let rowTop = y0;
    let bottom = y0;
    list.forEach((ns, i) => {
      const col = i % used;
      if (col === 0 && i > 0) rowTop = bottom + ROW_GAP;
      const x = col * (CARD_W + COL_GAP);
      const h = build(ns, x, rowTop);
      container(`card:${ns}`, { x, y: rowTop, w: CARD_W, h }, rowTop);
      bottom = Math.max(bottom, rowTop + h);
    });
    return bottom;
  }

  const strip = layoutStrip(
    stripTiles(model, ids, input.missing),
    model,
    -FRAME_PAD,
    0,
    gridW + 2 * FRAME_PAD,
    open,
    keep,
  );
  if (strip) {
    parts.frames.push(strip.frame);
    parts.tiles.push(...strip.tiles);
    Object.assign(parts.alias, strip.alias);
  }
  let y = strip ? strip.bottom + ROW_GAP : 0;
  const stripChannel = y - ROW_GAP / 2;
  if (apps.length > 0) y = grid(apps, y, card) + ROW_GAP;
  if (platforms.length > 0) {
    const frame = b.frameOf(
      "platform",
      "platform",
      {
        x: -FRAME_PAD,
        y,
        w: Math.max(gridW + 2 * FRAME_PAD, strip?.width ?? 0),
        h: 0,
      },
      "",
      "",
      "Platform",
    );
    frame.box.h = grid(platforms, y + PLATFORM_HEAD, block) + 12 - y;
  }
  return {
    parts,
    ...b.finish(),
    containerOf: b.containerOf,
    containers,
    stripChannel,
    strips: b.strips,
  };
}

export { toScene };
