import type { GraphNode } from "../../../ipc/generated/GraphNode";
import { nodeOf } from "../model";
import type { ItemLook, SectionId } from "../scene";
import {
  type Analysis,
  BOLD,
  CHIP_H,
  GAP,
  HEAD_H,
  HEAD_TOP,
  LABEL_H,
  type PartsInput,
  type PartsLayout,
  PX,
  partsBuilder,
  ROOM,
  TILE_H,
} from "./partsBuilder";
import { ROW_SQUARES } from "./squares";
import { layoutStrip, stripTiles } from "./strip";
import { FIT, textW } from "./text";

/**
 * Lanes (map layouts spec §7): the `Cluster services` strip, then three lanes (`Entry`,
 * `Workloads`, `Config and storage`) across one dashed band per application namespace, by name,
 * and a last `Platform` band where items group by namespace inside each lane under a small
 * namespace label. Decisions 1 to 8 of the phase 3 plan pin what the spec leaves open.
 */

export type LaneId = Extract<SectionId, "entry" | "workloads" | "config">;

export const LANES: readonly LaneId[] = ["entry", "workloads", "config"];
export const LANE_LABEL: Readonly<Record<LaneId, string>> = {
  entry: "Entry",
  workloads: "Workloads",
  config: "Config and storage",
};

/**
 * The column left of the bands where each lane's name reads upwards, on an 18 px pill 4 px into
 * the lane: wide enough that a path in the first band's left gap (12 px left of it) runs right of
 * the pill.
 */
export const NAME_W = 38;
export const BAND_MIN = 240;
export const BAND_MAX = 320;
/** Between two bands; the gutter at its middle is the one both bands' routes share. */
export const BAND_GAP = 24;
/** A band's edge to its items on the left, and on the right, where the band's own edges run. */
export const ITEM_LEFT = 10;
export const ITEM_RIGHT = 28;
/**
 * The right gutter a band needs for `runs` edges at rest: 4 px a run, 8 px off the items and 2 px
 * off the band's edge, and room for a path's run or two; never less than ITEM_RIGHT.
 */
export const gutterFor = (runs: number) => Math.max(ITEM_RIGHT, 4 * runs + 16);
/** A lane's frame reaches this far above and below its tallest cell. */
const LANE_PAD = 8;
const LANE_GAP = 12;
/** The strip's bottom to the bands' top. */
const STRIP_GAP = 28;
/** The lane name's type, as the frames' labels. */
const NAME_PX = 11;

export type LanesInput = PartsInput;

/** The width a name in `look` needs in a band, items' insets included. */
const need = (name: string, look: ItemLook) =>
  textW(name, PX[look], BOLD[look]) / FIT + ROOM[look] + ITEM_LEFT + ITEM_RIGHT;
/** A header's name: 54 px of the card look's 16 px inset header, 50 px of a label's. */
const headNeed = (ns: string) => textW(ns, 13, true) / FIT + 54 + 16;
const labelNeed = (ns: string) =>
  textW(ns, 13, true) / FIT + 50 + ITEM_LEFT + ITEM_RIGHT;
const clampBand = (w: number) =>
  Math.max(BAND_MIN, Math.min(BAND_MAX, Math.ceil(w)));

interface Band {
  key: string;
  /** The namespace, or "" for the platform band. */
  ns: string;
  x: number;
  w: number;
  /** The right gutter, where the band's own edges run: ITEM_RIGHT or wider. */
  gutter: number;
  a: Analysis | null;
}

/**
 * `gutters` widens a band's right gutter (by its key: `band:‹ns›` or `platform`) past ITEM_RIGHT,
 * so its edges at rest have room; the band's items keep their width.
 */
export function layoutLanes(
  input: LanesInput,
  gutters: ReadonlyMap<string, number> = new Map(),
): PartsLayout {
  const { model, ids, open, keep } = input;
  const b = partsBuilder(input);
  const { parts, containers, byNs, apps, platforms } = b;
  const analysis = new Map(
    [...apps, ...platforms].map((ns) => [ns, b.analyse(byNs.get(ns) ?? [])]),
  );
  const an = (ns: string) => analysis.get(ns) as Analysis;
  const pvsOf = (claims: GraphNode[]) =>
    claims.flatMap((c) => {
      const pv = b.boundPv(c.id);
      return pv ? [nodeOf(model, pv)] : [];
    });

  // Widths: each band as wide as its widest cell, at least BAND_MIN, at most BAND_MAX (decision 1),
  // plus what its gutter needs past ITEM_RIGHT.
  const appWidth = (ns: string) => {
    const a = an(ns);
    return clampBand(
      Math.max(
        headNeed(ns),
        ...a.entry.map((n) => need(n.name, "tile")),
        ...a.owners.map((n) => need(n.name, "box")),
        ...(a.bare.length > 0 ? [need("Pods", "pods")] : []),
        ...[...a.hpas, ...a.argo, ...a.config, ...a.claims].map((n) =>
          need(n.name, "chip"),
        ),
        ...pvsOf(a.claims).map((n) => need(n.name, "chip")),
      ),
    );
  };
  const platformWidth = () =>
    clampBand(
      Math.max(
        0,
        ...platforms.flatMap((ns) => {
          const a = an(ns);
          return [
            labelNeed(ns),
            ...a.entry.map((n) => need(n.name, "chip")),
            ...[...a.owners, ...a.argo].map((n) => need(n.name, "row")),
          ];
        }),
      ),
    );
  const bands: Band[] = [];
  let x = NAME_W;
  const gutterOf = (key: string) =>
    Math.max(ITEM_RIGHT, gutters.get(key) ?? ITEM_RIGHT);
  for (const ns of apps) {
    const key = `band:${ns}`;
    const gutter = gutterOf(key);
    const w = appWidth(ns) + gutter - ITEM_RIGHT;
    bands.push({ key, ns, x, w, gutter, a: an(ns) });
    x += w + BAND_GAP;
  }
  if (platforms.length > 0) {
    const gutter = gutterOf("platform");
    const w = platformWidth() + gutter - ITEM_RIGHT;
    bands.push({ key: "platform", ns: "", x, w, gutter, a: null });
    x += w + BAND_GAP;
  }
  const right = bands.length > 0 ? x - BAND_GAP : 0;

  const strip = layoutStrip(
    stripTiles(model, ids, input.missing),
    model,
    0,
    0,
    right + 8,
    open,
    keep,
  );
  if (strip) {
    parts.frames.push(strip.frame);
    parts.tiles.push(...strip.tiles);
    Object.assign(parts.alias, strip.alias);
  }
  const headY = strip ? strip.bottom + STRIP_GAP : 0;
  // Lanes run across the scene: under the whole strip, which may be wider than the bands.
  const across = Math.max(right + 8, strip?.width ?? 0);
  const stripChannel = headY - STRIP_GAP / 2;

  // Bands and their headers; their heights are set once the lanes are placed.
  for (const band of bands) {
    const box = { x: band.x, y: headY, w: band.w, h: 0 };
    if (band.ns === "")
      b.frameOf("platform", "platform", box, "", "", "Platform");
    else {
      b.frameOf(band.key, "band", box, "", band.ns, band.ns);
      b.header(
        band.ns,
        band.key,
        { x: band.x + 8, y: headY + HEAD_TOP, w: band.w - 16, h: HEAD_H },
        an(band.ns),
      );
    }
    containers[band.key] = {
      box,
      inner: [band.x + 5, band.x + band.w - 12],
      outer: [band.x - BAND_GAP / 2, band.x + band.w + BAND_GAP / 2],
      channel: stripChannel,
    };
  }

  const iw = (band: Band) => band.w - ITEM_LEFT - band.gutter;

  /** One column of items from `y`; returns the bottom of the last. */
  function column(
    list: GraphNode[],
    y: number,
    h: number,
    look: ItemLook,
    band: Band,
    sub: (n: GraphNode) => string,
  ): number {
    let cur = y;
    for (const n of list) {
      b.pushNode(
        n,
        look,
        band.key,
        band.key,
        { x: band.x + ITEM_LEFT, y: cur, w: iw(band), h },
        "R",
        sub(n),
      );
      cur += h + GAP;
    }
    return list.length > 0 ? cur - GAP : y;
  }

  /** An application band's cell in `lane` from `y`; returns its bottom. */
  function appCell(band: Band, lane: LaneId, y: number): number {
    const a = band.a as Analysis;
    const ns = band.ns;
    const ix = band.x + ITEM_LEFT;
    if (lane === "entry")
      return column(a.entry, y, TILE_H, "tile", band, (n) => n.kind);
    if (lane === "config") {
      let cur = column(a.config, y, CHIP_H, "chip", band, () => "");
      if (a.config.length > 0 && a.claims.length > 0) cur += GAP;
      for (const c of a.claims) {
        cur = column([c], cur, CHIP_H, "chip", band, () => "") + GAP;
        const pv = b.boundPv(c.id);
        if (pv)
          cur =
            column([nodeOf(model, pv)], cur, CHIP_H, "chip", band, () => "") +
            GAP;
      }
      return a.claims.length > 0 ? cur - GAP : cur;
    }
    let cur = y;
    const placedHpa = new Set<string>();
    for (const o of a.owners) {
      cur =
        b.ownerBox(
          o,
          ns,
          a.podsOf.get(o.id) ?? [],
          band.key,
          band.key,
          ix,
          cur,
          iw(band),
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
        cur = column(mine, cur, CHIP_H, "chip", band, () => "") + GAP;
    }
    if (a.bare.length > 0)
      cur =
        b.ownerBox(null, ns, a.bare, band.key, band.key, ix, cur, iw(band)) +
        GAP;
    const rest = [...a.hpas.filter((h) => !placedHpa.has(h.id)), ...a.argo];
    if (rest.length > 0)
      cur = column(rest, cur, CHIP_H, "chip", band, () => "") + GAP;
    return cur > y ? cur - GAP : y;
  }

  // The lane each platform namespace's header (with the menu) sits in: the first with rows.
  const rowsIn = (ns: string, lane: LaneId) => {
    const a = an(ns);
    return lane === "entry"
      ? a.entry.length
      : lane === "workloads"
        ? a.owners.length + a.argo.length + (a.bare.length > 0 ? 1 : 0)
        : 0;
  };
  const headLane = new Map(
    platforms.map((ns) => [
      ns,
      LANES.find((l) => rowsIn(ns, l) > 0) ?? ("config" as LaneId),
    ]),
  );

  /** The platform band's cell in `lane`: per namespace, its label and its rows (decision 4). */
  function platformCell(band: Band, lane: LaneId, y: number): number {
    let cur = y;
    for (const ns of platforms) {
      const a = an(ns);
      const first = headLane.get(ns) === lane;
      if (rowsIn(ns, lane) === 0 && !first) continue;
      b.header(
        ns,
        band.key,
        { x: band.x + ITEM_LEFT, y: cur, w: iw(band), h: LABEL_H },
        a,
        first
          ? { look: "label" }
          : { key: `head:${ns}:${lane}`, look: "label", menu: false },
      );
      cur += LABEL_H + 4;
      if (lane === "entry")
        cur = column(a.entry, cur, CHIP_H, "chip", band, () => "") + GAP;
      else if (lane === "workloads") {
        const rows: (GraphNode | null)[] = [
          ...a.owners,
          ...a.argo,
          ...(a.bare.length > 0 ? [null] : []),
        ];
        for (const o of rows) {
          const pods = o ? (a.podsOf.get(o.id) ?? []) : a.bare;
          cur =
            b.row(
              o,
              ns,
              pods,
              band.key,
              band.key,
              band.x + ITEM_LEFT,
              cur,
              iw(band),
              ROW_SQUARES,
            ) + 4;
        }
        cur += GAP - 4;
      } else cur += GAP - 4;
    }
    return cur > y ? cur - GAP : y;
  }
  // Everything else of a platform namespace is drawn by its header (decision 4).
  for (const ns of platforms) {
    const a = an(ns);
    for (const n of [...a.config, ...a.hpas, ...a.claims])
      parts.alias[n.id] = `head:${ns}`;
    for (const pv of pvsOf(a.claims)) parts.alias[pv.id] = `head:${ns}`;
  }

  // Lanes: each as tall as its tallest cell, at least as tall as its upright name (decision 3).
  let top = headY + HEAD_TOP + HEAD_H + GAP;
  if (bands.length > 0) {
    for (const lane of LANES) {
      const inside = top + LANE_PAD;
      let h = textW(LANE_LABEL[lane], NAME_PX, true) + 16;
      for (const band of bands) {
        const bottom =
          band.ns === ""
            ? platformCell(band, lane, inside)
            : appCell(band, lane, inside);
        h = Math.max(h, bottom - inside);
      }
      const frame = b.frameOf(
        `lane:${lane}`,
        "lane",
        { x: 0, y: top, w: across, h: h + 2 * LANE_PAD },
        "",
        "",
        LANE_LABEL[lane],
      );
      frame.section = lane;
      top += frame.box.h + LANE_GAP;
    }
  }
  const bottom = top - LANE_GAP + 6;
  for (const f of parts.frames) {
    if (f.kind === "band" || f.kind === "platform") f.box.h = bottom - headY;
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
