import type { GraphNode } from "../../../ipc/generated/GraphNode";
import type { GraphRel } from "../../../ipc/generated/GraphRel";
import { countText, linksOf, type MapModel, nodeOf } from "../model";
import type { SceneFrame, SceneTile, SceneTileRow, TileId } from "../scene";
import { FIT, fitText, textW } from "./text";

/** The `Cluster services` strip of Architecture (map layouts spec §5.4). */

export const NOT_VISIBLE = "Not visible to this account";
export const STRIP_KEY = "strip";

const TILE_GAP = 8;
const TILE_TOP = 28;
const TILE_HEAD = 44;
const ROW_H = 32;
const ROWS_SHOWN = 5;
const MORE_H = 22;
const MIN_TILE_W = 170;

type Shared = Exclude<TileId, "lb">;

/** The lists each tile reads, by plural, for the account's `missing` kinds. */
const PLURALS: Readonly<Record<Shared, readonly string[]>> = {
  classes: ["ingressclasses", "gatewayclasses"],
  storage: ["storageclasses", "persistentvolumes"],
  autoscaling: ["horizontalpodautoscalers"],
  policies: [
    "networkpolicies",
    "ciliumnetworkpolicies",
    "ciliumclusterwidenetworkpolicies",
  ],
  access: ["clusterroles", "clusterrolebindings"],
};

export interface TileSpec {
  key: string;
  tile: TileId;
  id: string | null;
  label: string;
  count: string;
  /** The ids that get a row, by name, with what the row says after the name. */
  rows: { id: string; detail: string }[];
  /** The ids this tile draws: edges to them end on it. */
  members: string[];
}

const byName = (a: GraphNode, b: GraphNode) =>
  a.name.localeCompare(b.name, "en", { numeric: true }) ||
  a.id.localeCompare(b.id);
const fact = (n: GraphNode, label: string) =>
  n.facts.find(([l]) => l === label)?.[1];

export function stripTiles(
  model: MapModel,
  ids: readonly string[],
  missing: readonly string[],
): TileSpec[] {
  const drawn = new Set(ids);
  const nodes = ids.map((id) => nodeOf(model, id));
  const of = (...kinds: string[]) =>
    nodes.filter((n) => kinds.includes(n.kind)).sort(byName);
  const links = (id: string, rel: GraphRel, out: boolean) =>
    linksOf(model, id)
      .filter((l) => l.out === out && l.rel === rel && drawn.has(l.other))
      .map((l) => l.other);
  const kindOf = (id: string) => nodeOf(model, id).kind;
  const hidden = (tile: Shared) =>
    PLURALS[tile].some((p) => missing.includes(p));
  const count = (tile: Shared, text: string) =>
    hidden(tile) ? NOT_VISIBLE : text;
  const flag = (n: GraphNode) =>
    fact(n, "Default") === "Yes" ? "default" : "";
  const join = (...parts: string[]) => parts.filter(Boolean).join(" · ");
  const specs: TileSpec[] = [];

  for (const n of of("LoadBalancer")) {
    specs.push({
      key: n.id,
      tile: "lb",
      id: n.id,
      label: "Load balancer",
      count: n.name,
      rows: [],
      members: [n.id],
    });
  }

  const classes = of("IngressClass", "GatewayClass");
  if (classes.length > 0 || hidden("classes")) {
    const controller = (n: GraphNode) => {
      const svc = links(n.id, "controller", true)[0];
      if (svc !== undefined) {
        const s = nodeOf(model, svc);
        return `${s.namespace}/${s.name}`;
      }
      return fact(n, "Controller") ?? "";
    };
    specs.push({
      key: "tile:classes",
      tile: "classes",
      id: null,
      label: "Classes",
      count: count("classes", countText(classes.length, "class", "classes")),
      rows: classes.map((n) => ({
        id: n.id,
        detail: join(flag(n), controller(n)),
      })),
      members: classes.map((n) => n.id),
    });
  }

  const storageClasses = of("StorageClass");
  const volumes = of("PersistentVolume");
  if (storageClasses.length > 0 || volumes.length > 0 || hidden("storage")) {
    const unbound = volumes.filter(
      (pv) => links(pv.id, "volume", false).length === 0,
    );
    specs.push({
      key: "tile:storage",
      tile: "storage",
      id: null,
      label: "Storage",
      count: count(
        "storage",
        `${countText(storageClasses.length, "class", "classes")} · ${countText(volumes.length, "volume", "volumes")}`,
      ),
      rows: storageClasses.map((sc) => {
        const users = links(sc.id, "class", false);
        const vols = users.filter((id) => kindOf(id) === "PersistentVolume");
        const claims = new Set([
          ...users.filter((id) => kindOf(id) === "PersistentVolumeClaim"),
          ...vols.flatMap((v) => links(v, "volume", false)),
        ]);
        return {
          id: sc.id,
          detail: join(
            flag(sc),
            `${countText(vols.length, "volume", "volumes")} · ${countText(claims.size, "claim", "claims")}`,
          ),
        };
      }),
      members: [...storageClasses, ...unbound].map((n) => n.id),
    });
  }

  const scalers = of("HorizontalPodAutoscaler");
  if (scalers.length > 0 || hidden("autoscaling")) {
    const atMax = scalers.filter((h) => fact(h, "At maximum") === "Yes");
    specs.push({
      key: "tile:autoscaling",
      tile: "autoscaling",
      id: null,
      label: "Autoscaling",
      count: count(
        "autoscaling",
        `${countText(scalers.length, "autoscaler", "autoscalers")} · ${atMax.length} at maximum`,
      ),
      rows: atMax.map((h) => ({
        id: h.id,
        detail: join(h.namespace, fact(h, "Replicas") ?? ""),
      })),
      members: [],
    });
  }

  const policies = of("NetworkPolicy", "CiliumNetworkPolicy");
  const wide = of("CiliumClusterwideNetworkPolicy");
  if (policies.length > 0 || wide.length > 0 || hidden("policies")) {
    const spaces = new Set(policies.map((p) => p.namespace)).size;
    specs.push({
      key: "tile:policies",
      tile: "policies",
      id: null,
      label: "Network policies",
      count: count(
        "policies",
        `${countText(policies.length, "policy", "policies")} in ${countText(spaces, "namespace", "namespaces")}`,
      ),
      rows: wide.map((p) => ({ id: p.id, detail: "" })),
      members: wide.map((p) => p.id),
    });
  }

  const roles = of("ClusterRole");
  const bindings = of("ClusterRoleBinding");
  if (roles.length > 0 || bindings.length > 0 || hidden("access")) {
    const spaces = new Set(
      nodes.filter((n) => n.namespace !== "").map((n) => n.namespace),
    );
    const into = bindings.filter((b) =>
      links(b.id, "binds", true).some((sa) =>
        spaces.has(nodeOf(model, sa).namespace),
      ),
    );
    specs.push({
      key: "tile:access",
      tile: "access",
      id: null,
      label: "Cluster access",
      count: count(
        "access",
        `${countText(roles.length, "cluster role", "cluster roles")} · ${countText(bindings.length, "binding", "bindings")}`,
      ),
      rows: into.map((b) => ({
        id: b.id,
        detail: links(b.id, "grants", true)
          .map((r) => nodeOf(model, r).name)
          .join(", "),
      })),
      members: [...roles, ...bindings].map((n) => n.id),
    });
  }
  return specs;
}

export function layoutStrip(
  specs: TileSpec[],
  model: MapModel,
  x: number,
  y: number,
  w: number,
  open: ReadonlySet<string>,
  keep: ReadonlySet<string>,
): {
  frame: SceneFrame;
  tiles: SceneTile[];
  alias: Record<string, string>;
  width: number;
  bottom: number;
} | null {
  if (specs.length === 0) return null;
  const needs = specs.map((s) =>
    Math.max(
      MIN_TILE_W,
      46 + Math.max(textW(s.label, 13, true), textW(s.count, 12)) / FIT,
    ),
  );
  const used =
    needs.reduce((a, b) => a + b, 0) + TILE_GAP * (specs.length - 1) + 20;
  const width = Math.max(w, used);
  const share = (width - used) / specs.length;
  const shown = specs.map((s) => {
    const first = s.rows.slice(0, ROWS_SHOWN);
    const kept = s.rows.slice(ROWS_SHOWN).filter((r) => keep.has(r.id));
    const hidden = s.rows.length - first.length - kept.length;
    const isOpen = open.has(s.key) && hidden > 0;
    return {
      rows: isOpen ? s.rows : [...first, ...kept],
      hidden,
      open: isOpen,
    };
  });
  const tileH = Math.max(
    ...shown.map(
      (s) =>
        TILE_HEAD + s.rows.length * ROW_H + (s.hidden > 0 ? MORE_H : 0) + 8,
    ),
  );
  const frame: SceneFrame = {
    key: STRIP_KEY,
    kind: "strip",
    box: { x, y, w: width, h: TILE_TOP + tileH + 12 },
    label: "Cluster services",
    sub: "",
    status: null,
    parent: "",
    namespace: "",
    role: null,
    section: null,
  };
  const alias: Record<string, string> = {};
  const tiles: SceneTile[] = [];
  let tx = x + 10;
  specs.forEach((s, i) => {
    const tw = needs[i] + share;
    const top = y + TILE_TOP;
    const rows = shown[i].rows.map((r, j): SceneTileRow => {
      const node = nodeOf(model, r.id);
      return {
        id: r.id,
        box: {
          x: tx + 8,
          y: top + TILE_HEAD + j * ROW_H,
          w: tw - 16,
          h: ROW_H - 4,
        },
        name: fitText(node.name, tw - 24, 12, true),
        detail: fitText(r.detail, tw - 24, 11),
        title:
          r.detail === ""
            ? `${node.kind} ${node.name}`
            : `${node.kind} ${node.name}, ${r.detail}`,
      };
    });
    const rowsEnd = top + TILE_HEAD + rows.length * ROW_H;
    tiles.push({
      key: s.key,
      tile: s.tile,
      id: s.id,
      frame: STRIP_KEY,
      box: { x: tx, y: top, w: tw, h: tileH },
      label: fitText(s.label, tw - 46, 13, true),
      count: fitText(s.count, tw - 46, 12),
      rows,
      more:
        shown[i].hidden > 0
          ? {
              box: { x: tx + 8, y: rowsEnd + 2, w: 90, h: 18 },
              hidden: shown[i].hidden,
              open: shown[i].open,
            }
          : null,
    });
    if (s.tile !== "lb") for (const m of s.members) alias[m] = s.key;
    tx += tw + TILE_GAP;
  });
  return { frame, tiles, alias, width, bottom: y + frame.box.h };
}
