import type { GraphNamespace } from "../../../ipc/generated/GraphNamespace";
import type { GraphNode } from "../../../ipc/generated/GraphNode";
import type { GraphStatus } from "../../../ipc/generated/GraphStatus";
import type { NamespaceRole } from "../../../ipc/generated/NamespaceRole";
import type { PlatformBy } from "../../../ipc/generated/PlatformBy";
import {
  countText,
  linksOf,
  type MapModel,
  nodeOf,
  statusLine,
} from "../model";
import {
  type Box,
  boxCentre,
  FIT_PAD,
  type ItemLook,
  type Scene,
  type SceneEdge,
  type SceneFrame,
  type SceneHeader,
  type SceneParts,
  type SectionId,
} from "../scene";
import type { Point } from "./grouped";
import type { Container } from "./route";
import {
  CARD_SQUARES,
  podStrip,
  ROW_SQUARES,
  type SquareSize,
  stripPods,
} from "./squares";
import { layoutStrip, stripTiles } from "./strip";
import { fitText } from "./text";

/**
 * Architecture (map layouts spec §6): the `Cluster services` strip, a card per application
 * namespace in a grid by name, and the `Platform` box with a block per platform namespace.
 * Decisions 1 to 9 and 13 of the plan pin what the spec leaves open.
 */

export const CARD_W = 280;
export const COL_GAP = 28;
export const ROW_GAP = 28;
export const GAP = 8;
/** Rows of two-column items are this far apart, so a route crossing between them has room. */
const ROW_SPACE = 16;
/** How far the strip and the platform frame reach past the grid: to the gutter's middle. */
const FRAME_PAD = COL_GAP / 2;
const HEAD_TOP = 6;
const HEAD_H = 40;
/** Card edge to section edge, and card edge to items. */
const PAD = 12;
const INSET = 20;
/** Section top to its first item, under the section's label. */
const SECTION_TOP = 22;
const TILE_H = 40;
const CHIP_H = 28;
const BOX_HEAD = 38;
const ROW_H = 26;
const ROW_SQUARES_W = 63;
const PLATFORM_HEAD = 40;

/** How many card columns a canvas `width` px wide holds; 3 before it is measured. */
export function columnsFor(width: number | null): number {
  if (width === null || width <= 0) return 3;
  return Math.max(
    1,
    Math.floor((width - 2 * FIT_PAD + COL_GAP) / (CARD_W + COL_GAP)),
  );
}

const SECTIONS: readonly SectionId[] = [
  "entry",
  "workloads",
  "config",
  "storage",
];
const SECTION_LABEL: Readonly<Record<SectionId, string>> = {
  entry: "Entry",
  workloads: "Workloads",
  config: "Config and access",
  storage: "Storage",
};
const ENTRY_KINDS = ["Ingress", "Gateway", "HTTPRoute", "Service"];
const OWNER_KINDS = [
  "Deployment",
  "StatefulSet",
  "DaemonSet",
  "CronJob",
  "Job",
  "ReplicaSet",
];
const ARGO_KINDS = ["Application", "ApplicationSet", "AppProject"];
const CONFIG_KINDS = [
  "ServiceAccount",
  "Role",
  "RoleBinding",
  "ConfigMap",
  "Secret",
  "NetworkPolicy",
  "CiliumNetworkPolicy",
];
const PLATFORM_BY: Readonly<Record<PlatformBy, string>> = {
  setting: "Cluster setting",
  builtIn: "Built-in list",
  controller: "Class controller",
};
const WORST: readonly GraphStatus[] = [
  "critical",
  "warning",
  "nominal",
  "neutral",
];

/** What an item's icon and padding take from its width before the name, by look. */
const ROOM: Readonly<Record<ItemLook, number>> = {
  tile: 36,
  chip: 30,
  box: 40,
  row: 30 + ROW_SQUARES_W + 8,
  pods: 40,
};
const PX: Readonly<Record<ItemLook, number>> = {
  tile: 12,
  chip: 12,
  box: 13,
  row: 12,
  pods: 13,
};
const BOLD: Readonly<Record<ItemLook, boolean>> = {
  tile: true,
  chip: false,
  box: true,
  row: false,
  pods: true,
};

export interface ArchInput {
  model: MapModel;
  ids: readonly string[];
  /** The snapshot's namespace records (spec §4.4), with the menu's pending roles applied. */
  namespaces: readonly GraphNamespace[];
  /** The plurals the account cannot list. */
  missing: readonly string[];
  columns: number;
  /** The owner keys of open fold chips and the keys of open tiles. */
  open: ReadonlySet<string>;
  /** The selection and the search's matches: never folded. */
  keep: ReadonlySet<string>;
}

export interface ArchLayout {
  parts: SceneParts;
  /** Where each drawn node is, aliases included. */
  centres: Record<string, Point>;
  extent: Box;
  /** The card or platform block (`card:‹namespace›`) of each item and header. */
  containerOf: Record<string, string>;
  /** Cards and platform blocks, by frame key, for routing. */
  containers: Record<string, Container>;
  /** The y of the channel under the strip. */
  stripChannel: number;
  /** Each owner item's Pods, drawn or folded. */
  strips: Record<string, string[]>;
  /** Every frame, header, tile and item by key. */
  boxes: Record<string, Box>;
}

interface Analysis {
  owners: GraphNode[];
  podsOf: Map<string, string[]>;
  bare: string[];
  hpas: GraphNode[];
  argo: GraphNode[];
  entry: GraphNode[];
  config: GraphNode[];
  claims: GraphNode[];
}

const rankIn = (order: readonly string[]) => (kind: string) => {
  const i = order.indexOf(kind);
  return i < 0 ? order.length : i;
};
const sortBy = (order: readonly string[]) => {
  const rank = rankIn(order);
  return (a: GraphNode, b: GraphNode) =>
    rank(a.kind) - rank(b.kind) ||
    a.name.localeCompare(b.name, "en", { numeric: true }) ||
    a.id.localeCompare(b.id);
};
const nameOfId = (id: string) =>
  id.slice(id.indexOf("/", id.indexOf("/") + 1) + 1);

export function layoutArchitecture(input: ArchInput): ArchLayout {
  const { model, ids, open, keep } = input;
  const drawn = new Set(ids);
  const nodes = ids.map((id) => nodeOf(model, id));
  const kindOf = (id: string) => nodeOf(model, id).kind;
  const records = new Map(input.namespaces.map((r) => [r.namespace, r]));
  const parts: SceneParts = {
    frames: [],
    headers: [],
    items: [],
    squares: [],
    chips: [],
    tiles: [],
    lines: [],
    alias: {},
  };
  const containerOf: Record<string, string> = {};
  const containers: Record<string, Container> = {};
  const strips: Record<string, string[]> = {};

  // The owner a node is drawn in: its topmost drawn owner (decision 2).
  const ownerAbove = (id: string) =>
    linksOf(model, id).find(
      (l) =>
        !l.out &&
        l.rel === "owns" &&
        drawn.has(l.other) &&
        OWNER_KINDS.includes(kindOf(l.other)),
    )?.other;
  const top = (id: string) => {
    const seen = new Set([id]);
    let cur = id;
    for (
      let up = ownerAbove(cur);
      up !== undefined && !seen.has(up);
      up = ownerAbove(cur)
    ) {
      seen.add(up);
      cur = up;
    }
    return cur;
  };
  const scaled = (h: GraphNode) =>
    linksOf(model, h.id).find(
      (l) => l.out && l.rel === "scales" && drawn.has(l.other),
    )?.other;
  const boundPv = (claim: string) =>
    linksOf(model, claim).find(
      (l) =>
        l.out &&
        l.rel === "volume" &&
        drawn.has(l.other) &&
        kindOf(l.other) === "PersistentVolume",
    )?.other;

  const byNs = new Map<string, GraphNode[]>();
  for (const n of nodes) {
    if (n.namespace !== "")
      byNs.set(n.namespace, [...(byNs.get(n.namespace) ?? []), n]);
  }
  const roleOf = (ns: string): NamespaceRole =>
    records.get(ns)?.role ?? "application";
  const names = [...byNs.keys()].sort((a, b) => a.localeCompare(b));
  const apps = names.filter((ns) => roleOf(ns) === "application");
  const platforms = names.filter((ns) => roleOf(ns) === "platform");
  const used = Math.max(
    1,
    Math.min(input.columns, Math.max(apps.length, platforms.length)),
  );
  const gridW = used * CARD_W + (used - 1) * COL_GAP;

  function analyse(list: GraphNode[]): Analysis {
    const a: Analysis = {
      owners: [],
      podsOf: new Map(),
      bare: [],
      hpas: [],
      argo: [],
      entry: [],
      config: [],
      claims: [],
    };
    for (const n of list) {
      if (n.kind === "Pod") {
        const t = top(n.id);
        if (t === n.id) a.bare.push(n.id);
        else a.podsOf.set(t, [...(a.podsOf.get(t) ?? []), n.id]);
      } else if (OWNER_KINDS.includes(n.kind)) {
        const t = top(n.id);
        if (t === n.id) a.owners.push(n);
        else parts.alias[n.id] = t;
      } else if (n.kind === "HorizontalPodAutoscaler") a.hpas.push(n);
      else if (ARGO_KINDS.includes(n.kind)) a.argo.push(n);
      else if (ENTRY_KINDS.includes(n.kind)) a.entry.push(n);
      else if (n.kind === "PersistentVolumeClaim") a.claims.push(n);
      // Every other namespaced kind, the policies and RBAC kinds included, is config.
      else a.config.push(n);
    }
    a.owners.sort(sortBy(OWNER_KINDS));
    a.hpas.sort(sortBy([]));
    a.argo.sort(sortBy(ARGO_KINDS));
    a.entry.sort(sortBy(ENTRY_KINDS));
    a.config.sort(sortBy(CONFIG_KINDS));
    a.claims.sort(sortBy([]));
    return a;
  }

  function pushNode(
    node: GraphNode,
    look: ItemLook,
    frame: string,
    within: string,
    box: Box,
    side: "L" | "R",
    sub = "",
  ): void {
    parts.items.push({
      key: node.id,
      node,
      look,
      frame,
      box,
      name: fitText(node.name, box.w - ROOM[look], PX[look], BOLD[look]),
      sub,
      title: `${node.kind} ${node.name}, ${statusLine(node)}`,
      side,
    });
    containerOf[node.id] = within;
  }

  /** The Pods of `key` as squares from (x, y) in width `w`; folded ones alias to `key`. */
  function squares(
    key: string,
    pods: string[],
    x: number,
    y: number,
    w: number,
    size: SquareSize,
  ) {
    const strip = podStrip(
      key,
      stripPods(model, pods, keep),
      x,
      y,
      w,
      open.has(key),
      size,
    );
    parts.squares.push(...strip.squares);
    if (strip.chip) parts.chips.push(strip.chip);
    const shown = new Set(strip.squares.map((s) => s.id));
    for (const p of pods) if (!shown.has(p)) parts.alias[p] = key;
    strips[key] = pods;
    return strip.height;
  }

  /** An owner's box, or the namespace's `Pods` item, with its squares; returns its bottom. */
  function ownerBox(
    owner: GraphNode | null,
    ns: string,
    pods: string[],
    frame: string,
    within: string,
    x: number,
    y: number,
    w: number,
  ): number {
    const key = owner ? owner.id : `pods:${ns}`;
    const height =
      pods.length > 0
        ? squares(key, pods, x + 10, y + BOX_HEAD, w - 20, CARD_SQUARES)
        : 0;
    const box = {
      x,
      y,
      w,
      h: pods.length > 0 ? BOX_HEAD + height + 10 : BOX_HEAD,
    };
    if (owner) {
      pushNode(owner, "box", frame, within, box, "R", statusLine(owner));
    } else {
      parts.items.push({
        key,
        node: null,
        look: "pods",
        frame,
        box,
        name: "Pods",
        sub: countText(pods.length, "Pod", "Pods"),
        title: `Pods without an owner in ${ns}`,
        side: "R",
      });
      containerOf[key] = within;
    }
    return box.y + box.h;
  }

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
      pushNode(n, look, frame, within, box, col === 0 ? "L" : "R", sub(n));
    });
    return y + Math.ceil(list.length / 2) * (h + ROW_SPACE) - ROW_SPACE;
  }

  function header(
    ns: string,
    frame: string,
    x: number,
    y: number,
    list: GraphNode[],
    a: Analysis,
  ): void {
    const rec = records.get(ns);
    const role = roleOf(ns);
    const box = { x: x + 8, y: y + HEAD_TOP, w: CARD_W - 16, h: HEAD_H };
    const sub =
      role === "platform"
        ? rec?.platformBy
          ? PLATFORM_BY[rec.platformBy]
          : ""
        : countText(list.length, "object", "objects");
    const deployers = rec?.deployedBy ?? [];
    const badge =
      deployers.length === 0
        ? ""
        : deployers.length === 1
          ? `Argo CD · ${nameOfId(deployers[0])}`
          : `Argo CD · ${deployers.length} Applications`;
    const pods = [...a.podsOf.values()].flat().concat(a.bare);
    const statuses = new Set([
      ...a.owners.map((o) => o.status),
      ...pods.map((p) => nodeOf(model, p).status),
    ]);
    const header: SceneHeader = {
      key: `head:${ns}`,
      frame,
      namespace: ns,
      role,
      box,
      name: fitText(ns, box.w - 54, 13, true),
      title: [ns, sub, badge].filter(Boolean).join(", "),
      sub,
      status: WORST.find((s) => statuses.has(s)) ?? "neutral",
      badge,
    };
    parts.headers.push(header);
    containerOf[header.key] = frame;
  }

  function frameOf(
    key: string,
    kind: SceneFrame["kind"],
    box: Box,
    parent: string,
    ns: string,
    label: string,
  ): SceneFrame {
    const frame: SceneFrame = {
      key,
      kind,
      box,
      label,
      sub: "",
      status: null,
      parent,
      namespace: ns,
      role: ns === "" ? null : roleOf(ns),
      section: null,
    };
    parts.frames.push(frame);
    return frame;
  }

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
    const a = analyse(list);
    const key = `card:${ns}`;
    const frame = frameOf(key, "card", { x, y, w: CARD_W, h: 0 }, "", ns, ns);
    header(ns, key, x, y, list, a);
    const sx = x + INSET;
    const iw = CARD_W - 2 * INSET;
    const cw = (iw - GAP) / 2;
    const placedHpa = new Set<string>();
    const fill: Record<
      SectionId,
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
                  ownerBox(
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
                  const target = scaled(h);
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
                cur = ownerBox(null, ns, a.bare, f, key, sx, cur, iw) + GAP;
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
                pushNode(
                  c,
                  "chip",
                  f,
                  key,
                  { x: sx, y: cur, w: cw, h: CHIP_H },
                  "L",
                );
                const pv = boundPv(c.id);
                if (pv) {
                  pushNode(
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
      const section = frameOf(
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
    const a = analyse(list);
    const key = `card:${ns}`;
    const frame = frameOf(
      key,
      "card",
      { x, y, w: CARD_W, h: 0 },
      "platform",
      ns,
      ns,
    );
    header(ns, key, x, y, list, a);
    const rx = x + 8;
    const rw = CARD_W - 16;
    let cursor = y + HEAD_TOP + HEAD_H + GAP;
    const rows: (GraphNode | null)[] = [
      ...a.owners,
      ...a.argo,
      ...(a.bare.length > 0 ? [null] : []),
    ];
    for (const o of rows) {
      const rkey = o ? o.id : `pods:${ns}`;
      const pods = o ? (a.podsOf.get(o.id) ?? []) : a.bare;
      const height =
        pods.length > 0
          ? squares(
              rkey,
              pods,
              rx + rw - 8 - ROW_SQUARES_W,
              cursor + 9,
              ROW_SQUARES_W,
              ROW_SQUARES,
            )
          : 0;
      const box = {
        x: rx,
        y: cursor,
        w: rw,
        h: pods.length > 0 ? Math.max(ROW_H, height + 18) : ROW_H,
      };
      if (o) pushNode(o, "row", key, key, box, "R");
      else {
        parts.items.push({
          key: rkey,
          node: null,
          look: "row",
          frame: key,
          box,
          name: "Pods",
          sub: "",
          title: `Pods without an owner in ${ns}`,
          side: "R",
        });
        containerOf[rkey] = key;
      }
      cursor += box.h + 4;
    }
    // Everything else of a platform namespace is drawn by its header (decision 5).
    for (const n of [...a.entry, ...a.config, ...a.hpas, ...a.claims])
      parts.alias[n.id] = `head:${ns}`;
    for (const c of a.claims) {
      const pv = boundPv(c.id);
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
    const frame = frameOf(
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
  // Each container shares its frame's box object, so later code sees one box per card.
  for (const f of parts.frames) {
    const c = containers[f.key];
    if (c) c.box = f.box;
  }

  const boxes: Record<string, Box> = {};
  for (const f of parts.frames) boxes[f.key] = f.box;
  for (const h of parts.headers) boxes[h.key] = h.box;
  for (const t of parts.tiles) boxes[t.key] = t.box;
  for (const i of parts.items) boxes[i.key] = i.box;

  const centres: Record<string, Point> = {};
  for (const [id, key] of Object.entries(parts.alias)) {
    if (boxes[key]) centres[id] = boxCentre(boxes[key]);
  }
  for (const t of parts.tiles) {
    if (t.id) centres[t.id] = boxCentre(t.box);
    for (const r of t.rows) if (!boxes[r.id]) centres[r.id] = boxCentre(r.box);
  }
  for (const i of parts.items) if (i.node) centres[i.key] = boxCentre(i.box);
  for (const s of parts.squares) centres[s.id] = boxCentre(s.box);

  const tops = parts.frames.filter((f) => f.parent === "").map((f) => f.box);
  const x0 = Math.min(0, ...tops.map((b) => b.x));
  const y0 = Math.min(0, ...tops.map((b) => b.y));
  const x1 = Math.max(0, ...tops.map((b) => b.x + b.w));
  const y1 = Math.max(0, ...tops.map((b) => b.y + b.h));
  return {
    parts,
    centres,
    extent: { x: x0, y: y0, w: x1 - x0, h: y1 - y0 },
    containerOf,
    containers,
    stripChannel,
    strips,
    boxes,
  };
}

/** The scene MapCanvas draws: Architecture's parts and its edges, with no icons or boxes. */
export function toScene(layout: ArchLayout, edges: SceneEdge[]): Scene {
  const e = layout.extent;
  return {
    icons: [],
    boxes: [],
    edges,
    hulls: [],
    extent: {
      x0: e.x,
      y0: e.y,
      x1: e.x + e.w,
      y1: e.y + e.h,
      lab: 0,
      cx: e.x + e.w / 2,
      cy: e.y + e.h / 2,
    },
    centres: layout.centres,
    tree: null,
    parts: layout.parts,
  };
}
