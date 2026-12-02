import { linksOf } from "../model";
import type { Scene, SceneEdge, SceneLine } from "../scene";
import {
  type ArchInput,
  type ArchLayout,
  GAP,
  layoutArchitecture,
} from "./architecture";
import {
  BOTH,
  finishScene,
  graphEdges,
  type Resolved,
  resolver,
} from "./partsEdges";
import { type End, ortho, Ports, routeAcross } from "./route";

export { settle } from "./partsEdges";

/**
 * Architecture's edges (every graph edge, routed; only load balancer lines at rest) and its lines
 * (served by, Argo CD), map layouts spec §6 and the plan's decisions 6, 8, 10 and 11.
 */

/** The height of a frame's band that lines end on: its header's. */
const BAND = 52;

export function architectureEdges(
  input: ArchInput,
  layout: ArchLayout,
): { edges: SceneEdge[]; lines: SceneLine[] } {
  const { model } = input;
  const { parts, containers } = layout;
  const resolve = resolver(input, layout);
  const ports = new Ports();
  const items = new Map(parts.items.map((i) => [i.key, i]));
  const tiles = new Map(parts.tiles.map((t) => [t.key, t]));
  const atRest = (a: Resolved, b: Resolved) =>
    tiles.get(a.end.key)?.tile === "lb" &&
    (items.get(b.end.key)?.frame.endsWith(":entry") ?? false);
  const edges = graphEdges(input, layout, ports, atRest);

  const lines: SceneLine[] = [];
  const roleOf = new Map(
    parts.frames
      .filter((f) => f.kind === "card")
      .map((f) => [f.namespace, f.role]),
  );
  const band = (key: string): End | null => {
    const c = containers[key];
    return c
      ? {
          key,
          box: { x: c.box.x, y: c.box.y, w: c.box.w, h: BAND },
          side: "R",
          sides: BOTH,
        }
      : null;
  };

  // Served-by lines: card → platform namespace of a used class's controller.
  const served = new Map<
    string,
    { card: string; block: string; classes: Set<string> }
  >();
  for (const it of parts.items) {
    const n = it.node;
    if (!n || (n.kind !== "Ingress" && n.kind !== "Gateway")) continue;
    if (roleOf.get(n.namespace) !== "application") continue;
    for (const l of linksOf(model, n.id)) {
      if (!l.out || l.rel !== "class") continue;
      const cls = model.byId.get(l.other);
      if (!cls) continue;
      for (const c of linksOf(model, cls.id)) {
        const svc =
          c.out && c.rel === "controller" ? model.byId.get(c.other) : undefined;
        if (!svc || roleOf.get(svc.namespace) !== "platform") continue;
        const k = `${n.namespace}>${svc.namespace}`;
        const pair = served.get(k) ?? {
          card: n.namespace,
          block: svc.namespace,
          classes: new Set<string>(),
        };
        pair.classes.add(cls.name);
        served.set(k, pair);
      }
    }
  }
  for (const [k, p] of served) {
    const card = containers[`card:${p.card}`];
    const block = containers[`card:${p.block}`];
    const to = band(`card:${p.block}`);
    if (!card || !block || !to) continue;
    const from: End = { key: `card:${p.card}`, box: card.box, side: "R" };
    const x = ports.bottomX(from, "servedBy");
    const bottom = card.box.y + card.box.h;
    // The block's header is the band; its port is taken under the header's key, so this line
    // lands beside an edge that already enters the header (the load balancer's) and not on it.
    const y = ports.y({ ...to, key: `head:${p.block}` }, "R", "servedBy");
    const r = ortho(
      [
        [x, bottom],
        [x, bottom + GAP],
        [card.outer[1], bottom + GAP],
        [card.outer[1], block.channel],
        [block.outer[1], block.channel],
        [block.outer[1], y],
        [block.box.x + block.box.w, y],
      ],
      false,
    );
    lines.push({
      key: `served:${k}`,
      kind: "servedBy",
      from: from.key,
      to: to.key,
      pts: r.pts,
      d: r.d,
      head: "",
      title: `Entry served by ${p.block}: ${[...p.classes].sort().join(", ")}`,
      namespaces: [p.card, p.block],
      app: null,
    });
  }

  // Argo CD lines: an Application's item → each other card it deploys into.
  for (const rec of input.namespaces) {
    const to = band(`card:${rec.namespace}`);
    if (!to || roleOf.get(rec.namespace) !== "application") continue;
    for (const app of rec.deployedBy) {
      const node = model.byId.get(app);
      const a =
        node && node.namespace !== rec.namespace ? resolve(app, "") : null;
      if (!node || !a || a.end.key !== app || a.container === null) continue;
      const r = ortho(
        routeAcross(
          a.end,
          containers[a.container],
          to,
          containers[to.key],
          ports,
          "argo",
        ),
        true,
      );
      lines.push({
        key: `argo:${app}>${rec.namespace}`,
        kind: "argo",
        from: app,
        to: to.key,
        pts: r.pts,
        d: r.d,
        head: r.head,
        title: `Argo CD Application ${node.name} deploys into ${rec.namespace}`,
        namespaces: [node.namespace, rec.namespace],
        app,
      });
    }
  }
  return { edges, lines };
}

/** Architecture's whole scene: the layout, every edge, and the rest edges and lines spread apart. */
export function architectureScene(input: ArchInput): Scene {
  const layout = layoutArchitecture(input);
  const { edges, lines } = architectureEdges(input, layout);
  return finishScene(layout, edges, lines);
}
