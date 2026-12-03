import type { GraphNode } from "../../ipc/generated/GraphNode";
import type { GraphRel } from "../../ipc/generated/GraphRel";
import type { GraphStatus } from "../../ipc/generated/GraphStatus";
import type { NamespaceRole } from "../../ipc/generated/NamespaceRole";
import { ACCESS, USE } from "./layout/constants";
import { layoutCluster } from "./layout/force";
import {
  boxText,
  cellW,
  type Flow,
  leafSize,
  type Point,
  type Positions,
  type Rect,
} from "./layout/geometry";
import {
  boxRects,
  type GroupTree,
  groupedEdges,
  groupTree,
  layoutGrouped,
  ROOT,
} from "./layout/grouped";
import { layoutClusterLayered, layoutFocus } from "./layout/layered";
import { type MapModel, nodeOf } from "./model";

/**
 * The layouts of spec E §7.1 and map layouts spec §6 and §7. Force is offered on the cluster map
 * only; Architecture and Lanes draw `SceneParts` rather than icons and boxes.
 */
export type LayoutName =
  | "architecture"
  | "grouped"
  | "lanes"
  | "layered"
  | "force";

/** The layouts that draw `SceneParts`: MapCanvas builds their whole scene. */
export const PARTS_LAYOUTS: ReadonlySet<LayoutName> = new Set([
  "architecture",
  "lanes",
]);

/**
 * The layouts whose drawing moves by hand (map layouts spec §10): a drag on what they draw moves
 * it; in the others a drag anywhere pans.
 */
export const MOVED_BY_HAND: ReadonlySet<LayoutName> = new Set([
  "grouped",
  "layered",
  "force",
]);

export interface ArrangeOptions {
  layout: LayoutName;
  /** The cluster map, or an object map (page or drawer). */
  page: "cluster" | "object";
  flow: Flow;
  focusId: string;
}

/**
 * The layout's positions for the drawn ids, before any move by hand. `prev` is the
 * earlier result for the same options: Force starts from it.
 */
export function arrange(
  model: MapModel,
  ids: readonly string[],
  o: ArrangeOptions,
  prev?: Positions,
): Positions {
  // Architecture and Lanes place nothing by hand: MapCanvas calls their layout for a whole scene.
  if (PARTS_LAYOUTS.has(o.layout)) return {};
  if (o.layout === "grouped") {
    return layoutGrouped(model, ids, o.flow, o.focusId);
  }
  if (o.layout === "force") return layoutCluster(model, ids, prev);
  return o.page === "cluster"
    ? layoutClusterLayered(model, ids)
    : layoutFocus(model, ids, o.flow === "v");
}

/** A node drawn as an icon with its name. */
export interface SceneIcon {
  id: string;
  node: GraphNode;
  x: number;
  y: number;
  size: number;
}

/**
 * A Grouped box: an owner (with its node), a namespace, the outside, or the Cluster-wide
 * access box.
 */
export interface SceneBox {
  key: string;
  node: GraphNode | null;
  kind: string;
  namespace: string;
  rect: Rect;
  title: string;
  sub: string;
}

export type EdgeStyle = "own" | "net" | "use" | "access" | "bridge";

export interface SceneEdge {
  key: string;
  from: string;
  rel: GraphRel;
  to: string;
  /** The node ids the edge stands for: both ends, or a box and its Pods. */
  ids: string[];
  d: string;
  head: string;
  style: EdgeStyle;
  /** True when the two ends sit in different namespaces. */
  across: boolean;
  /** The hidden kinds a bridge passes through (spec H63). */
  via?: string[];
  /** Where the via mark sits. */
  mid?: Point;
  /** True when the edge is drawn at rest; false when only the path draws it (map layouts spec §5.3). */
  rest: boolean;
  /** An orthogonal route's corners, for Architecture's checks and nudging. */
  pts?: Pt[];
  /** The drawn keys the route starts and ends on: an item, a square, a tile, a header or a frame. */
  ends?: [string, string];
  /** The graph edges this one stands for, as `‹from›>‹rel›>‹to›`; one edge to an owner stands for its Pods'. */
  members?: string[];
}

/** A namespace's area in Layered and Force. */
export interface SceneHull {
  namespace: string;
  rect: Rect;
}

/** A corner of an orthogonal route. */
export type Pt = [number, number];

/** A rectangle by its top-left corner and size. */
export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}

export const boxCentre = (b: Box): Point => ({
  x: b.x + b.w / 2,
  y: b.y + b.h / 2,
});

/**
 * The frames of map layouts spec §5.1; Architecture uses `strip`, `card`, `section` and
 * `platform`, Lanes `strip`, `band`, `lane` and `platform`, Grouped `strip` (its cluster row),
 * `section` (the row's groups), `namespace`, `platform` and `argo`.
 */
export type FrameKind =
  | "namespace"
  | "card"
  | "section"
  | "band"
  | "lane"
  | "platform"
  | "strip"
  | "owner"
  | "argo";

export type SectionId =
  | "entry"
  | "workloads"
  | "config"
  | "storage"
  | "access"
  | "policies";

export interface SceneFrame {
  key: string;
  kind: FrameKind;
  box: Box;
  label: string;
  sub: string;
  status: GraphStatus | null;
  /** The key of the frame that holds this one; "" at the top. */
  parent: string;
  /** The namespace of a card, a platform namespace's block or a section; "" for the others. */
  namespace: string;
  role: NamespaceRole | null;
  /** A section's id, a lane's (`entry`, `workloads`, `config`), or a cluster row group's. */
  section: SectionId | null;
}

/**
 * A namespace's header on a card, a band or a platform block, the small label over a platform
 * namespace's rows in a Lanes cell, or the corner tab of a Grouped namespace frame.
 */
export type HeaderLook = "card" | "label" | "tab";

/** The header cards, bands and platform blocks share (map layouts spec §5.5). */
export interface SceneHeader {
  /** `head:‹namespace›`. */
  key: string;
  frame: string;
  namespace: string;
  role: NamespaceRole;
  box: Box;
  /** The namespace's name, cut with … to fit. */
  name: string;
  /** The full name and what the header says, for the tooltip. */
  title: string;
  sub: string;
  /** The worst status of the namespace's owners and Pods. */
  status: GraphStatus;
  /** `Argo CD · ‹name›`, `Argo CD · ‹n› Applications`, or "". */
  badge: string;
  /** A label shows the status dot and the name only. */
  look: HeaderLook;
  /** Whether the `Namespace actions` menu sits on it: one header per namespace has it. */
  menu: boolean;
}

/**
 * How an item is drawn: an entry tile, an owner's box, a chip, a platform row, the row of bare
 * Pods, Grouped's circle (its icon over a name of up to three lines), or an Argo CD frame's tab.
 */
export type ItemLook =
  | "tile"
  | "box"
  | "chip"
  | "row"
  | "pods"
  | "circle"
  | "tab";

/** A Grouped circle's radius: its centre sits this far below its box's top, in the middle. */
export const CIRCLE_R = 22;
export const circleCentre = (b: Box): Point => ({
  x: b.x + b.w / 2,
  y: b.y + CIRCLE_R,
});

/** A row of a Grouped owner box: an owned ReplicaSet or Job, over its own Pod squares (spec §8). */
export interface SceneRow {
  /** The ReplicaSet's or Job's node id; it aliases to the owner's item. */
  id: string;
  box: Box;
  name: string;
  sub: string;
  title: string;
  status: GraphStatus;
}

/** An object drawn as a rectangle with its icon and name. */
export interface SceneItem {
  /** The node id, or `pods:‹namespace›` for the namespace's Pods without an owner. */
  key: string;
  node: GraphNode | null;
  look: ItemLook;
  frame: string;
  box: Box;
  /** The name, cut with … to fit. */
  name: string;
  sub: string;
  /** The full name, for the tooltip. */
  title: string;
  /** The side edges attach to: a chip in a left column takes the left. */
  side: "L" | "R";
  /** A circle's name, a line each. */
  lines?: string[];
  /** A Grouped owner box's rows, one per owned ReplicaSet or Job. */
  rows?: SceneRow[];
}

/** A Pod (or PersistentVolume) drawn as a small square in its owner's item (spec §5.1). */
export interface SceneSquare {
  id: string;
  owner: string;
  box: Box;
  status: GraphStatus;
  title: string;
}

/** A strip's fold chip: `+N` while folded, `Less` while open. */
export interface SceneChip {
  /**
   * What it folds and the key its open state is kept by: an owner item, a Grouped owner box's
   * row (a ReplicaSet or Job id, aliased to the box), or an Argo CD frame whose tab it folds.
   */
  owner: string;
  box: Box;
  /** How many squares the fold hides. */
  hidden: number;
  open: boolean;
}

export type TileId =
  | "lb"
  | "classes"
  | "storage"
  | "autoscaling"
  | "policies"
  | "access";

/** A row of a strip tile: the object's node (spec §5.4). */
export interface SceneTileRow {
  id: string;
  box: Box;
  name: string;
  detail: string;
  title: string;
}

export interface SceneTile {
  /** The LoadBalancer's node id, or `tile:‹tile›`. */
  key: string;
  tile: TileId;
  /** The LoadBalancer node a `lb` tile is; null for the others. */
  id: string | null;
  frame: string;
  box: Box;
  label: string;
  count: string;
  rows: SceneTileRow[];
  /** The `+N more` control, when rows are left out. */
  more: { box: Box; hidden: number; open: boolean } | null;
}

/** Architecture's lines that are not graph edges (spec §6). */
export type LineKind = "servedBy" | "argo";

export interface SceneLine {
  key: string;
  kind: LineKind;
  /** The drawn key it starts on: a card, or an Application's item. */
  from: string;
  /** The frame it ends on: a platform namespace's block, or a card. */
  to: string;
  pts: Pt[];
  d: string;
  head: string;
  title: string;
  /** The namespaces at its two ends, for the path. */
  namespaces: [string, string];
  /** The Application an Argo CD line starts from. */
  app: string | null;
}

/** What Architecture draws (map layouts spec §5.1). */
export interface SceneParts {
  frames: SceneFrame[];
  headers: SceneHeader[];
  items: SceneItem[];
  squares: SceneSquare[];
  chips: SceneChip[];
  tiles: SceneTile[];
  lines: SceneLine[];
  /**
   * A node drawn by something else: its id → the key of what draws it (a ReplicaSet in its
   * Deployment's item, a folded Pod in its owner, a class in its tile, a platform namespace's
   * Service in the block's header).
   */
  alias: Record<string, string>;
}

export interface Scene {
  icons: SceneIcon[];
  boxes: SceneBox[];
  edges: SceneEdge[];
  hulls: SceneHull[];
  extent: Rect;
  /** Where each drawn node is: an icon's centre, or an owner box's centre. */
  centres: Record<string, Point>;
  /** The Grouped containment, for moving a box with its contents. */
  tree: GroupTree | null;
  /** Architecture's frames, items, squares, tiles and lines; null for the other layouts. */
  parts: SceneParts | null;
}

/** The room the view leaves around the drawing when it fits, and a whole-map export too. */
export const FIT_PAD = 24;

/** A bridge's via mark at zoom `k`: it keeps its size on screen, up to twice its own. */
export function viaMark(k: number): { r: number; width: number } {
  return { r: Math.min(4 / k, 8), width: Math.min(1.5 / k, 3) };
}

/**
 * An edge's style (spec E §8.1, O §5.1). An Application's `manages` is drawn like
 * ownership (spec §3.3).
 */
export const styleOf = (rel: GraphRel): EdgeStyle =>
  rel === "owns" || rel === "manages"
    ? "own"
    : USE.has(rel)
      ? "use"
      : ACCESS.has(rel)
        ? "access"
        : "net";

const f = (n: number) => n.toFixed(1);

function rect(x0: number, y0: number, x1: number, y1: number): Rect {
  return { x0, y0, x1, y1, lab: 0, cx: (x0 + x1) / 2, cy: (y0 + y1) / 2 };
}

function union(rects: Rect[]): Rect {
  if (!rects.length) return rect(0, 0, 0, 0);
  return rect(
    Math.min(...rects.map((r) => r.x0)),
    Math.min(...rects.map((r) => r.y0)),
    Math.max(...rects.map((r) => r.x1)),
    Math.max(...rects.map((r) => r.y1)),
  );
}

/** An S-curve along the levels of a Layered layout, or a straight line. */
function segment(a: Point, b: Point, curve: Flow | null): string {
  if (curve === "h" && Math.abs(b.x - a.x) > 1) {
    const m = (b.x - a.x) / 2;
    return `M${f(a.x)} ${f(a.y)} C${f(a.x + m)} ${f(a.y)} ${f(b.x - m)} ${f(b.y)} ${f(b.x)} ${f(b.y)}`;
  }
  if (curve === "v" && Math.abs(b.y - a.y) > 1) {
    const m = (b.y - a.y) / 2;
    return `M${f(a.x)} ${f(a.y)} C${f(a.x)} ${f(a.y + m)} ${f(b.x)} ${f(b.y - m)} ${f(b.x)} ${f(b.y)}`;
  }
  return `M${f(a.x)} ${f(a.y)} L${f(b.x)} ${f(b.y)}`;
}

/** What the canvas draws for the drawn ids at their current positions. */
export function buildScene(
  model: MapModel,
  ids: readonly string[],
  o: ArrangeOptions,
  pos: Positions,
): Scene {
  if (PARTS_LAYOUTS.has(o.layout)) {
    // MapCanvas draws Architecture and Lanes from their own scenes; this is never theirs.
    return {
      icons: [],
      boxes: [],
      edges: [],
      hulls: [],
      extent: rect(0, 0, 0, 0),
      centres: {},
      tree: null,
      parts: null,
    };
  }
  const icon = (id: string): SceneIcon => ({
    id,
    node: nodeOf(model, id),
    x: pos[id].x,
    y: pos[id].y,
    size: leafSize(id === o.focusId),
  });
  const cell = (s: SceneIcon) => {
    const w = cellW(s.node.name, s.id === o.focusId);
    return rect(
      s.x - w / 2,
      s.y - s.size / 2,
      s.x + w / 2,
      s.y + s.size / 2 + 28,
    );
  };

  if (o.layout === "grouped") {
    const tree = groupTree(model, ids);
    const { boxes: rects, extent } = boxRects(model, tree, pos, o.focusId);
    const icons = ids.filter((id) => !tree.groups[id]).map(icon);
    const boxes = Object.keys(rects)
      .filter((k) => k !== ROOT)
      .sort((a, b) => tree.depth[a] - tree.depth[b])
      .map((k): SceneBox => {
        const g = tree.groups[k];
        const text = boxText(model, g);
        return {
          key: k,
          node: g.id ? nodeOf(model, g.id) : null,
          kind: g.kind,
          namespace: g.namespace,
          rect: rects[k],
          title: text.title,
          sub: text.sub,
        };
      });
    const centres: Record<string, Point> = {};
    for (const s of icons) centres[s.id] = { x: s.x, y: s.y };
    for (const b of boxes) {
      if (b.node) centres[b.node.id] = { x: b.rect.cx, y: b.rect.cy };
    }
    const edges = groupedEdges(model, tree, pos, o.flow, o.focusId).map(
      (e): SceneEdge => ({
        key: `${e.from}>${e.rel}>${e.to}`,
        from: e.from,
        rel: e.rel,
        to: e.to,
        ids: e.ids,
        d: e.d,
        head: e.head,
        style: e.via ? "bridge" : e.cls,
        across:
          nodeOf(model, e.from).namespace !== nodeOf(model, e.to).namespace,
        mid: e.mid,
        rest: true,
        ...(e.via ? { via: e.via } : {}),
      }),
    );
    return {
      icons,
      boxes,
      edges,
      hulls: [],
      extent,
      centres,
      tree,
      parts: null,
    };
  }

  const icons = ids.map(icon);
  const centres: Record<string, Point> = {};
  for (const s of icons) centres[s.id] = { x: s.x, y: s.y };
  const curve: Flow | null =
    o.layout === "layered"
      ? o.page === "object" && o.flow === "v"
        ? "v"
        : "h"
      : null;
  const drawn = new Set(ids);
  const edges = model.edges
    .filter((e) => drawn.has(e.from) && drawn.has(e.to))
    .map(
      (e): SceneEdge => ({
        key: `${e.from}>${e.rel}>${e.to}`,
        from: e.from,
        rel: e.rel,
        to: e.to,
        ids: [e.from, e.to],
        d: segment(centres[e.from], centres[e.to], curve),
        head: "",
        style: e.via ? "bridge" : styleOf(e.rel),
        across:
          nodeOf(model, e.from).namespace !== nodeOf(model, e.to).namespace,
        mid: {
          x: (centres[e.from].x + centres[e.to].x) / 2,
          y: (centres[e.from].y + centres[e.to].y) / 2,
        },
        rest: true,
        ...(e.via ? { via: e.via } : {}),
      }),
    );
  const byNamespace = new Map<string, Rect[]>();
  for (const s of icons) {
    if (s.node.namespace === "") continue;
    byNamespace.set(s.node.namespace, [
      ...(byNamespace.get(s.node.namespace) ?? []),
      cell(s),
    ]);
  }
  const hulls = [...byNamespace]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([namespace, cells]) => {
      const r = union(cells);
      return {
        namespace,
        rect: rect(r.x0 - 16, r.y0 - 32, r.x1 + 16, r.y1 + 12),
      };
    });
  const extent = union([...icons.map(cell), ...hulls.map((h) => h.rect)]);
  return {
    icons,
    boxes: [],
    edges,
    hulls,
    extent,
    centres,
    tree: null,
    parts: null,
  };
}
