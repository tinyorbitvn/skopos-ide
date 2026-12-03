import type { GraphNode } from "../../../ipc/generated/GraphNode";
import { countText, linksOf, nodeOf, statusLine } from "../model";
import type { SceneFrame, SceneItem, SectionId } from "../scene";
import {
  BOX_HEAD,
  type PartsInput,
  type PartsLayout,
  partsBuilder,
} from "./partsBuilder";
import { CARD_SQUARES, podStrip, type StripPod, stripPods } from "./squares";
import { FIT, fitText, textW, wrapText } from "./text";

/**
 * Grouped (map layouts spec §8), placed as the board's layout B (`mcLayoutB`, `mcNsB`): a
 * `Cluster` row of groups on top, the application namespaces in one column of dashed frames with
 * their objects in columns by level, the platform namespaces on a shelf in a `Platform` frame,
 * and Argo CD Applications as frames around the namespaces they deploy. Decisions D1 to D9 of
 * the phase 4 plan pin what the spec leaves open.
 */

export interface GroupedInput extends PartsInput {
  /** The drawer's map: the cluster row shows only groups with items (spec §8). */
  compact?: boolean;
}

/** A namespace frame's columns, left to right (board `MC_BCOLS`). */
export type Column = "entry" | "route" | "svc" | "own" | "cfg" | "rb" | "role";
export const COLUMNS: readonly Column[] = [
  "entry",
  "route",
  "svc",
  "own",
  "cfg",
  "rb",
  "role",
];
const COLUMN_OF: Readonly<Record<string, Column>> = {
  Ingress: "entry",
  Gateway: "entry",
  HTTPRoute: "route",
  Service: "svc",
  NetworkPolicy: "svc",
  CiliumNetworkPolicy: "svc",
  HorizontalPodAutoscaler: "svc",
  Deployment: "own",
  StatefulSet: "own",
  DaemonSet: "own",
  CronJob: "own",
  Job: "own",
  ReplicaSet: "own",
  Pod: "own",
  Application: "own",
  ApplicationSet: "own",
  ConfigMap: "cfg",
  Secret: "cfg",
  ServiceAccount: "cfg",
  PersistentVolumeClaim: "cfg",
  AppProject: "cfg",
  RoleBinding: "rb",
  Role: "role",
};
/** A namespaced kind's column; a kind the map does not know sits with the config. */
export const columnOf = (kind: string): Column => COLUMN_OF[kind] ?? "cfg";

/** The cluster row's groups, left to right, and the kinds each holds. */
export type GroupId = Extract<
  SectionId,
  "entry" | "storage" | "access" | "policies"
>;
export const GROUPS: readonly GroupId[] = [
  "entry",
  "storage",
  "access",
  "policies",
];
export const GROUP_LABEL: Readonly<Record<GroupId, string>> = {
  entry: "Entry",
  storage: "Storage",
  access: "Cluster-wide access",
  policies: "Policies",
};
const GROUP_KINDS: Readonly<Record<GroupId, readonly string[]>> = {
  entry: ["LoadBalancer", "IngressClass", "GatewayClass"],
  storage: ["StorageClass", "PersistentVolume"],
  access: ["ClusterRoleBinding", "ClusterRole"],
  policies: ["CiliumClusterwideNetworkPolicy"],
};
/** The plurals whose absence from the account's view a group reports (spec §13.2). */
const GROUP_PLURALS: Readonly<Record<GroupId, readonly string[]>> = {
  entry: ["ingressclasses", "gatewayclasses"],
  storage: ["storageclasses", "persistentvolumes"],
  access: ["clusterroles", "clusterrolebindings"],
  policies: ["ciliumclusterwidenetworkpolicies"],
};
/** A cluster-scoped kind's group; a kind the map does not know sits in `Entry`. */
const groupOf = (kind: string): GroupId =>
  GROUPS.find((g) => GROUP_KINDS[g].includes(kind)) ?? "entry";
export const NOT_VISIBLE = "Not visible to this account";

/** A circle's cell: its icon over a name of up to three 12 px lines. */
export const CIRCLE_W = 72;
/** A LoadBalancer's circle is wider, so an address fits on a line. */
export const LB_W = 80;
const LINE_H = 15;
const circleH = (lines: number) => 47 + lines * LINE_H;
/** Owner boxes: 170 wide in an application namespace, 132 to 200 in a platform one. */
export const OWN_W = 170;
const OWN_MIN = 132;
const OWN_MAX = 200;
/** A Storage group's StorageClass box. */
const CLASS_W = 124;
/** A namespace frame's header (its corner tab) and the gaps between rows and stacked cells. */
export const TAB_H = 26;
const ROW_GAP = 14;
const CELL_GAP = 6;
/** A row of an owner box: its name line, then its Pods. */
const ROW_NAME = 20;
/** A cluster row group's label line, and its inset. */
const GROUP_HEAD = 30;
/** The line a group's `Not visible to this account` note takes above its items. */
const NOTE_LINE = 14;
const GROUP_PAD = 14;
const GROUP_GAP = 12;
/** The cluster row's label line, and the gap between application-column units. */
const CLUSTER_HEAD = 34;
const UNIT_GAP = 24;
/** The Platform frame's label line. */
const PLATFORM_HEAD = 30;
/** An Argo CD frame's tab row: the tab, or the Applications' chips. */
const ARGO_TAB_Y = 4;
const ARGO_TAB_H = 26;
const ARGO_CHIPS = 3;
/** The widest a header lets a namespace's name make its frame (spec §13.4). */
const HEAD_MAX = 360;

/**
 * Channel widths by key (decision D7): `lane`, `strip`, `slot`, `shelf:‹row›`,
 * `gap:‹frame›:‹i›`, `top:‹frame›`, `margin:‹argo frame›` and `astrip:‹argo frame›`. A key left
 * out takes its default; `groupedScene` widens the ones its routes need.
 */
export type Room = ReadonlyMap<string, number>;
export const NO_ROOM: Room = new Map();
export const DEFAULT_ROOM = {
  lane: 32,
  strip: 40,
  slot: 12,
  shelf: 16,
  pad: 14,
  gap: 30,
  top: 14,
  margin: 14,
  astrip: 12,
} as const;

/**
 * Where routes leave an area for the lane: straight onto it from the application column, or from
 * a Platform shelf slot up the slot's gap (`x`) to the channel above its row (`shelf`).
 */
export type Door =
  | { kind: "lane" }
  | { kind: "slot"; x: number; shelf: number; row: number };

/** A namespace frame's routing grid: its vertical channels and the one under its header. */
export interface Grid {
  frame: string;
  /** x of the channel left of each column, then of the one right of the last. */
  gaps: number[];
  /** y of the channel between the header and the first row. */
  top: number;
  door: Door;
  /** The Argo CD frame that holds it, or "". */
  argo: string;
}

/** An Argo CD frame's channels: the one under its tab row, and the margin left of its frames. */
export interface ArgoArea {
  frame: string;
  /** y of the channel under the tab row. */
  strip: number;
  /** x of the channel left of its namespace frames. */
  margin: number;
  door: Door;
}

/** Where an item sits, for routing. */
export type Place =
  | { kind: "cell"; grid: string; col: number }
  | { kind: "tab"; argo: string }
  | { kind: "cluster" };

export interface GroupedLayout extends PartsLayout {
  places: Record<string, Place>;
  grids: Record<string, Grid>;
  argos: Record<string, ArgoArea>;
  /** x of the lane left of the application column. */
  lane: number;
  /** y of the channel above each Platform shelf row. */
  shelves: number[];
  /** Each Platform shelf slot's gap: its x, from its shelf channel down to the slot's bottom. */
  slots: { x: number; lo: number; hi: number }[];
  /** Every channel's width as laid out, by its `Room` key. */
  widths: Record<string, number>;
}

const natural = (a: string, b: string) =>
  a.localeCompare(b, "en", { numeric: true });
const byName = (a: GraphNode, b: GraphNode) =>
  natural(a.name, b.name) || a.id.localeCompare(b.id);

export function layoutGrouped(
  input: GroupedInput,
  room: Room = NO_ROOM,
): GroupedLayout {
  const { model, open, keep } = input;
  const b = partsBuilder(input);
  const { parts } = b;
  const drawn = new Set(input.ids);
  const kindOf = (id: string) => nodeOf(model, id).kind;
  const records = new Map(input.namespaces.map((r) => [r.namespace, r]));
  const widths: Record<string, number> = {};
  const width = (key: string, def: number) => {
    const w = Math.max(def, room.get(key) ?? 0);
    widths[key] = w;
    return w;
  };
  const slots: GroupedLayout["slots"] = [];
  const places: Record<string, Place> = {};
  const grids: Record<string, Grid> = {};
  const argos: Record<string, ArgoArea> = {};

  // Argo CD (decision D5): an Application frames the drawn namespaces its `deployedBy` records
  // name; Applications that share a namespace share a frame.
  const deployers = (ns: string) =>
    (records.get(ns)?.deployedBy ?? []).filter(
      (id) => drawn.has(id) && kindOf(id) === "Application",
    );
  const names = [...b.apps, ...b.platforms];
  const link = new Map<string, string>();
  const find = (k: string): string => {
    let cur = k;
    while (link.has(cur) && link.get(cur) !== cur) cur = link.get(cur) ?? cur;
    return cur;
  };
  const join = (x: string, y: string) => {
    if (!link.has(x)) link.set(x, x);
    if (!link.has(y)) link.set(y, y);
    const [rx, ry] = [find(x), find(y)];
    if (rx !== ry) link.set(rx, ry);
  };
  for (const ns of names)
    for (const app of deployers(ns)) join(`ns:${ns}`, app);
  const comps = new Map<string, { apps: string[]; spaces: string[] }>();
  for (const k of link.keys()) {
    const root = find(k);
    const c = comps.get(root) ?? { apps: [], spaces: [] };
    if (k.startsWith("ns:")) c.spaces.push(k.slice(3));
    else c.apps.push(k);
    comps.set(root, c);
  }
  const tabbed = new Set<string>();
  interface Unit {
    key: string;
    spaces: string[];
    apps: string[];
  }
  const appUnits: Unit[] = [];
  const shelfUnits: Unit[] = [];
  const inArgo = new Set<string>();
  for (const c of comps.values()) {
    c.apps.sort((x, y) =>
      natural(nodeOf(model, x).name, nodeOf(model, y).name),
    );
    c.spaces.sort(natural);
    for (const a of c.apps) tabbed.add(a);
    for (const s of c.spaces) inArgo.add(s);
    const unit = { key: `argo:${c.apps[0]}`, spaces: c.spaces, apps: c.apps };
    // A frame sits in the application column when any namespace it holds is an application one.
    if (c.spaces.some((s) => b.roleOf(s) === "application"))
      appUnits.push(unit);
    else shelfUnits.push(unit);
  }
  for (const ns of b.apps)
    if (!inArgo.has(ns))
      appUnits.push({ key: `ns:${ns}`, spaces: [ns], apps: [] });
  for (const ns of b.platforms)
    if (!inArgo.has(ns))
      shelfUnits.push({ key: `ns:${ns}`, spaces: [ns], apps: [] });
  const first = (u: Unit) => u.spaces[0];
  appUnits.sort((x, y) => natural(first(x), first(y)));
  shelfUnits.sort((x, y) => natural(first(x), first(y)));

  // The parts every area places.
  function pushCircle(
    n: GraphNode,
    x: number,
    y: number,
    w: number,
    frame: string,
    within: string,
  ): number {
    const lines = wrapText(n.name, w, 12, false, 3);
    const h = circleH(lines.length);
    b.pushNode(n, "circle", frame, within, { x, y, w, h }, "R");
    const it = parts.items[parts.items.length - 1];
    it.lines = lines;
    return h;
  }
  const directOwner = (id: string) =>
    linksOf(model, id).find(
      (l) => !l.out && l.rel === "owns" && drawn.has(l.other),
    )?.other;

  /** An owner's box (spec §8): its header, then one row per owned ReplicaSet or Job with its Pods. */
  function ownerBox(
    owner: GraphNode,
    pods: string[],
    x: number,
    y: number,
    w: number,
    frame: string,
  ): number {
    const children = input.ids
      .filter(
        (id) =>
          parts.alias[id] === owner.id &&
          (kindOf(id) === "ReplicaSet" || kindOf(id) === "Job"),
      )
      .map((id) => nodeOf(model, id))
      .sort(byName);
    if (children.length === 0)
      return b.ownerBox(owner, owner.namespace, pods, frame, frame, x, y, w);
    const strip = stripPods(model, pods, keep);
    const rowIds = new Set(children.map((c) => c.id));
    const direct: StripPod[] = [];
    const byRow = new Map<string, StripPod[]>();
    for (const p of strip) {
      const up = directOwner(p.id);
      if (up !== undefined && rowIds.has(up))
        byRow.set(up, [...(byRow.get(up) ?? []), p]);
      else direct.push(p);
    }
    const shown = new Set<string>();
    const add = (
      key: string,
      list: StripPod[],
      sx: number,
      sy: number,
      sw: number,
    ) => {
      const s = podStrip(key, list, sx, sy, sw, open.has(key), CARD_SQUARES);
      for (const q of s.squares) {
        parts.squares.push({ ...q, owner: owner.id });
        shown.add(q.id);
      }
      if (s.chip) parts.chips.push(s.chip);
      return s.height;
    };
    let cy = y + BOX_HEAD;
    if (direct.length > 0) cy += add(owner.id, direct, x + 10, cy, w - 20) + 8;
    const rows: NonNullable<SceneItem["rows"]> = [];
    for (const c of children) {
      const list = byRow.get(c.id) ?? [];
      const rx = x + 8;
      const rw = w - 16;
      const h =
        list.length > 0
          ? ROW_NAME + add(c.id, list, rx + 8, cy + ROW_NAME, rw - 16) + 8
          : ROW_NAME + 4;
      rows.push({
        id: c.id,
        box: { x: rx, y: cy, w: rw, h },
        name: fitText(c.name, rw - 24, 12),
        sub: statusLine(c),
        title: `${c.kind} ${c.name}, ${statusLine(c)}`,
        status: c.status,
      });
      cy += h + 6;
    }
    for (const p of pods) if (!shown.has(p)) parts.alias[p] = owner.id;
    b.strips[owner.id] = pods;
    const box = { x, y, w, h: cy - y + 2 };
    b.pushNode(owner, "box", frame, frame, box, "R", statusLine(owner));
    parts.items[parts.items.length - 1].rows = rows;
    return y + box.h;
  }

  // A namespace frame (decision D3): columns by level, a row per owner.
  interface Plan {
    ns: string;
    list: GraphNode[];
    cols: Column[];
    ow: number;
    w: number;
    head: number;
  }
  const headNeed = (ns: string) => Math.min(HEAD_MAX, b.tabNeed(ns));
  function plan(ns: string): Plan {
    const list = (b.byNs.get(ns) ?? []).filter((n) => !tabbed.has(n.id));
    const platform = b.roleOf(ns) === "platform";
    const a = b.analyse(list);
    const have = new Set<Column>();
    for (const n of list) {
      if (n.kind === "Pod" || parts.alias[n.id] !== undefined) continue;
      have.add(columnOf(n.kind));
    }
    if (a.bare.length > 0 || a.owners.length > 0) have.add("own");
    const cols = COLUMNS.filter((c) => have.has(c));
    let ow = platform ? OWN_MIN : OWN_W;
    while (
      platform &&
      ow < OWN_MAX &&
      a.owners.some((o) => textW(o.name, 13, true) / FIT > ow - 40)
    )
      ow += 4;
    const pad = (i: number) =>
      width(
        `gap:ns:${ns}:${i}`,
        i === 0 || i === cols.length ? DEFAULT_ROOM.pad : DEFAULT_ROOM.gap,
      );
    let colsW = 0;
    cols.forEach((c, i) => {
      colsW += pad(i) + (c === "own" ? ow : CIRCLE_W);
    });
    colsW += pad(cols.length);
    const head = headNeed(ns);
    return { ns, list, cols, ow, w: Math.max(colsW, head), head };
  }

  function placeFrame(
    p: Plan,
    x: number,
    y: number,
    parent: string,
    door: Door,
    argo: string,
  ): number {
    const { ns, list, cols, ow } = p;
    const key = `ns:${ns}`;
    const frame = b.frameOf(
      key,
      "namespace",
      { x, y, w: p.w, h: 0 },
      parent,
      ns,
      ns,
    );
    const a = b.analyse(list);
    b.header(ns, key, { x, y, w: Math.min(p.w, p.head), h: TAB_H }, a, {
      look: "tab",
    });
    const topH = width(`top:${key}`, DEFAULT_ROOM.top);
    const top = y + TAB_H + topH / 2;
    const colX: Partial<Record<Column, number>> = {};
    const colIndex: Partial<Record<Column, number>> = {};
    const gaps: number[] = [];
    let cx = x;
    cols.forEach((c, i) => {
      const g = width(
        `gap:${key}:${i}`,
        i === 0 ? DEFAULT_ROOM.pad : DEFAULT_ROOM.gap,
      );
      gaps.push(cx + g / 2);
      cx += g;
      colX[c] = cx;
      colIndex[c] = i;
      cx += c === "own" ? ow : CIRCLE_W;
    });
    gaps.push(cx + width(`gap:${key}:${cols.length}`, DEFAULT_ROOM.pad) / 2);
    grids[key] = { frame: key, gaps, top, door, argo };
    const cell = (id: string, col: Column) => {
      places[id] = { kind: "cell", grid: key, col: colIndex[col] ?? 0 };
    };

    // Rows: an owner each, the bare Pods, and Applications; what links to them joins their row.
    const rowY0 = y + TAB_H + topH;
    const owners: { key: string; node: GraphNode | null }[] = [
      ...a.owners.map((o) => ({ key: o.id, node: o })),
      ...(a.bare.length > 0 ? [{ key: `pods:${ns}`, node: null }] : []),
      ...list
        .filter(
          (n) =>
            columnOf(n.kind) === "own" &&
            !a.owners.includes(n) &&
            n.kind !== "Pod" &&
            parts.alias[n.id] === undefined,
        )
        .sort(byName)
        .map((n) => ({ key: n.id, node: n })),
    ];
    type Cells = Record<
      "entry" | "route" | "svc" | "cfg" | "rb" | "role",
      GraphNode[]
    >;
    interface Row {
      own: { key: string; node: GraphNode | null } | null;
      cells: Cells;
      /** A RoleBinding's id → the Role drawn level with it. */
      pair: Map<string, string>;
    }
    const empty = (): Cells => ({
      entry: [],
      route: [],
      svc: [],
      cfg: [],
      rb: [],
      role: [],
    });
    const rows: Row[] = owners.map((o) => ({
      own: o,
      cells: empty(),
      pair: new Map(),
    }));
    const rowOf = new Map<string, number>();
    owners.forEach((o, i) => {
      rowOf.set(o.key, i);
    });
    for (const [o, pods] of a.podsOf)
      for (const pod of pods) rowOf.set(pod, rowOf.get(o) ?? -1);
    for (const pod of a.bare) rowOf.set(pod, rowOf.get(`pods:${ns}`) ?? -1);
    const rowFor = (id: string) =>
      rowOf.get(id) ?? rowOf.get(parts.alias[id] ?? "");
    const newRow = () => {
      rows.push({ own: null, cells: empty(), pair: new Map() });
      return rows.length - 1;
    };
    const put = (
      n: GraphNode,
      col: "entry" | "route" | "svc",
      targets: string[],
    ) => {
      const t = targets.map(rowFor).find((r) => r !== undefined && r >= 0);
      const ri = t ?? newRow();
      rows[ri].cells[col].push(n);
      rowOf.set(n.id, ri);
    };
    const outs = (n: GraphNode, rel?: string) =>
      linksOf(model, n.id)
        .filter((l) => l.out && (rel === undefined || l.rel === rel))
        .map((l) => l.other);
    const of = (col: Column) =>
      list
        .filter(
          (n) =>
            columnOf(n.kind) === col &&
            n.kind !== "Pod" &&
            parts.alias[n.id] === undefined,
        )
        .sort(byName);
    const svcCol = of("svc");
    for (const n of svcCol.filter((n) => n.kind === "Service"))
      put(n, "svc", outs(n, "selects"));
    for (const n of of("route")) put(n, "route", outs(n, "routes"));
    for (const n of of("entry")) put(n, "entry", outs(n, "routes"));
    for (const n of svcCol.filter((n) => n.kind !== "Service"))
      put(n, "svc", outs(n));

    // Config joins the row of the first owner (or config) that uses it, a binding the row of its
    // ServiceAccount and a Role the row of its binding (decision D3); the rest share one last row.
    const firstRow = (id: string) => {
      let best = Number.POSITIVE_INFINITY;
      for (const l of linksOf(model, id)) {
        const r = rowFor(l.other);
        if (r !== undefined && r >= 0) best = Math.min(best, r);
      }
      return best;
    };
    let loose = -1;
    const rowOrLoose = (r: number) => {
      if (Number.isFinite(r)) return r;
      if (loose < 0) loose = newRow();
      return loose;
    };
    const ORDER = [
      "ConfigMap",
      "Secret",
      "ServiceAccount",
      "PersistentVolumeClaim",
    ];
    const rank = (k: string) => {
      const i = ORDER.indexOf(k);
      return i < 0 ? ORDER.length : i;
    };
    const cfg = of("cfg").sort(
      (p1, p2) =>
        firstRow(p1.id) - firstRow(p2.id) ||
        rank(p1.kind) - rank(p2.kind) ||
        byName(p1, p2),
    );
    for (const n of cfg) {
      const ri = rowOrLoose(firstRow(n.id));
      rows[ri].cells.cfg.push(n);
      rowOf.set(n.id, ri);
    }
    const roles = of("role");
    const paired = new Set<string>();
    for (const n of of("rb")) {
      const sa = outs(n, "binds")
        .map(rowFor)
        .find((r) => r !== undefined && r >= 0);
      const ri = rowOrLoose(sa ?? firstRow(n.id));
      rows[ri].cells.rb.push(n);
      rowOf.set(n.id, ri);
      const role = outs(n, "grants").find(
        (t) => roles.some((r) => r.id === t) && !paired.has(t),
      );
      if (role) {
        paired.add(role);
        rows[ri].pair.set(n.id, role);
        rowOf.set(role, ri);
      }
    }
    for (const n of roles) {
      if (paired.has(n.id)) continue;
      const ri = rowOrLoose(firstRow(n.id));
      rows[ri].cells.role.push(n);
      rowOf.set(n.id, ri);
    }

    let ry = rowY0;
    for (const row of rows) {
      let h = 0;
      if (row.own) {
        const ox = colX.own ?? x;
        cell(row.own.key, "own");
        if (row.own.node === null) {
          h = b.ownerBox(null, ns, a.bare, key, key, ox, ry, ow) - ry;
        } else if (
          columnOf(row.own.node.kind) === "own" &&
          a.owners.includes(row.own.node)
        ) {
          h =
            ownerBox(
              row.own.node,
              a.podsOf.get(row.own.key) ?? [],
              ox,
              ry,
              ow,
              key,
            ) - ry;
        } else {
          h = pushCircle(row.own.node, ox, ry, CIRCLE_W, key, key);
        }
      }
      const at = new Map<string, number>();
      const stack = (c: Column, nodes: GraphNode[], from: number) => {
        let cy = from;
        for (const n of nodes) {
          cell(n.id, c);
          at.set(n.id, cy);
          cy += pushCircle(n, colX[c] ?? x, cy, CIRCLE_W, key, key) + CELL_GAP;
        }
        return nodes.length > 0 ? cy - CELL_GAP : from;
      };
      for (const c of ["entry", "route", "svc", "cfg"] as const)
        h = Math.max(h, stack(c, row.cells[c], ry) - ry);
      // A binding level with its ServiceAccount, its Role level with it; other Roles under those.
      let rcur = ry;
      let lcur = ry;
      for (const n of row.cells.rb) {
        const sa = outs(n, "binds")
          .map((t) => at.get(t))
          .find((v) => v !== undefined);
        const yy = Math.max(rcur, sa ?? rcur);
        cell(n.id, "rb");
        let hh = pushCircle(n, colX.rb ?? x, yy, CIRCLE_W, key, key);
        const role = row.pair.get(n.id);
        if (role) {
          cell(role, "role");
          hh = Math.max(
            hh,
            pushCircle(
              nodeOf(model, role),
              colX.role ?? x,
              yy,
              CIRCLE_W,
              key,
              key,
            ),
          );
          lcur = yy + hh + CELL_GAP;
        }
        rcur = yy + hh + CELL_GAP;
        h = Math.max(h, yy + hh - ry);
      }
      h = Math.max(h, stack("role", row.cells.role, lcur) - ry);
      ry += h + ROW_GAP;
    }
    const bottom = rows.length > 0 ? ry - ROW_GAP : rowY0;
    frame.box.h = bottom + DEFAULT_ROOM.pad - y;
    return frame.box.h;
  }

  // An Argo CD frame (decision D5): its tab row over its namespace frames.
  interface ArgoPlan {
    unit: Unit;
    plans: Plan[];
    chips: { node: GraphNode; w: number }[];
    hidden: number;
    tabW: number;
    margin: number;
    strip: number;
    w: number;
  }
  function argoPlan(u: Unit): ArgoPlan {
    const plans = u.spaces.map(plan);
    const margin = width(`margin:${u.key}`, DEFAULT_ROOM.margin);
    const strip = width(`astrip:${u.key}`, DEFAULT_ROOM.astrip);
    const nodes = u.apps.map((id) => nodeOf(model, id));
    let chips: { node: GraphNode; w: number }[] = [];
    let hidden = 0;
    let tabW: number;
    if (nodes.length === 1) {
      const n = nodes[0];
      tabW = Math.ceil(
        Math.min(
          HEAD_MAX,
          36 +
            textW(n.name, 12, true) / FIT +
            8 +
            textW(statusLine(n), 11) / FIT +
            10,
        ),
      );
    } else {
      const isOpen = open.has(u.key);
      const kept = nodes.filter((n) => keep.has(n.id));
      const rest = nodes.filter((n) => !keep.has(n.id));
      const room = Math.max(0, ARGO_CHIPS - kept.length);
      const shownNodes =
        isOpen || rest.length <= room + 1
          ? nodes
          : [...kept, ...rest.slice(0, room)].sort(byName);
      hidden = nodes.length - shownNodes.length;
      chips = shownNodes.map((n) => ({
        node: n,
        w: Math.ceil(Math.min(160, 30 + textW(n.name, 12) / FIT + 18)),
      }));
      tabW =
        chips.reduce((s, c) => s + c.w + 6, 0) +
        (hidden > 0 || isOpen ? 40 : 0);
    }
    const inner = Math.max(...plans.map((p) => p.w));
    const w = Math.max(margin + inner + 10, 8 + tabW + 8);
    return { unit: u, plans, chips, hidden, tabW, margin, strip, w };
  }
  function placeArgo(ap: ArgoPlan, x: number, y: number, door: Door): number {
    const { unit: u, plans, margin, strip } = ap;
    const frame = b.frameOf(u.key, "argo", { x, y, w: ap.w, h: 0 }, "", "", "");
    const nodes = u.apps.map((id) => nodeOf(model, id));
    frame.label =
      nodes.length === 1 ? nodes[0].name : `${nodes.length} Applications`;
    frame.status = nodes.length === 1 ? nodes[0].status : null;
    const ty = y + ARGO_TAB_Y;
    if (nodes.length === 1) {
      const n = nodes[0];
      b.pushNode(
        n,
        "tab",
        u.key,
        u.key,
        { x: x + 8, y: ty, w: ap.tabW, h: ARGO_TAB_H },
        "R",
        statusLine(n),
      );
      places[n.id] = { kind: "tab", argo: u.key };
    } else {
      let cx = x + 8;
      const shown = new Set<string>();
      for (const c of ap.chips) {
        b.pushNode(
          c.node,
          "chip",
          u.key,
          u.key,
          { x: cx, y: ty, w: c.w, h: ARGO_TAB_H },
          "R",
        );
        places[c.node.id] = { kind: "tab", argo: u.key };
        shown.add(c.node.id);
        cx += c.w + 6;
      }
      if (ap.hidden > 0 || open.has(u.key))
        parts.chips.push({
          owner: u.key,
          box: { x: cx, y: ty + 5, w: 34, h: 16 },
          hidden: ap.hidden,
          open: open.has(u.key),
        });
      for (const n of nodes) if (!shown.has(n.id)) parts.alias[n.id] = u.key;
    }
    let fy = y + ARGO_TAB_Y + ARGO_TAB_H + strip;
    argos[u.key] = {
      frame: u.key,
      strip: y + ARGO_TAB_Y + ARGO_TAB_H + strip / 2,
      margin: x + margin / 2,
      door,
    };
    for (const p of plans) {
      fy += placeFrame(p, x + margin, fy, u.key, door, u.key) + ROW_GAP;
    }
    frame.box.h = fy - ROW_GAP + 10 - y;
    return frame.box.h;
  }

  // The cluster row (decision D2).
  const laneW = width("lane", DEFAULT_ROOM.lane);
  const slotW = width("slot", DEFAULT_ROOM.slot);
  const nsx = laneW + slotW;
  const lane = laneW / 2;
  const clusterNodes = input.ids
    .map((id) => nodeOf(model, id))
    .filter((n) => n.namespace === "");
  const inGroup = new Map<GroupId, GraphNode[]>();
  for (const n of clusterNodes) {
    const g = groupOf(n.kind);
    inGroup.set(g, [...(inGroup.get(g) ?? []), n]);
  }
  const classOf = (pv: string) =>
    linksOf(model, pv).find(
      (l) =>
        l.out &&
        l.rel === "class" &&
        drawn.has(l.other) &&
        kindOf(l.other) === "StorageClass",
    )?.other;
  let cluster: SceneFrame | null = null;
  let stripChannel = 0;
  let y0 = 0;
  const groupFrames: SceneFrame[] = [];
  const shown = GROUPS.filter(
    (g) =>
      (inGroup.get(g) ?? []).length > 0 ||
      (!input.compact &&
        GROUP_PLURALS[g].some((p) => input.missing.includes(p))),
  );
  if (shown.length > 0) {
    cluster = b.frameOf(
      "strip:cluster",
      "strip",
      { x: 0, y: 0, w: 0, h: 0 },
      "",
      "",
      "Cluster",
    );
    let gx = 10;
    const gy = CLUSTER_HEAD;
    for (const g of shown) {
      const key = `group:${g}`;
      const f = b.frameOf(
        key,
        "section",
        { x: gx, y: gy, w: 0, h: 0 },
        cluster.key,
        "",
        GROUP_LABEL[g],
      );
      f.section = g;
      const list = inGroup.get(g) ?? [];
      const missing = GROUP_PLURALS[g].some((p) => input.missing.includes(p));
      if (missing) f.sub = NOT_VISIBLE;
      // A note shares the group with the items the account may list: they start under its line.
      const head = GROUP_HEAD + (missing && list.length > 0 ? NOTE_LINE : 0);
      const order = GROUP_KINDS[g];
      const rank = (k: string) =>
        order.indexOf(k) < 0 ? order.length : order.indexOf(k);
      const sorted = [...list].sort(
        (p, q) => rank(p.kind) - rank(q.kind) || byName(p, q),
      );
      let x = gx + GROUP_PAD;
      let bottom = gy + head;
      for (const n of sorted) {
        if (n.kind === "PersistentVolume" && classOf(n.id) !== undefined)
          continue;
        places[n.id] = { kind: "cluster" };
        if (n.kind === "StorageClass") {
          const pvs = input.ids.filter(
            (id) => kindOf(id) === "PersistentVolume" && classOf(id) === n.id,
          );
          const top = gy + head;
          const sh =
            pvs.length > 0
              ? b.squares(
                  n.id,
                  pvs,
                  x + 8,
                  top + BOX_HEAD,
                  CLASS_W - 16,
                  CARD_SQUARES,
                )
              : 0;
          const h = pvs.length > 0 ? BOX_HEAD + sh + 10 : BOX_HEAD;
          b.pushNode(
            n,
            "box",
            key,
            cluster.key,
            { x, y: top, w: CLASS_W, h },
            "R",
            countText(pvs.length, "volume", "volumes"),
          );
          bottom = Math.max(bottom, top + h);
          x += CLASS_W + GROUP_GAP;
        } else {
          const w = n.kind === "LoadBalancer" ? LB_W : CIRCLE_W;
          bottom = Math.max(
            bottom,
            gy + head + pushCircle(n, x, gy + head, w, key, cluster.key),
          );
          x += w;
        }
      }
      const textNeed =
        Math.max(
          textW(GROUP_LABEL[g], 11, true),
          f.sub ? textW(f.sub, 11) : 0,
        ) /
          FIT +
        24;
      f.box.w = Math.ceil(
        Math.max(x - gx + (list.length > 0 ? GROUP_PAD : 0), textNeed),
      );
      f.box.h = bottom + 10 - gy;
      if (missing && list.length === 0)
        f.box.h = Math.max(f.box.h, GROUP_HEAD + 20);
      groupFrames.push(f);
      gx += f.box.w + GROUP_GAP;
    }
    const gh = Math.max(...groupFrames.map((f) => f.box.h));
    for (const f of groupFrames) f.box.h = gh;
    cluster.box.h = CLUSTER_HEAD + gh + 10;
    cluster.box.w = gx - GROUP_GAP + 10;
    const sw = width("strip", DEFAULT_ROOM.strip);
    stripChannel = cluster.box.h + sw / 2;
    y0 = cluster.box.h + sw;
  }

  // The application column (decision D3), then the Platform shelf.
  let y = y0;
  let right = cluster ? cluster.box.w : 0;
  for (const u of appUnits) {
    if (u.apps.length > 0) {
      const ap = argoPlan(u);
      y += placeArgo(ap, nsx, y, { kind: "lane" }) + UNIT_GAP;
      right = Math.max(right, nsx + ap.w);
    } else {
      const p = plan(u.spaces[0]);
      y += placeFrame(p, nsx, y, "", { kind: "lane" }, "") + UNIT_GAP;
      right = Math.max(right, nsx + p.w);
    }
  }
  const shelves: number[] = [];
  if (shelfUnits.length > 0) {
    const pf = b.frameOf(
      "platform",
      "platform",
      { x: laneW, y, w: 0, h: 0 },
      "",
      "",
      "Platform",
    );
    pf.sub = countText(
      shelfUnits.reduce((s, u) => s + u.spaces.length, 0),
      "namespace",
      "namespaces",
    );
    const plansOf = shelfUnits.map((u) =>
      u.apps.length > 0
        ? { u, ap: argoPlan(u), p: null }
        : { u, ap: null, p: plan(u.spaces[0]) },
    );
    const limit = Math.max(960, right - nsx);
    let row = 0;
    let shelfH = width("shelf:0", DEFAULT_ROOM.shelf);
    shelves.push(y + PLATFORM_HEAD + shelfH / 2);
    let py = y + PLATFORM_HEAD + shelfH;
    let px = nsx;
    let rowH = 0;
    for (const { ap, p } of plansOf) {
      const w = ap ? ap.w : (p?.w ?? 0);
      if (px > nsx && px + w > nsx + limit) {
        row += 1;
        shelfH = width(`shelf:${row}`, DEFAULT_ROOM.shelf);
        shelves.push(py + rowH + shelfH / 2);
        py += rowH + shelfH;
        px = nsx;
        rowH = 0;
      }
      const door: Door = {
        kind: "slot",
        x: px - slotW / 2,
        shelf: shelves[row],
        row,
      };
      const h = ap
        ? placeArgo(ap, px, py, door)
        : p
          ? placeFrame(p, px, py, pf.key, door, "")
          : 0;
      // A shelf's Argo CD frame belongs to the Platform frame too.
      if (ap) {
        const f = parts.frames.find((fr) => fr.key === ap.unit.key);
        if (f) f.parent = pf.key;
      }
      slots.push({ x: door.x, lo: shelves[row], hi: py + h });
      rowH = Math.max(rowH, h);
      right = Math.max(right, px + w);
      px += w + slotW;
    }
    pf.box.h = py + rowH + 14 - y;
    pf.box.w = right + 10 - laneW;
  }
  if (cluster) cluster.box.w = Math.max(cluster.box.w, right + 10);
  const pf = parts.frames.find((f) => f.key === "platform");
  if (pf) pf.box.w = Math.max(pf.box.w, (cluster?.box.w ?? 0) - laneW);

  const done = b.finish();
  return {
    parts,
    ...done,
    containerOf: b.containerOf,
    containers: b.containers,
    stripChannel,
    strips: b.strips,
    places,
    grids,
    argos,
    lane,
    shelves,
    slots,
    widths,
  };
}
