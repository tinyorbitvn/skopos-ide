import type { GraphEdge } from "../../ipc/generated/GraphEdge";
import type { GraphNamespace } from "../../ipc/generated/GraphNamespace";
import type { GraphNode } from "../../ipc/generated/GraphNode";
import type { GraphRel } from "../../ipc/generated/GraphRel";
import { NAV_SECTIONS, pluralKind } from "../../kinds/nav";
import { levelOf, STATUS_TEXT } from "./layout/constants";

/** A real edge, or a bridge through hidden kinds (spec H62). */
export type MapEdge = GraphEdge & { via?: string[] };

/** The map draws at most this many nodes (spec E §9.2). */
export const MAX_NODES = 1500;
/** Force is offered up to this many drawn nodes. */
export const FORCE_MAX_NODES = 400;

/** One end of an edge as seen from a node. */
export interface Link {
  other: string;
  rel: GraphRel;
  /** True when the edge leaves this node. */
  out: boolean;
  /** The hidden kinds a bridged link passes through. */
  via?: string[];
}

/** A snapshot indexed for the layouts (spec E §6.3). Positions are not part of it. */
export interface MapModel {
  nodes: GraphNode[];
  byId: ReadonlyMap<string, GraphNode>;
  /** The edges whose two ends are nodes, in the snapshot's order. */
  edges: MapEdge[];
  outgoing: ReadonlyMap<string, MapEdge[]>;
  incoming: ReadonlyMap<string, MapEdge[]>;
}

export function buildModel(
  nodes: GraphNode[],
  edges: readonly MapEdge[],
): MapModel {
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const kept = edges.filter((e) => byId.has(e.from) && byId.has(e.to));
  const outgoing = new Map<string, MapEdge[]>();
  const incoming = new Map<string, MapEdge[]>();
  for (const e of kept) {
    outgoing.set(e.from, [...(outgoing.get(e.from) ?? []), e]);
    incoming.set(e.to, [...(incoming.get(e.to) ?? []), e]);
  }
  return { nodes, byId, edges: kept, outgoing, incoming };
}

/** A node's edges, outgoing first, each in the snapshot's order. */
export function linksOf(model: MapModel, id: string): Link[] {
  const via = (e: MapEdge) => (e.via ? { via: e.via } : {});
  return [
    ...(model.outgoing.get(id) ?? []).map((e) => ({
      other: e.to,
      rel: e.rel,
      out: true,
      ...via(e),
    })),
    ...(model.incoming.get(id) ?? []).map((e) => ({
      other: e.from,
      rel: e.rel,
      out: false,
      ...via(e),
    })),
  ];
}

/** The node, which every id the layouts get must have. */
export function nodeOf(model: MapModel, id: string): GraphNode {
  const node = model.byId.get(id);
  if (!node) throw new Error(`no node ${id}`);
  return node;
}

/** The node's status text, or the word for its status. */
export function statusLine(node: GraphNode): string {
  return node.statusText ?? STATUS_TEXT[node.status];
}

/** Kinds a namespace view brings in but never walks on from (spec E §4.7, map layouts §4.7). */
const VIEW_STOPS: ReadonlySet<string> = new Set([
  "GatewayClass",
  "LoadBalancer",
  "StorageClass",
  "IngressClass",
]);

/**
 * The links a namespace view follows: `routes`, `class` and `volume` either way, a ServiceAccount to
 * the bindings that bind it, and a binding to the role it grants (spec O §4.5). A binding
 * leads to none of the ServiceAccounts it binds, and a role leads nowhere.
 */
const joins = (link: Link) =>
  link.rel === "routes" ||
  link.rel === "class" ||
  link.rel === "volume" ||
  (link.rel === "binds" && !link.out) ||
  (link.rel === "grants" && link.out);

/**
 * The ids drawn when the namespaces in `hidden` are hidden, in the snapshot's order.
 * With nothing hidden, every node. Otherwise the nodes of the shown namespaces, then,
 * until nothing is added, every node `joins` reaches from one of them: the subscription's
 * own rule (spec E §4.7, O §4.5), which also brings in the cluster-scoped and load
 * balancer nodes connected to what is shown, the bindings of its ServiceAccounts and the
 * roles of its bindings. A GatewayClass or LoadBalancer is brought in but never walked on
 * from, because many objects share one; so are a StorageClass and an IngressClass, and a
 * `volume` edge joins a claim and its PersistentVolume. Then `viewAdditions` brings the
 * controller Service of a member class, the cluster-wide policies and the Argo CD objects
 * of spec §3.3, which are never walked on from either.
 */
export function namespaceView(
  model: MapModel,
  hidden: ReadonlySet<string>,
): string[] {
  if (hidden.size === 0) return model.nodes.map((n) => n.id);
  const shown = new Set(
    model.nodes
      .filter((n) => n.namespace !== "" && !hidden.has(n.namespace))
      .map((n) => n.id),
  );
  const queue = [...shown];
  for (let id = queue.pop(); id !== undefined; id = queue.pop()) {
    for (const link of linksOf(model, id)) {
      if (!joins(link) || shown.has(link.other)) continue;
      shown.add(link.other);
      if (!VIEW_STOPS.has(nodeOf(model, link.other).kind))
        queue.push(link.other);
    }
  }
  for (const id of viewAdditions(model, shown)) shown.add(id);
  return model.nodes.filter((n) => shown.has(n.id)).map((n) => n.id);
}

/**
 * What joins a namespace view once `joins` has added all it adds (spec §3.3): a
 * CiliumClusterwideNetworkPolicy that selects a member, an Application that manages a
 * member, and that Application's AppProject and ApplicationSet. The core's view follows
 * the same rule. NetworkPolicies and CiliumNetworkPolicies are in their Pods' namespace.
 */
function viewAdditions(
  model: MapModel,
  members: ReadonlySet<string>,
): Set<string> {
  const added = new Set<string>();
  const apps = new Set<string>();
  for (const id of members) {
    for (const link of linksOf(model, id)) {
      if (link.out && link.rel === "controller") {
        added.add(link.other);
        continue;
      }
      if (link.out || members.has(link.other)) continue;
      const kind = nodeOf(model, link.other).kind;
      if (link.rel === "selects" && kind === "CiliumClusterwideNetworkPolicy") {
        added.add(link.other);
      } else if (link.rel === "manages" && kind === "Application") {
        apps.add(link.other);
      }
    }
  }
  for (const app of apps) {
    added.add(app);
    for (const link of linksOf(model, app)) {
      const kind = nodeOf(model, link.other).kind;
      if (
        (link.out && link.rel === "project" && kind === "AppProject") ||
        (!link.out && link.rel === "owns" && kind === "ApplicationSet")
      ) {
        added.add(link.other);
      }
    }
  }
  return added;
}

/** Ids sorted by level, then by name: the order of "the first node". */
export function levelSort(model: MapModel, ids: readonly string[]): string[] {
  return [...ids].sort((a, b) => {
    const na = nodeOf(model, a);
    const nb = nodeOf(model, b);
    return (
      levelOf(na.kind) - levelOf(nb.kind) ||
      na.name.localeCompare(nb.name) ||
      a.localeCompare(b)
    );
  });
}

/** The namespaces with a chip: every entry of `counts` but cluster scope, by name. */
export function chipNamespaces(counts: GraphNamespace[]): string[] {
  return counts
    .map((c) => c.namespace)
    .filter((ns) => ns !== "")
    .sort((a, b) => a.localeCompare(b));
}

/** What to subscribe with: null when nothing is hidden, else the shown namespaces. */
export function subscribedNamespaces(
  namespaces: readonly string[],
  hidden: ReadonlySet<string>,
): string[] | null {
  if (hidden.size === 0) return null;
  return namespaces.filter((ns) => !hidden.has(ns));
}

/** How many nodes the whole graph holds, by its counts. */
export function totalNodes(counts: GraphNamespace[]): number {
  return counts.reduce((sum, c) => sum + c.nodes, 0);
}

/**
 * True while the map asks for the counts alone, ahead of what they call for. With no
 * saved choice that is until they show that the whole graph can be drawn, or a namespace
 * is kept in its place (`autoHidden`). A saved choice needs them to name the namespaces.
 */
export function countsFirst(
  savedHidden: readonly string[] | null,
  counts: GraphNamespace[] | null,
): boolean {
  if (savedHidden === null) {
    return counts === null || totalNodes(counts) > MAX_NODES;
  }
  return counts === null && savedHidden.length > 0;
}

/**
 * What the map subscribes with: null for the whole graph, else the namespaces to load,
 * where none loads the counts alone. So a cluster's whole graph is not loaded only to
 * find that it is too large to draw (spec E §9.2).
 */
export function graphFilter(
  savedHidden: readonly string[] | null,
  counts: GraphNamespace[] | null,
): string[] | null {
  if (countsFirst(savedHidden, counts)) return [];
  if (savedHidden === null || counts === null) return null;
  return subscribedNamespaces(chipNamespaces(counts), new Set(savedHidden));
}

/**
 * The namespaces to hide on a cluster whose whole graph holds more than `MAX_NODES`
 * nodes, or null when it does not. The one kept is the default namespace when it has
 * nodes, else the first namespace by name (spec E §9.2).
 */
export function autoHidden(
  counts: GraphNamespace[],
  defaultNamespace: string | null,
): string[] | null {
  if (totalNodes(counts) <= MAX_NODES) return null;
  const names = chipNamespaces(counts);
  const keep =
    defaultNamespace !== null &&
    counts.some((c) => c.namespace === defaultNamespace && c.nodes > 0)
      ? defaultNamespace
      : names[0];
  return names.filter((ns) => ns !== keep);
}

/** A namespace and how many of the ids are in it. */
export interface NamespaceShare {
  namespace: string;
  count: number;
}

/**
 * The namespaces of `ids` by how many of them each holds, most first, then by name; nodes
 * with no namespace are left out. What the over-cap panel offers to hide.
 */
export function namespaceShares(
  model: MapModel,
  ids: readonly string[],
): NamespaceShare[] {
  const counts = new Map<string, number>();
  for (const id of ids) {
    const ns = nodeOf(model, id).namespace;
    if (ns !== "") counts.set(ns, (counts.get(ns) ?? 0) + 1);
  }
  return [...counts]
    .map(([namespace, count]) => ({ namespace, count }))
    .sort(
      (a, b) => b.count - a.count || a.namespace.localeCompare(b.namespace),
    );
}

/** True when the drawn set is over the cap and nothing is drawn. */
export function tooMany(ids: readonly string[]): boolean {
  return ids.length > MAX_NODES;
}

/** "1 resource", "1,742 resources". */
export function countText(n: number, one: string, many: string): string {
  return `${n.toLocaleString("en-US")} ${n === 1 ? one : many}`;
}

/** What the cluster map summary counts against (spec H61). */
export interface SummaryScope {
  /** Every resource in the cluster's graph. */
  total: number;
  /** True while a namespace or a present kind is hidden. */
  filtering: boolean;
}

/**
 * The map summary of what is drawn: "‹X› resources · ‹N› namespaces · ‹K› kinds", with
 * "‹X› of ‹Y› resources" while filtering. Without a scope (the object map), only
 * "‹X› resources".
 */
export function summaryText(
  model: MapModel,
  ids: readonly string[],
  scope: SummaryScope | null,
): string {
  if (scope === null) return countText(ids.length, "resource", "resources");
  const nodes = ids.map((id) => nodeOf(model, id));
  const namespaces = new Set(
    nodes.map((n) => n.namespace).filter((ns) => ns !== ""),
  );
  const kinds = new Set(nodes.map((n) => n.kind));
  const resources = scope.filtering
    ? `${ids.length.toLocaleString("en-US")} of ${countText(scope.total, "resource", "resources")}`
    : countText(ids.length, "resource", "resources");
  return [
    resources,
    countText(namespaces.size, "namespace", "namespaces"),
    countText(kinds.size, "kind", "kinds"),
  ].join(" · ");
}

/** The summary's tooltip. */
export function summaryTitle(filtering: boolean): string {
  return filtering
    ? "Drawn now, of every resource in the cluster"
    : "Every resource in the cluster";
}

/**
 * The name of a list for "Open in ‹Plural›" and the missing-kinds note: the sidebar's
 * label, or the kind made plural as Network names the other Gateway API kinds (spec M6).
 * Without a kind, the plural.
 */
export function listLabel(plural: string, kind?: string): string {
  for (const section of NAV_SECTIONS) {
    for (const item of section.items) {
      if (item.type === "resource" && item.plural === plural) return item.label;
    }
  }
  return kind === undefined ? plural : pluralKind(kind);
}

/** The note for kinds the user cannot list (spec E §17). */
export function missingText(missing: readonly string[]): string {
  return `Not shown: you cannot list ${missing.map((p) => listLabel(p)).join(", ")}.`;
}
