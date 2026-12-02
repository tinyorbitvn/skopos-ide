import { describe, expect, it } from "vitest";
import type { SceneEdge } from "../scene";
import { architectureScene, settle } from "./architectureEdges";
import {
  type ArchFixture,
  archInput,
  argoBelow,
  argoInApp,
  argoTwo,
  bareAndLonely,
  bigOwner,
  defaultCluster,
  IDS,
  longNames,
  manyNamespaces,
  noLoadBalancer,
  rbacMissing,
} from "./architectureFixtures";
import { neighborhood } from "./neighborhood";
import { sceneProblems } from "./sceneChecks";

const scene = (f: ArchFixture) => architectureScene(archInput(f));

/** The edges a path through `near` draws: one of their graph edges has both ends in it. */
const onPath = (edges: SceneEdge[], near: ReadonlySet<string>) =>
  edges.filter(
    (e) =>
      !e.rest &&
      (e.members ?? []).some((m) => {
        const [from, , to] = m.split(">");
        return near.has(from) && near.has(to);
      }),
  );

describe("Architecture's edges and lines", () => {
  it("draws only the load balancer lines into cards at rest", () => {
    const s = scene(defaultCluster());
    expect(
      s.edges.filter((e) => e.rest).map((e) => [e.from, e.rel, e.to]),
    ).toEqual([[IDS.lb, "routes", IDS.ingress]]);
    // The load balancer's line to the controller Service ends on a platform header.
    expect(
      s.edges.find((e) => e.from === IDS.lb && e.to === "head:ingress-nginx")
        ?.rest,
    ).toBe(false);
    expect(s.edges.filter((e) => e.rel === "manages").some((e) => e.rest)).toBe(
      false,
    );
  });

  it("draws an edge every Pod of a strip has once, from the owner", () => {
    const mounts = scene(defaultCluster()).edges.filter(
      (e) => e.rel === "mounts",
    );
    expect(mounts).toHaveLength(1);
    expect(mounts[0]).toMatchObject({
      from: IDS.web,
      to: IDS.config,
      ends: [IDS.web, IDS.config],
    });
    expect(mounts[0].members).toEqual([
      `${IDS.podA}>mounts>${IDS.config}`,
      `${IDS.podB}>mounts>${IDS.config}`,
    ]);
  });

  it("ends a Pod's own edge on its owner's bottom edge under its square", () => {
    const s = scene(defaultCluster());
    const claim = s.edges.find((e) =>
      e.members?.includes(`${IDS.db0}>claims>${IDS.claim0}`),
    );
    const square = s.parts?.squares.find((q) => q.id === IDS.db0)?.box;
    const owner = s.parts?.items.find((i) => i.key === IDS.db)?.box;
    expect(claim?.ends).toEqual([IDS.db, IDS.claim0]);
    expect(claim?.pts?.[0]).toEqual([
      (square?.x ?? 0) + 5,
      (owner?.y ?? 0) + (owner?.h ?? 0),
    ]);
  });

  it("ends edges to cluster-scoped kinds on their tile, and draws none inside one item", () => {
    const s = scene(defaultCluster());
    expect(
      s.edges.find((e) => e.rel === "class" && e.from === IDS.ingress)?.to,
    ).toBe("tile:classes");
    expect(
      s.edges.find((e) => e.rel === "grants" && e.from === "tile:access"),
    ).toBeUndefined();
    expect(
      s.edges.find((e) => e.rel === "owns" && e.from === IDS.web),
    ).toBeUndefined();
    expect(s.edges.some((e) => e.from === e.to)).toBe(false);
  });

  it("draws a served-by line from a card to the platform namespace of its class's controller", () => {
    const served =
      scene(defaultCluster()).parts?.lines.filter(
        (l) => l.kind === "servedBy",
      ) ?? [];
    expect(served.map((l) => [l.from, l.to, l.head])).toEqual([
      ["card:shop", "card:ingress-nginx", ""],
    ]);
    expect(served[0].title).toBe("Entry served by ingress-nginx: nginx");
    expect(
      scene(noLoadBalancer()).parts?.lines.filter((l) => l.kind === "servedBy"),
    ).toEqual([]);
  });

  it("draws an Argo CD line from an Application to each card it deploys into", () => {
    const argo =
      scene(argoTwo()).parts?.lines.filter((l) => l.kind === "argo") ?? [];
    expect(argo.map((l) => [l.from, l.to]).sort()).toEqual([
      ["Application/argocd/canary", "card:shop-canary"],
      [IDS.app, "card:shop"],
      [IDS.app, "card:shop-canary"],
    ]);
    expect(argo.every((l) => l.head !== "")).toBe(true);
  });

  it("an Application in an application namespace starts its line at its chip", () => {
    const s = scene(argoInApp());
    const lines = s.parts?.lines.filter((l) => l.kind === "argo") ?? [];
    // No line into the Application's own namespace.
    expect(lines.map((l) => [l.from, l.to])).toEqual([
      ["Application/tools/shop", "card:shop"],
    ]);
    const chip = s.parts?.items.find((i) => i.key === "Application/tools/shop");
    expect(chip?.look).toBe("chip");
    const b = chip?.box ?? { x: 0, y: 0, w: 0, h: 0 };
    const [x, y] = lines[0].pts[0];
    expect(x === b.x || x === b.x + b.w).toBe(true);
    expect(y).toBeGreaterThan(b.y);
    expect(y).toBeLessThan(b.y + b.h);
  });

  it("draws no Argo CD line for an Application that is not drawn, and keeps the badge", () => {
    const f = defaultCluster();
    const s = architectureScene(
      archInput(f, {
        ids: f.nodes.map((n) => n.id).filter((id) => id !== IDS.app),
      }),
    );
    expect(s.parts?.lines.filter((l) => l.kind === "argo")).toEqual([]);
    expect(s.parts?.headers.find((h) => h.namespace === "shop")?.badge).toBe(
      "Argo CD · shop",
    );
  });

  it("settles a path without moving what is drawn at rest", () => {
    const s = scene(defaultCluster());
    const before = [
      ...s.edges.filter((e) => e.rest).map((e) => e.d),
      ...(s.parts?.lines ?? []).map((l) => l.d),
    ];
    const path = onPath(
      s.edges,
      new Set(neighborhood(archInput(defaultCluster()).model, IDS.web, 2)),
    );
    expect(path.length).toBeGreaterThan(0);
    const settled = settle(s, path);
    expect(settled.map((e) => e.key)).toEqual(path.map((e) => e.key));
    expect([
      ...s.edges.filter((e) => e.rest).map((e) => e.d),
      ...(s.parts?.lines ?? []).map((l) => l.d),
    ]).toEqual(before);
  });

  it("passes the geometry checks with the path of every node at two and three columns", () => {
    for (const columns of [2, 3]) {
      for (const f of [argoBelow(), defaultCluster()]) {
        const input = archInput(f, { columns });
        const s = architectureScene(input);
        for (const id of input.ids) {
          const near = new Set(neighborhood(input.model, id, 2));
          expect({
            id,
            columns,
            problems: sceneProblems(s, settle(s, onPath(s.edges, near))),
          }).toEqual({ id, columns, problems: [] });
        }
      }
    }
  });

  it("draws the Argo CD line from a card in the row below straight up the gutter the cards share", () => {
    const s = architectureScene(archInput(argoBelow(), { columns: 2 }));
    const line = s.parts?.lines.find((l) => l.kind === "argo");
    const shop = s.parts?.frames.find((f) => f.key === "card:shop")?.box;
    expect(line && shop).toBeTruthy();
    if (!line || !shop) return;
    // It never rises above the card it ends on, and never runs right of it.
    expect(Math.min(...line.pts.map((p) => p[1]))).toBeGreaterThanOrEqual(
      shop.y,
    );
    expect(Math.max(...line.pts.map((p) => p[0]))).toBeLessThanOrEqual(shop.x);
  });

  it("joins row neighbours with one straight segment", () => {
    const s = architectureScene(archInput(argoBelow()));
    const e = s.edges.find(
      (x) => x.from === "HTTPRoute/shop/web" && x.to === "Service/shop/web",
    );
    expect(e?.pts).toHaveLength(2);
  });

  it("passes the geometry checks with every edge, and with a settled path", () => {
    const f = defaultCluster();
    const model = archInput(f).model;
    const inputs = [
      archInput(f),
      archInput(f, { columns: 1 }),
      archInput(f, { ids: neighborhood(model, IDS.web, 2) }),
      archInput(bigOwner()),
      archInput(bigOwner(), { open: new Set(["Deployment/load/api"]) }),
      archInput(manyNamespaces(24)),
      archInput(rbacMissing()),
      archInput(argoTwo()),
      archInput(argoInApp()),
      archInput(noLoadBalancer()),
      archInput(bareAndLonely()),
      archInput(longNames()),
    ];
    for (const input of inputs) {
      const s = architectureScene(input);
      expect(sceneProblems(s)).toEqual([]);
      for (const id of [IDS.web, IDS.db0, IDS.ingress, IDS.ctrlSvc]) {
        if (!input.ids.includes(id)) continue;
        const near = new Set(neighborhood(input.model, id, 2));
        expect(sceneProblems(s, settle(s, onPath(s.edges, near)))).toEqual([]);
      }
    }
  });
});
