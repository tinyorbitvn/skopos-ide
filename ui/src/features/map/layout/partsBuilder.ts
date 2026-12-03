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
  type HeaderLook,
  type ItemLook,
  type Scene,
  type SceneEdge,
  type SceneFrame,
  type SceneHeader,
  type SceneParts,
} from "../scene";
import type { Point } from "./geometry";
import type { Container } from "./route";
import { CARD_SQUARES, podStrip, type SquareSize, stripPods } from "./squares";
import { FIT, fitText, textW } from "./text";

/**
 * What Architecture and Lanes build their parts with (map layouts spec §5.1, §5.2, §5.5): how a
 * namespace's nodes sort into kinds, owner boxes with Pod squares, items, headers and frames.
 * Decisions 2, 3, 5 and 9 of the phase 2 plan live here.
 */

export const GAP = 8;
export const HEAD_TOP = 6;
export const HEAD_H = 40;
/** A label header: a platform namespace's name above its rows in a Lanes cell. */
export const LABEL_H = 22;
export const TILE_H = 40;
export const CHIP_H = 28;
export const BOX_HEAD = 38;
export const ROW_H = 26;
export const ROW_SQUARES_W = 63;
/** A tab header's status dot and inset before the name, and its menu button after the text. */
export const TAB_ROOM = 22 + 36;

export const ENTRY_KINDS = ["Ingress", "Gateway", "HTTPRoute", "Service"];
export const OWNER_KINDS = [
  "Deployment",
  "StatefulSet",
  "DaemonSet",
  "CronJob",
  "Job",
  "ReplicaSet",
];
export const ARGO_KINDS = ["Application", "ApplicationSet", "AppProject"];
const CONFIG_KINDS = [
  "ServiceAccount",
  "Role",
  "RoleBinding",
  "ConfigMap",
  "Secret",
  "NetworkPolicy",
  "CiliumNetworkPolicy",
];
export const PLATFORM_BY: Readonly<Record<PlatformBy, string>> = {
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
export const ROOM: Readonly<Record<ItemLook, number>> = {
  tile: 36,
  chip: 30,
  box: 40,
  row: 30 + ROW_SQUARES_W + 8,
  pods: 40,
  circle: 0,
  tab: 36,
};
export const PX: Readonly<Record<ItemLook, number>> = {
  tile: 12,
  chip: 12,
  box: 13,
  row: 12,
  pods: 13,
  circle: 12,
  tab: 12,
};
export const BOLD: Readonly<Record<ItemLook, boolean>> = {
  tile: true,
  chip: false,
  box: true,
  row: false,
  pods: true,
  circle: false,
  tab: true,
};

/** What every parts layout reads. */
export interface PartsInput {
  model: MapModel;
  ids: readonly string[];
  /** The snapshot's namespace records (spec §4.4), with the menu's pending roles applied. */
  namespaces: readonly GraphNamespace[];
  /** The plurals the account cannot list. */
  missing: readonly string[];
  /** The owner keys of open fold chips and the keys of open tiles. */
  open: ReadonlySet<string>;
  /** The selection and the search's matches: never folded. */
  keep: ReadonlySet<string>;
}

/** What a parts layout (Architecture or Lanes) hands its edges and MapCanvas. */
export interface PartsLayout {
  parts: SceneParts;
  /** Where each drawn node is, aliases included. */
  centres: Record<string, Point>;
  extent: Box;
  /** The container (a card, a platform block or a band) of each item and header, by frame key. */
  containerOf: Record<string, string>;
  /** Cards, platform blocks and bands, by frame key, for routing. */
  containers: Record<string, Container>;
  /** The y of the channel under the strip. */
  stripChannel: number;
  /** Each owner item's Pods, drawn or folded. */
  strips: Record<string, string[]>;
  /** Every frame, header, tile and item by key. */
  boxes: Record<string, Box>;
}

/** A namespace's drawn nodes, sorted into what each layout places. */
export interface Analysis {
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

export interface PartsBuilder {
  parts: SceneParts;
  containerOf: Record<string, string>;
  containers: Record<string, Container>;
  strips: Record<string, string[]>;
  /** The drawn namespaced nodes by namespace. */
  byNs: Map<string, GraphNode[]>;
  /** The drawn namespaces by name, application ones and platform ones. */
  apps: string[];
  platforms: string[];
  roleOf(ns: string): NamespaceRole;
  analyse(list: GraphNode[]): Analysis;
  /** The drawn target an autoscaler scales. */
  scaled(h: GraphNode): string | undefined;
  /** The drawn PersistentVolume a claim is bound to. */
  boundPv(claim: string): string | undefined;
  pushNode(
    node: GraphNode,
    look: ItemLook,
    frame: string,
    within: string,
    box: Box,
    side: "L" | "R",
    sub?: string,
  ): void;
  /** The Pods of `key` as squares from (x, y) in width `w`; folded ones alias to `key`. Returns their height. */
  squares(
    key: string,
    pods: string[],
    x: number,
    y: number,
    w: number,
    size: SquareSize,
  ): number;
  /** An owner's box, or the namespace's `Pods` item, with its squares; returns its bottom. */
  ownerBox(
    owner: GraphNode | null,
    ns: string,
    pods: string[],
    frame: string,
    within: string,
    x: number,
    y: number,
    w: number,
  ): number;
  /** A platform row: an owner, an Argo CD object or the bare Pods, with up to six 8 px squares. */
  row(
    o: GraphNode | null,
    ns: string,
    pods: string[],
    frame: string,
    within: string,
    x: number,
    y: number,
    w: number,
    size: SquareSize,
  ): number;
  /** The width a `tab` header needs for the namespace's name, sub line and badge in full. */
  tabNeed(ns: string): number;
  /** The namespace's header (spec §5.5) in `box`; `key` defaults to `head:‹ns›`. */
  header(
    ns: string,
    frame: string,
    box: Box,
    a: Analysis,
    opts?: { key?: string; look?: HeaderLook; menu?: boolean },
  ): SceneHeader;
  frameOf(
    key: string,
    kind: SceneFrame["kind"],
    box: Box,
    parent: string,
    ns: string,
    label: string,
  ): SceneFrame;
  /** Boxes by key, centres and the extent of the top frames, once every part is placed. */
  finish(): Pick<PartsLayout, "boxes" | "centres" | "extent">;
}

export function partsBuilder(input: PartsInput): PartsBuilder {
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

  function row(
    o: GraphNode | null,
    ns: string,
    pods: string[],
    frame: string,
    within: string,
    x: number,
    y: number,
    w: number,
    size: SquareSize,
  ): number {
    const rkey = o ? o.id : `pods:${ns}`;
    const height =
      pods.length > 0
        ? squares(
            rkey,
            pods,
            x + w - 8 - ROW_SQUARES_W,
            y + 9,
            ROW_SQUARES_W,
            size,
          )
        : 0;
    const box = {
      x,
      y,
      w,
      h: pods.length > 0 ? Math.max(ROW_H, height + 18) : ROW_H,
    };
    if (o) pushNode(o, "row", frame, within, box, "R");
    else {
      parts.items.push({
        key: rkey,
        node: null,
        look: "row",
        frame,
        box,
        name: "Pods",
        sub: "",
        title: `Pods without an owner in ${ns}`,
        side: "R",
      });
      containerOf[rkey] = within;
    }
    return box.y + box.h;
  }

  /** What a header says beside the name: its sub line and its Argo CD badge. */
  function says(ns: string): { sub: string; badge: string } {
    const rec = records.get(ns);
    const list = byNs.get(ns) ?? [];
    const sub =
      roleOf(ns) === "platform"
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
    return { sub, badge };
  }
  /**
   * A tab header's name, sub line and badge in `room`: the name first, then the sub line and the
   * badge, each after a gap and cut with `…` to what is left, or left out under 24 px.
   */
  const tabLine = (ns: string, sub: string, badge: string, room: number) => {
    const name = fitText(ns, room, 13, true);
    let left = room - textW(name, 13, true) / FIT;
    const after = (text: string, px: number) => {
      const r = left - 8;
      if (text === "" || r < 24) return "";
      const out = fitText(text, r, px);
      left = r - textW(out, px) / FIT;
      return out;
    };
    const s = after(sub, 12);
    return { name, sub: s, badge: after(badge, 11) };
  };
  /** A tab header's room after the name: its sub line and badge, each with a gap. */
  const tabTail = (sub: string, badge: string) =>
    (sub ? textW(sub, 12) / FIT + 8 : 0) +
    (badge ? textW(badge, 11) / FIT + 8 : 0);
  const tabNeed = (ns: string) => {
    const { sub, badge } = says(ns);
    return Math.ceil(
      textW(ns, 13, true) / FIT + TAB_ROOM + tabTail(sub, badge),
    );
  };

  function header(
    ns: string,
    frame: string,
    box: Box,
    a: Analysis,
    opts: { key?: string; look?: HeaderLook; menu?: boolean } = {},
  ): SceneHeader {
    const role = roleOf(ns);
    const { sub, badge } = says(ns);
    const pods = [...a.podsOf.values()].flat().concat(a.bare);
    const statuses = new Set([
      ...a.owners.map((o) => o.status),
      ...pods.map((p) => nodeOf(model, p).status),
    ]);
    const look = opts.look ?? "card";
    const room = look === "card" ? box.w - 54 : box.w - 50;
    // A tab's one line gives the name priority: the sub line, then the badge, take what is left.
    const line =
      look === "tab"
        ? tabLine(ns, sub, badge, box.w - TAB_ROOM)
        : { name: fitText(ns, room, 13, true), sub, badge };
    const h: SceneHeader = {
      key: opts.key ?? `head:${ns}`,
      frame,
      namespace: ns,
      role,
      box,
      name: line.name,
      title: [ns, sub, badge].filter(Boolean).join(", "),
      sub: look === "label" ? "" : line.sub,
      status: WORST.find((s) => statuses.has(s)) ?? "neutral",
      badge: look === "label" ? "" : line.badge,
      look,
      menu: opts.menu ?? true,
    };
    parts.headers.push(h);
    containerOf[h.key] = frame;
    return h;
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

  function finish(): Pick<PartsLayout, "boxes" | "centres" | "extent"> {
    // Each container shares its frame's box object, so later code sees one box per container.
    for (const f of parts.frames) {
      const c = containers[f.key];
      if (c) c.box = f.box;
    }
    return measureParts(parts);
  }

  return {
    parts,
    containerOf,
    containers,
    strips,
    byNs,
    apps,
    platforms,
    roleOf,
    analyse,
    scaled,
    boundPv,
    pushNode,
    squares,
    ownerBox,
    row,
    tabNeed,
    header,
    frameOf,
    finish,
  };
}

/** Boxes by key, centres and the extent of the top frames, from where the parts are. */
export function measureParts(
  parts: SceneParts,
): Pick<PartsLayout, "boxes" | "centres" | "extent"> {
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
  // An owner row aliases to its box, but is drawn, selected and reached on its own.
  for (const i of parts.items)
    for (const r of i.rows ?? []) centres[r.id] = boxCentre(r.box);
  for (const s of parts.squares) centres[s.id] = boxCentre(s.box);

  const tops = parts.frames.filter((f) => f.parent === "").map((f) => f.box);
  const x0 = Math.min(0, ...tops.map((b) => b.x));
  const y0 = Math.min(0, ...tops.map((b) => b.y));
  const x1 = Math.max(0, ...tops.map((b) => b.x + b.w));
  const y1 = Math.max(0, ...tops.map((b) => b.y + b.h));
  return {
    boxes,
    centres,
    extent: { x: x0, y: y0, w: x1 - x0, h: y1 - y0 },
  };
}

/** The scene MapCanvas draws: a parts layout and its edges, with no icons or boxes. */
export function toScene(layout: PartsLayout, edges: SceneEdge[]): Scene {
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
