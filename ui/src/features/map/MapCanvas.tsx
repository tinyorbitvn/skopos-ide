import {
  Fragment,
  memo,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { IconButton } from "../../design/IconButton";
import { Info, Scan, ZoomIn, ZoomOut } from "../../design/icons";
import type { GraphNamespace } from "../../ipc/generated/GraphNamespace";
import type { GraphStatus } from "../../ipc/generated/GraphStatus";
import {
  ArchChip,
  ArchFrame,
  ArchHalo,
  ArchHeader,
  ArchItem,
  ArchLine,
  ArchOverlay,
  ArchSquare,
  ArchTile,
  archBox,
  LaneNames,
} from "./ArchitectureParts";
import { KindIcon } from "./icons/KindIcon";
import { columnsFor } from "./layout/architecture";
import { architectureScene } from "./layout/architectureEdges";
import type { Flow, Positions } from "./layout/geometry";
import { lanesScene } from "./layout/lanesEdges";
import { settle } from "./layout/partsEdges";
import styles from "./MapCanvas.module.css";
import { levelSort, type MapModel, nodeOf, statusLine } from "./model";
import { NamespaceMenu } from "./NamespaceMenu";
import type { NamespaceMenuActions } from "./namespaceRoles";
import { edgeOnPath, lineOnPath, pathOf } from "./path";
import {
  arrange,
  buildScene,
  FIT_PAD,
  type LayoutName,
  MOVED_BY_HAND,
  PARTS_LAYOUTS,
  type SceneBox,
  type SceneEdge,
  type SceneFrame,
  type SceneIcon,
  viaMark,
} from "./scene";

/** Positions moved by hand, per cluster, page and layout, for the session (spec E §8.2). */
const MOVED = new Map<string, Positions>();

export function resetMovedForTest(): void {
  MOVED.clear();
}

const MIN_ZOOM = 0.1;
const MAX_ZOOM = 4;
const STEP = 1.25;
/** A pointer that moves less than this is a click, not a drag. */
const DRAG_SLOP = 3;

const clampZoom = (k: number) => Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, k));

interface View {
  k: number;
  tx: number;
  ty: number;
}

export interface MapCanvasProps {
  model: MapModel;
  /** The ids to draw. */
  ids: readonly string[];
  layout: LayoutName;
  page: "cluster" | "object";
  flow?: Flow;
  focusId?: string;
  /** Where moved positions are kept: cluster, page and layout. */
  memoryKey: string;
  search?: string;
  selected: string | null;
  onSelect(id: string | null): void;
  /** Changing it forgets the moved positions and fits the view ("Reset layout"). */
  resetSignal?: number;
  /** Each new `n` centres the view on `id` at the current zoom (spec E §12.2). */
  centre?: { id: string; n: number };
  /**
   * The drawer tab's canvas (spec E §11): fitted to the width at most 100%, as tall
   * as the drawing so the drawer scrolls, with no zoom, no legend and no dragging.
   */
  compact?: boolean;
  /** Pointed at the `map-canvas` element, for the page's Export (spec O §6.2). */
  canvasRef?: RefObject<HTMLDivElement | null>;
  /** Architecture: the snapshot's namespace records (map layouts spec §4.4), roles as the menu saved them. */
  namespaces?: readonly GraphNamespace[];
  /** Architecture: the plurals of the kinds the account cannot list. */
  missing?: readonly string[];
  /** Architecture: the `Namespace actions` menu on each namespace's header (map layouts spec §5.5). */
  namespaceMenu?: NamespaceMenuActions;
}

const LEGEND_STATUS = [
  ["nominal", "Healthy"],
  ["warning", "Pending or degraded"],
  ["critical", "Failing"],
  ["neutral", "Config or completed"],
] as const;

const LEGEND_EDGES = [
  ["box", "Box holds what it owns"],
  ["outside", "Outside the cluster (load balancers)"],
  ["own", "Owns"],
  ["net", "Routes traffic: LB, Gateway, Route, Ingress, Service"],
  ["use", "Mounts or uses (config, classes, storage, TLS, autoscaling)"],
  ["access", "Grants access: binding to ServiceAccount and role"],
] as const;

/** Architecture's lines that are not graph edges; it has no outside box. */
const LEGEND_LINES = [
  ["served", "Entry served by a platform namespace"],
  ["argo", "Deployed by an Argo CD Application"],
] as const;

const NO_NAMESPACES: readonly GraphNamespace[] = [];
const NO_MISSING: readonly string[] = [];

/** Frames under the frames they hold. */
const FRAME_DEPTH: Readonly<Record<SceneFrame["kind"], number>> = {
  strip: 0,
  platform: 0,
  namespace: 0,
  // Lanes under the bands, so the bands' dashed edges show across them.
  lane: 0,
  band: 1,
  argo: 1,
  card: 1,
  owner: 2,
  section: 2,
};

/** The icon in the head of a box that is not an owner (spec E §8.1, O §5.2). */
const BOX_ICON: Readonly<Record<string, string>> = {
  Namespace: "Namespace",
  External: "LoadBalancer",
  Access: "ClusterRole",
};

/** A name cut to the label's width; the full name is in the tooltip. */
function shortName(name: string): string {
  return name.length > 30 ? `${name.slice(0, 29)}…` : name;
}

/**
 * What the layout and the scene are made of: the drawn ids and the edges. A snapshot
 * that changes only statuses or facts has the same shape, and keeps the drawing.
 */
function shapeOf(model: MapModel, ids: readonly string[]): string {
  const edges = model.edges.map(
    (e) => `${e.from}>${e.rel}>${e.to}>${e.via?.join(",") ?? ""}`,
  );
  return `${ids.join("\n")}\n\n${edges.join("\n")}`;
}

/** True when the edge has the selected node at an end, or stands for it. */
function touches(e: SceneEdge, selected: string | null): boolean {
  return (
    selected !== null &&
    (e.from === selected || e.to === selected || e.ids.includes(selected))
  );
}

const classes = (...names: (string | false | undefined)[]) =>
  names.filter(Boolean).join(" ");

/**
 * The drawing's parts each redraw only when what they show changes: a pan or zoom
 * redraws none of them, and a selection only the parts it changes.
 */
const MapHull = memo(function MapHull({ namespace, rect }: SceneHullProps) {
  return (
    <g
      data-testid="map-namespace"
      data-namespace={namespace}
      data-hull={namespace}
      className={styles.hull}
    >
      <rect
        x={rect.x0}
        y={rect.y0}
        width={rect.x1 - rect.x0}
        height={rect.y1 - rect.y0}
      />
      <text x={rect.x0 + 12} y={rect.y0 + 20} className={styles.hullLabel}>
        {namespace}
      </text>
    </g>
  );
});

type SceneHullProps = { namespace: string; rect: SceneBox["rect"] };

const MapBox = memo(function MapBox(props: {
  box: SceneBox;
  status: GraphStatus | undefined;
  focus: boolean;
  selected: boolean;
  dim: boolean;
  off?: boolean;
}) {
  const { box: b, status } = props;
  const r = b.rect;
  const node = b.node;
  const nodeProps = node
    ? {
        "data-testid": "map-node",
        "data-id": node.id,
        "data-kind": node.kind,
        "data-status": status,
        "aria-selected": props.selected,
      }
    : b.kind === "Namespace"
      ? { "data-testid": "map-namespace", "data-namespace": b.namespace }
      : b.kind === "Access"
        ? { "data-testid": "map-access" }
        : {};
  return (
    <g
      className={classes(
        styles.box,
        styles[`box${b.kind}`] ?? styles.boxOwner,
        props.focus && styles.focus,
        props.selected && styles.selected,
        props.dim && styles.dim,
      )}
      data-box={b.key}
      data-off-path={props.off ? "true" : undefined}
      {...nodeProps}
    >
      <rect x={r.x0} y={r.y0} width={r.x1 - r.x0} height={r.y1 - r.y0} />
      <KindIcon
        kind={node ? node.kind : BOX_ICON[b.kind]}
        size={28}
        x={r.x0 + 10}
        y={r.y0 + 9}
      />
      <text x={r.x0 + 46} y={r.y0 + 22} className={styles.boxTitle}>
        {b.title}
      </text>
      <text x={r.x0 + 46} y={r.y0 + 38} className={styles.boxSub}>
        {b.sub}
      </text>
    </g>
  );
});

const MapEdgeLine = memo(function MapEdgeLine(props: {
  edge: SceneEdge;
  dim: boolean;
  /** Whether it is on the path while one shows; null or absent while none does. */
  path?: boolean | null;
  off?: boolean;
}) {
  const e = props.edge;
  return (
    <g
      data-testid="map-edge"
      data-from={e.from}
      data-rel={e.rel}
      data-to={e.to}
      data-rest={String(e.rest)}
      data-path={props.path == null ? undefined : String(props.path)}
      data-off-path={props.off ? "true" : undefined}
      data-via={e.via?.join(",")}
      className={classes(styles.edge, styles[e.style], props.dim && styles.dim)}
    >
      <path d={e.d} className={styles.line} />
      {e.head ? <path d={e.head} className={styles.head} /> : null}
      {e.via ? (
        // A wide invisible stroke, so the hidden kinds show on hover.
        <path d={e.d} className={styles.hit}>
          <title>{`via ${e.via.join(", ")}`}</title>
        </path>
      ) : null}
    </g>
  );
});

/** The marks on bridges, which keep their size on screen as the view zooms. */
function ViaMarks(props: {
  edges: readonly SceneEdge[];
  k: number;
  dim(e: SceneEdge): boolean;
}) {
  const { r, width } = viaMark(props.k);
  return (
    <g>
      {props.edges.map((e) =>
        e.via && e.mid ? (
          <circle
            key={e.key}
            data-testid="map-via-mark"
            data-from={e.from}
            data-to={e.to}
            cx={e.mid.x}
            cy={e.mid.y}
            r={r}
            strokeWidth={width}
            className={classes(styles.viaMark, props.dim(e) && styles.dim)}
          />
        ) : null,
      )}
    </g>
  );
}

const MapIcon = memo(function MapIcon(props: {
  icon: SceneIcon;
  status: GraphStatus;
  selected: boolean;
  dim: boolean;
  off?: boolean;
}) {
  const { icon: s, status } = props;
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: spec E §8.4 marks the selected node; the drawing is hidden from assistive technology and the live region announces the selection.
    <g
      data-testid="map-node"
      data-id={s.id}
      data-kind={s.node.kind}
      data-status={status}
      aria-selected={props.selected}
      data-off-path={props.off ? "true" : undefined}
      className={classes(
        styles.node,
        props.selected && styles.selected,
        props.dim && styles.dim,
      )}
      transform={`translate(${s.x} ${s.y})`}
    >
      <title>{s.node.name}</title>
      <circle r={s.size / 2 + 4} className={styles[status]} />
      <KindIcon
        kind={s.node.kind}
        size={s.size}
        x={-s.size / 2}
        y={-s.size / 2}
      />
      <text y={s.size / 2 + 18} className={styles.label}>
        {shortName(s.node.name)}
      </text>
    </g>
  );
});

/**
 * The selection's halo (spec E §8.4): a soft accent line just outside the selected node's
 * line, which grows out of it, blinks three times and stays. A new key plays it again.
 * Half its 6 px line, from the outer edge of the selected line to the halo's middle.
 */
const HALO_HALF = 3;

/** Around a selected icon, whose 4 px ring ends 2 px outside its radius. */
function IconHalo(props: { icon: SceneIcon; dim: boolean; off?: boolean }) {
  const s = props.icon;
  return (
    <g
      data-testid="map-halo"
      data-for={s.id}
      data-off-path={props.off ? "true" : undefined}
      className={props.dim ? styles.dim : undefined}
      transform={`translate(${s.x} ${s.y})`}
    >
      <circle r={s.size / 2 + 4 + 2 + HALO_HALF} className={styles.halo} />
    </g>
  );
}

/** Around a selected box, whose 2.5 px line ends 1.25 px outside its frame. */
function BoxHalo(props: {
  box: SceneBox;
  id: string;
  dim: boolean;
  off?: boolean;
}) {
  const r = props.box.rect;
  const out = 1.25 + HALO_HALF;
  return (
    <g
      data-testid="map-halo"
      data-for={props.id}
      data-off-path={props.off ? "true" : undefined}
      className={props.dim ? styles.dim : undefined}
    >
      <rect
        x={r.x0 - out}
        y={r.y0 - out}
        width={r.x1 - r.x0 + 2 * out}
        height={r.y1 - r.y0 + 2 * out}
        className={styles.halo}
      />
    </g>
  );
}

function matches(search: string, name: string, kind: string): boolean {
  const q = search.trim().toLowerCase();
  return (
    q === "" || name.toLowerCase().includes(q) || kind.toLowerCase().includes(q)
  );
}

type Drag =
  | { type: "pan"; x: number; y: number; view: View; moved: boolean }
  | {
      type: "move";
      x: number;
      y: number;
      ids: string[];
      start: Positions;
      moved: boolean;
    };

/**
 * One laid-out graph in an SVG (spec E §8): pan, zoom, drag, keyboard, legend and
 * a live region for the selection.
 */
export function MapCanvas({
  model,
  ids,
  layout,
  page,
  flow = "h",
  focusId = "",
  memoryKey,
  search = "",
  selected,
  onSelect,
  resetSignal = 0,
  centre,
  compact = false,
  canvasRef,
  namespaces = NO_NAMESPACES,
  missing = NO_MISSING,
  namespaceMenu,
}: MapCanvasProps) {
  const options = useMemo(
    () => ({ layout, page, flow, focusId }),
    [layout, page, flow, focusId],
  );
  // The layout and the scene follow the shape alone, built from the newest model and ids.
  const shape = useMemo(() => shapeOf(model, ids), [model, ids]);
  const latest = useRef({ model, ids, namespaces, missing });
  latest.current = { model, ids, namespaces, missing };
  const lastBase = useRef<{
    options: typeof options;
    key: string;
    base: Positions;
  } | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new shape is what lays the drawing out again; the model and ids are read from `latest`.
  const base = useMemo(() => {
    // Force starts from the last drawing of the same view; any other options start cold.
    const prev =
      lastBase.current?.options === options &&
      lastBase.current.key === memoryKey
        ? lastBase.current.base
        : undefined;
    const out = arrange(
      latest.current.model,
      latest.current.ids,
      options,
      prev,
    );
    lastBase.current = { options, key: memoryKey, base: out };
    return out;
  }, [shape, options, memoryKey]);
  const [, setVersion] = useState(0);
  const moved = MOVED.get(memoryKey);
  const pos = useMemo<Positions>(() => {
    const out: Positions = { ...base };
    for (const [k, p] of Object.entries(moved ?? {})) if (k in out) out[k] = p;
    return out;
  }, [base, moved]);
  const searching = search.trim() !== "";
  const lit = useCallback(
    (id: string) => {
      const node = model.byId.get(id);
      return node ? matches(search, node.name, node.kind) : false;
    },
    [model, search],
  );

  const arch = layout === "architecture";
  // Architecture and Lanes: scenes of parts, built here, with nothing moved by hand.
  const parted = PARTS_LAYOUTS.has(layout);
  // Fold chips and tiles that are open, by owner or tile key.
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set());
  const [columns, setColumns] = useState(3);
  // The selection and the search's matches are never folded (map layouts spec §5.2).
  const keep = useMemo(() => {
    const out = new Set<string>();
    if (!parted) return out;
    if (selected !== null) out.add(selected);
    if (searching) for (const id of ids) if (lit(id)) out.add(id);
    return out;
  }, [parted, selected, searching, ids, lit]);
  // Roles, missing kinds and statuses change a parts layout's drawing without changing its shape.
  const namespacesKey = useMemo(() => JSON.stringify(namespaces), [namespaces]);
  const missingKey = missing.join(",");
  const statuses = useMemo(
    () =>
      parted ? ids.map((id) => model.byId.get(id)?.status ?? "").join(",") : "",
    [parted, model, ids],
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: as for `base`: the shape and the keys rebuild the drawing; the model, ids and records are read from `latest`.
  const partsScene = useMemo(() => {
    if (!parted) return null;
    const input = {
      model: latest.current.model,
      ids: latest.current.ids,
      namespaces: latest.current.namespaces,
      missing: latest.current.missing,
      open,
      keep,
    };
    return layout === "lanes"
      ? lanesScene(input)
      : architectureScene({ ...input, columns });
  }, [
    parted,
    layout,
    shape,
    namespacesKey,
    missingKey,
    statuses,
    columns,
    open,
    keep,
  ]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: as for `base`: the shape, not each snapshot, rebuilds the scene.
  const built = useMemo(
    () => buildScene(latest.current.model, latest.current.ids, options, pos),
    [shape, options, pos],
  );
  const scene = partsScene ?? built;
  const toggle = useCallback(
    (key: string) =>
      setOpen((prev) => {
        const next = new Set(prev);
        if (!next.delete(key)) next.add(key);
        return next;
      }),
    [],
  );

  const root = useRef<HTMLDivElement>(null);
  const setRoot = useCallback(
    (el: HTMLDivElement | null) => {
      root.current = el;
      if (canvasRef) canvasRef.current = el;
    },
    [canvasRef],
  );
  const [view, setView] = useState<View>({ k: 1, tx: 0, ty: 0 });
  const userMoved = useRef(false);
  const drag = useRef<Drag | null>(null);
  const clickBlocked = useRef(false);
  const [legend, setLegend] = useState(false);
  // Each pick counts, so picking the selected node again plays its halo again.
  const [picks, setPicks] = useState(0);

  const extent = scene.extent;
  const fitView = useCallback(() => {
    const el = root.current;
    if (!el) return;
    const w = el.clientWidth;
    const h = el.clientHeight;
    const ew = Math.max(extent.x1 - extent.x0, 1);
    const eh = Math.max(extent.y1 - extent.y0, 1);
    // Lanes fits the height and starts at the left (map layouts spec §5.6).
    if (layout === "lanes" && !compact) {
      if (!h) return;
      const k = clampZoom(Math.min((h - 2 * FIT_PAD) / eh, 1));
      setView({
        k,
        tx: FIT_PAD - extent.x0 * k,
        ty: FIT_PAD - extent.y0 * k,
      });
      return;
    }
    if (compact || arch) {
      if (!w) return;
      const k = clampZoom(Math.min((w - 2 * FIT_PAD) / ew, 1));
      setView({
        k,
        tx: (w - ew * k) / 2 - extent.x0 * k,
        ty: FIT_PAD - extent.y0 * k,
      });
      return;
    }
    if (!w || !h) return;
    const k = clampZoom(
      Math.min((w - 2 * FIT_PAD) / ew, (h - 2 * FIT_PAD) / eh, 1),
    );
    setView({
      k,
      tx: (w - ew * k) / 2 - extent.x0 * k,
      ty: (h - eh * k) / 2 - extent.y0 * k,
    });
  }, [extent.x0, extent.y0, extent.x1, extent.y1, compact, arch, layout]);

  // A new memoryKey (cluster, page, focus or layout) is a new drawing: forget the
  // old pan and zoom. Declared before the fit effect so it runs first.
  const lastKey = useRef(memoryKey);
  useLayoutEffect(() => {
    if (lastKey.current === memoryKey) return;
    lastKey.current = memoryKey;
    userMoved.current = false;
    setOpen(new Set());
  }, [memoryKey]);

  // Fit on load and whenever the drawing changes, until the user pans or zooms.
  // biome-ignore lint/correctness/useExhaustiveDependencies: memoryKey re-fits a new drawing with an identical extent
  useLayoutEffect(() => {
    if (!userMoved.current) fitView();
  }, [fitView, memoryKey]);

  useEffect(() => {
    const el = root.current;
    if (!el) return;
    setColumns(columnsFor(el.clientWidth || null));
    const observer = new ResizeObserver(() => {
      setColumns(columnsFor(el.clientWidth || null));
      if (!userMoved.current) fitView();
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [fitView]);

  const firstReset = useRef(resetSignal);
  useEffect(() => {
    if (resetSignal === firstReset.current) return;
    firstReset.current = resetSignal;
    MOVED.delete(memoryKey);
    userMoved.current = false;
    setVersion((v) => v + 1);
  }, [resetSignal, memoryKey]);

  const centres = scene.centres;
  const centresRef = useRef(centres);
  centresRef.current = centres;
  const centreN = centre?.n ?? 0;
  const centreId = centre?.id;
  useEffect(() => {
    const el = root.current;
    const p = centreId === undefined ? undefined : centresRef.current[centreId];
    if (centreN === 0 || !el || !p) return;
    userMoved.current = true;
    setView((v) => ({
      k: v.k,
      tx: el.clientWidth / 2 - p.x * v.k,
      ty: el.clientHeight / 2 - p.y * v.k,
    }));
  }, [centreN, centreId]);

  const zoomAt = useCallback((factor: number, cx: number, cy: number) => {
    userMoved.current = true;
    setView((v) => {
      const k = clampZoom(v.k * factor);
      const wx = (cx - v.tx) / v.k;
      const wy = (cy - v.ty) / v.k;
      return { k, tx: cx - wx * k, ty: cy - wy * k };
    });
  }, []);
  const zoomCentre = useCallback(
    (factor: number) => {
      const el = root.current;
      zoomAt(factor, (el?.clientWidth ?? 0) / 2, (el?.clientHeight ?? 0) / 2);
    },
    [zoomAt],
  );

  // React's wheel listener is passive, so the zoom needs its own to stop the page scroll.
  useEffect(() => {
    const el = root.current;
    if (!el || compact) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const box = el.getBoundingClientRect();
      zoomAt(
        Math.exp(-e.deltaY * 0.0015),
        e.clientX - box.left,
        e.clientY - box.top,
      );
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [zoomAt, compact]);

  const viewRef = useRef(view);
  viewRef.current = view;
  const posRef = useRef(pos);
  posRef.current = pos;

  const startDrag = useCallback(
    (e: ReactPointerEvent, next: Drag) => {
      e.stopPropagation();
      drag.current = next;
      clickBlocked.current = false;
      // One drawing per frame: the moves between frames only leave their last point.
      let frame = 0;
      let pending: PointerEvent | null = null;
      const flush = () => {
        frame = 0;
        const ev = pending;
        pending = null;
        if (ev) apply(ev);
      };
      const onMove = (ev: PointerEvent) => {
        pending = ev;
        if (frame === 0) frame = requestAnimationFrame(flush);
      };
      const apply = (ev: PointerEvent) => {
        const d = drag.current;
        if (!d) return;
        const dx = ev.clientX - d.x;
        const dy = ev.clientY - d.y;
        if (!d.moved && Math.hypot(dx, dy) < DRAG_SLOP) return;
        d.moved = true;
        if (d.type === "pan") {
          userMoved.current = true;
          setView({ ...d.view, tx: d.view.tx + dx, ty: d.view.ty + dy });
          return;
        }
        // A moved node changes the drawing's extent, so the view must not refit under it.
        userMoved.current = true;
        const k = viewRef.current.k;
        const next: Positions = { ...(MOVED.get(memoryKey) ?? {}) };
        for (const id of d.ids) {
          next[id] = { x: d.start[id].x + dx / k, y: d.start[id].y + dy / k };
        }
        MOVED.set(memoryKey, next);
        setVersion((v) => v + 1);
      };
      const onUp = () => {
        if (frame !== 0) {
          cancelAnimationFrame(frame);
          flush();
        }
        clickBlocked.current = drag.current?.moved ?? false;
        drag.current = null;
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
      };
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
    },
    [memoryKey],
  );

  const startMove = (e: ReactPointerEvent, moving: string[]) => {
    if (e.button !== 0) return;
    const start: Positions = {};
    for (const id of moving)
      if (posRef.current[id]) start[id] = posRef.current[id];
    startDrag(e, {
      type: "move",
      x: e.clientX,
      y: e.clientY,
      ids: Object.keys(start),
      start,
      moved: false,
    });
  };

  /** A box moves with everything in it: its leaves and the boxes under it. */
  const boxContents = (key: string): string[] => {
    const tree = scene.tree;
    if (!tree) return [key];
    const out = [key];
    const visit = (k: string) => {
      for (const c of tree.groups[k]?.kids ?? []) {
        out.push(c);
        visit(c);
      }
    };
    visit(key);
    return out;
  };

  const pick = (id: string) => {
    if (clickBlocked.current) {
      clickBlocked.current = false;
      return;
    }
    setPicks((n) => n + 1);
    onSelect(id);
  };

  const moveSelection = (dir: "up" | "down" | "left" | "right") => {
    if (selected === null || !centres[selected]) {
      const first = levelSort(model, ids)[0];
      if (first !== undefined) onSelect(first);
      return;
    }
    const from = centres[selected];
    let best: string | null = null;
    let bestScore = Number.POSITIVE_INFINITY;
    for (const [id, p] of Object.entries(centres)) {
      if (id === selected || scene.parts?.alias[id] !== undefined) continue;
      const dx = p.x - from.x;
      const dy = p.y - from.y;
      const main =
        dir === "left" ? -dx : dir === "right" ? dx : dir === "up" ? -dy : dy;
      const side =
        dir === "left" || dir === "right" ? Math.abs(dy) : Math.abs(dx);
      if (main <= 1) continue;
      const score = main + 2 * side;
      if (score < bestScore) {
        bestScore = score;
        best = id;
      }
    }
    if (best !== null) onSelect(best);
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    const arrows: Record<string, "up" | "down" | "left" | "right"> = {
      ArrowUp: "up",
      ArrowDown: "down",
      ArrowLeft: "left",
      ArrowRight: "right",
    };
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (arrows[e.key]) {
      e.preventDefault();
      moveSelection(arrows[e.key]);
    } else if (e.key === "Escape") {
      e.preventDefault();
      onSelect(null);
    } else if (compact) {
      return;
    } else if (e.key === "+" || e.key === "=") {
      e.preventDefault();
      zoomCentre(STEP);
    } else if (e.key === "-") {
      e.preventDefault();
      zoomCentre(1 / STEP);
    } else if (e.key === "0") {
      e.preventDefault();
      userMoved.current = false;
      fitView();
    }
  };

  const dimEdge = useCallback(
    (e: SceneEdge) => searching && !lit(e.from) && !lit(e.to),
    [searching, lit],
  );
  // The path (map layouts spec §5.3): the hovered node's, else the selection's, while it is drawn.
  const [hover, setHover] = useState<string | null>(null);
  const pathId =
    hover !== null && scene.centres[hover]
      ? hover
      : selected !== null && scene.centres[selected]
        ? selected
        : null;
  const path = useMemo(() => pathOf(model, pathId), [model, pathId]);
  const off = useCallback(
    (id: string) => path !== null && !path.has(id),
    [path],
  );
  // Ids that Architecture draws as another item, grouped by the item that draws them.
  const aliasedTo = useMemo(() => {
    const by = new Map<string, string[]>();
    for (const [id, key] of Object.entries(scene.parts?.alias ?? {})) {
      const list = by.get(key);
      if (list) list.push(id);
      else by.set(key, [id]);
    }
    return by;
  }, [scene.parts]);
  const pathNamespaces = useMemo(
    () =>
      path === null
        ? null
        : new Set([...path].map((id) => model.byId.get(id)?.namespace)),
    [path, model],
  );
  // Architecture draws the path's own edges while it shows, spread off what is drawn at rest.
  const pathEdges = useMemo(
    () =>
      scene.parts && path
        ? settle(
            scene,
            scene.edges.filter((e) => !e.rest && edgeOnPath(e, path)),
          )
        : [],
    [scene, path],
  );
  // Under Force, edges between namespaces are drawn only for the selected node.
  const edges = useMemo(
    () =>
      scene.edges.filter(
        (e) =>
          e.rest && (layout !== "force" || !e.across || touches(e, selected)),
      ),
    [scene.edges, layout, selected],
  );
  const hot = useMemo(
    () => edges.filter((e) => touches(e, selected)),
    [edges, selected],
  );
  const selectedNode = selected === null ? undefined : model.byId.get(selected);

  // What is under the bridges' marks, and what is over them. Neither depends on the view.
  const under = useMemo(() => {
    const parts = scene.parts;
    if (parts) {
      const dimId = (id: string) => searching && !lit(id);
      const item =
        selected === null ? null : (parts.alias[selected] ?? selected);
      return (
        <>
          {[...parts.frames]
            .sort((a, b) => FRAME_DEPTH[a.kind] - FRAME_DEPTH[b.kind])
            .map((f) => (
              <ArchFrame key={f.key} frame={f} />
            ))}
          {parts.tiles.map((t) => (
            <ArchTile
              key={t.key}
              tile={t}
              status={t.id === null ? undefined : model.byId.get(t.id)?.status}
              selected={selected}
              dim={dimId}
              off={off}
            />
          ))}
          {parts.headers.map((h) => (
            <ArchHeader
              key={h.key}
              header={h}
              dim={false}
              off={pathNamespaces !== null && !pathNamespaces.has(h.namespace)}
            />
          ))}
          {parts.items.map((it) => (
            <ArchItem
              key={it.key}
              item={it}
              status={it.node ? model.byId.get(it.key)?.status : undefined}
              selected={it.key === item}
              dim={it.node !== null && dimId(it.key)}
              off={
                it.node !== null &&
                off(it.key) &&
                (aliasedTo.get(it.key) ?? []).every(off)
              }
            />
          ))}
          {parts.squares.map((s) => (
            <ArchSquare
              key={s.id}
              square={s}
              status={model.byId.get(s.id)?.status ?? s.status}
              selected={s.id === selected}
              dim={dimId(s.id)}
              off={off(s.id)}
            />
          ))}
          {parts.chips.map((c) => (
            <ArchChip key={`chip:${c.owner}`} chip={c} />
          ))}
        </>
      );
    }
    return (
      <>
        {scene.hulls.map((h) => (
          <MapHull key={h.namespace} namespace={h.namespace} rect={h.rect} />
        ))}
        {scene.boxes.map((b) => {
          const on = b.node !== null && b.node.id === selected;
          const dim = searching && b.node !== null && !lit(b.node.id);
          return (
            <Fragment key={b.key}>
              {/* Over the boxes around it, under the box itself. */}
              {on && b.node ? (
                <BoxHalo
                  key={picks}
                  box={b}
                  id={b.node.id}
                  dim={dim}
                  off={off(b.node.id)}
                />
              ) : null}
              <MapBox
                box={b}
                status={b.node ? model.byId.get(b.node.id)?.status : undefined}
                focus={b.node !== null && b.node.id === focusId}
                selected={on}
                dim={dim}
                off={b.node !== null && off(b.node.id)}
              />
            </Fragment>
          );
        })}
        <g>
          {edges.map((e) => (
            <MapEdgeLine
              key={e.key}
              edge={e}
              dim={dimEdge(e)}
              path={path === null ? null : edgeOnPath(e, path)}
              off={path !== null && !edgeOnPath(e, path)}
            />
          ))}
        </g>
      </>
    );
  }, [
    aliasedTo,
    scene,
    model,
    edges,
    focusId,
    selected,
    searching,
    lit,
    dimEdge,
    picks,
    path,
    off,
    pathNamespaces,
  ]);
  /** The parts layouts' edges and lines: over the lane names, which stay over the items. */
  const edgeLayer = useMemo(() => {
    const parts = scene.parts;
    if (!parts) return null;
    return (
      <>
        <g>
          {edges.map((e) => (
            <MapEdgeLine
              key={e.key}
              edge={e}
              dim={dimEdge(e)}
              path={path === null ? null : edgeOnPath(e, path)}
              off={path !== null && !edgeOnPath(e, path)}
            />
          ))}
        </g>
        <g>
          {pathEdges.map((e) => (
            <MapEdgeLine key={e.key} edge={e} dim={dimEdge(e)} path />
          ))}
        </g>
        {parts.lines.map((l) => {
          const on = path === null ? null : lineOnPath(l, path, model);
          return (
            <ArchLine
              key={l.key}
              line={l}
              dim={false}
              path={on}
              off={on === false}
            />
          );
        })}
      </>
    );
  }, [scene, edges, dimEdge, path, pathEdges, model]);
  const over = useMemo(() => {
    if (scene.parts) {
      const box = selected === null ? null : archBox(scene.parts, selected);
      return (
        <>
          {box && selected !== null ? (
            <ArchHalo
              key={`${selected}|${picks}`}
              box={box}
              id={selected}
              dim={searching && !lit(selected)}
              off={off(selected)}
            />
          ) : null}
          <g className={styles.hot}>
            {hot.map((e) => (
              <path key={e.key} d={`${e.d}${e.head}`} />
            ))}
          </g>
        </>
      );
    }
    const picked = scene.icons.find((s) => s.id === selected);
    return (
      <>
        {picked ? (
          <IconHalo
            key={`${picked.id}|${picks}`}
            icon={picked}
            dim={searching && !lit(picked.id)}
            off={off(picked.id)}
          />
        ) : null}
        {scene.icons.map((s) => (
          <MapIcon
            key={s.id}
            icon={s}
            status={model.byId.get(s.id)?.status ?? s.node.status}
            selected={s.id === selected}
            dim={searching && !lit(s.id)}
            off={off(s.id)}
          />
        ))}
        <g className={styles.hot}>
          {hot.map((e) => (
            <path
              key={e.key}
              d={`${e.d}${e.head}`}
              className={e.via ? styles.hotBridge : undefined}
            />
          ))}
        </g>
      </>
    );
  }, [scene, model, hot, selected, searching, lit, picks, off]);

  // Nodes, boxes and areas are found from the event's target, so the drawing itself
  // holds no handlers.
  const hit = (target: EventTarget | null, selector: string) =>
    target instanceof Element ? target.closest(selector) : null;
  const onPointerDown = (e: ReactPointerEvent) => {
    if (e.button !== 0 || compact) return;
    if (!MOVED_BY_HAND.has(layout)) {
      // Architecture and Lanes place everything themselves: a drag anywhere pans (map layouts spec §10).
      startDrag(e, {
        type: "pan",
        x: e.clientX,
        y: e.clientY,
        view: viewRef.current,
        moved: false,
      });
      return;
    }
    const el = hit(e.target, "[data-id], [data-box], [data-hull]");
    const hull = el?.getAttribute("data-hull");
    const box = el?.getAttribute("data-box");
    const id = el?.getAttribute("data-id");
    if (hull) {
      startMove(
        e,
        scene.icons.filter((s) => s.node.namespace === hull).map((s) => s.id),
      );
    } else if (box) {
      startMove(e, boxContents(box));
    } else if (id) {
      startMove(e, [id]);
    } else {
      startDrag(e, {
        type: "pan",
        x: e.clientX,
        y: e.clientY,
        view: viewRef.current,
        moved: false,
      });
    }
  };
  const onClick = (e: React.MouseEvent) => {
    const id = hit(e.target, "[data-id]")?.getAttribute("data-id");
    if (id) pick(id);
  };

  return (
    <div className={styles.frame}>
      <div
        ref={setRoot}
        className={
          compact ? `${styles.canvas} ${styles.compact}` : styles.canvas
        }
        data-testid="map-canvas"
        role="application"
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the canvas is one tab stop that reads its own keys (spec E §8.3).
        tabIndex={0}
        aria-label={
          compact
            ? "Resource map. Select a resource to see its connections."
            : "Resource map. Drag to pan, scroll to zoom, select a resource to see its connections."
        }
        onKeyDown={onKeyDown}
        onPointerDown={onPointerDown}
        onClick={onClick}
        onPointerOver={(e) =>
          setHover(hit(e.target, "[data-id]")?.getAttribute("data-id") ?? null)
        }
        onPointerLeave={() => setHover(null)}
      >
        <svg
          className={compact ? styles.compactSvg : styles.svg}
          aria-hidden="true"
          // A whole-map export frames the drawing by its extent (spec O §6).
          data-extent={`${extent.x0} ${extent.y0} ${extent.x1} ${extent.y1}`}
          height={
            compact
              ? Math.ceil((extent.y1 - extent.y0) * view.k + 2 * FIT_PAD)
              : undefined
          }
        >
          <g transform={`translate(${view.tx} ${view.ty}) scale(${view.k})`}>
            {under}
            {scene.parts ? (
              <LaneNames frames={scene.parts.frames} view={view} />
            ) : null}
            {edgeLayer}
            <ViaMarks edges={edges} k={view.k} dim={dimEdge} />
            {over}
          </g>
        </svg>
      </div>
      {scene.parts && !compact ? (
        <ArchOverlay
          chips={scene.parts.chips}
          tiles={scene.parts.tiles}
          view={view}
          onToggle={toggle}
        >
          {namespaceMenu
            ? scene.parts.headers
                .filter((h) => h.menu)
                .map((h) => (
                  <NamespaceMenu
                    key={h.key}
                    namespace={h.namespace}
                    listed={
                      namespaceMenu.lists !== null &&
                      (namespaceMenu.lists.platform.includes(h.namespace) ||
                        namespaceMenu.lists.application.includes(h.namespace))
                    }
                    // Right of the name, which `fitText` keeps 54 px (50 on a label) short of the
                    // header's edge, and above a card header's Argo CD badge line.
                    box={{
                      x: h.box.x + h.box.w - 26,
                      y: h.look === "label" ? h.box.y + 1 : h.box.y + 4,
                      w: 22,
                      h: 20,
                    }}
                    onAction={(n, a) => {
                      void namespaceMenu.act(n, a);
                    }}
                  />
                ))
            : null}
        </ArchOverlay>
      ) : null}
      {compact ? null : (
        <>
          <div className={styles.controls}>
            <IconButton
              label="Zoom in"
              icon={<ZoomIn size={16} />}
              data-testid="map-zoom-in"
              onClick={() => zoomCentre(STEP)}
            />
            <IconButton
              label="Zoom out"
              icon={<ZoomOut size={16} />}
              data-testid="map-zoom-out"
              onClick={() => zoomCentre(1 / STEP)}
            />
            <IconButton
              label="Fit to view"
              icon={<Scan size={16} />}
              data-testid="map-fit"
              onClick={() => {
                userMoved.current = false;
                fitView();
              }}
            />
            <span className={styles.zoom} data-testid="map-zoom-label">
              {`${Math.round(view.k * 100)}%`}
            </span>
            <IconButton
              label="Show or hide the legend"
              icon={<Info size={16} />}
              data-testid="map-legend-toggle"
              aria-pressed={legend}
              onClick={() => setLegend((v) => !v)}
            />
          </div>
          {legend ? (
            <section
              className={styles.legend}
              data-testid="map-legend"
              aria-label="Legend"
            >
              <h2 className={styles.legendTitle}>Legend</h2>
              <ul className={styles.legendList}>
                {LEGEND_STATUS.map(([status, text]) => (
                  <li key={status}>
                    <span
                      className={`${styles.swatch} ${styles[`dot-${status}`]}`}
                    />
                    {text}
                  </li>
                ))}
              </ul>
              <ul className={styles.legendList}>
                {LEGEND_EDGES.filter(
                  ([style]) => !(parted && style === "outside"),
                ).map(([style, text]) => (
                  <li key={style}>
                    <span
                      className={`${styles.swatch} ${styles[`key-${style}`]}`}
                    />
                    {text}
                  </li>
                ))}
                {arch
                  ? LEGEND_LINES.map(([style, text]) => (
                      <li key={style}>
                        <span
                          className={`${styles.swatch} ${styles[`key-${style}`]}`}
                        />
                        {text}
                      </li>
                    ))
                  : null}
                {edges.some((e) => e.via) ? (
                  <li data-testid="map-legend-bridge">
                    <span
                      className={`${styles.swatch} ${styles["key-bridge"]}`}
                    />
                    Through a hidden kind (hover for which)
                  </li>
                ) : null}
              </ul>
            </section>
          ) : null}
        </>
      )}
      <div className={styles.live} aria-live="polite" data-testid="map-live">
        {selectedNode
          ? `${selectedNode.kind} ${selectedNode.name}, ${statusLine(nodeOf(model, selectedNode.id))}`
          : ""}
      </div>
    </div>
  );
}
