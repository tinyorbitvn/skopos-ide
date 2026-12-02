import { describe, expect, it } from "vitest";
import type { GraphEdge } from "../../../ipc/generated/GraphEdge";
import type { GraphNode } from "../../../ipc/generated/GraphNode";
import { gedge, gnode } from "../../../test/graph";
import { buildModel } from "../model";
import { layoutStrip, NOT_VISIBLE, stripTiles } from "./strip";

function cluster(): { nodes: GraphNode[]; edges: GraphEdge[] } {
  const nodes = [
    gnode("LoadBalancer//203.0.113.12"),
    gnode("IngressClass//nginx", {
      facts: [
        ["Controller", "k8s.io/ingress-nginx"],
        ["Default", "Yes"],
      ],
    }),
    gnode("GatewayClass//eg", {
      facts: [["Controller", "gateway.envoyproxy.io/gatewayclass-controller"]],
    }),
    gnode("Service/ingress-nginx/ctrl"),
    gnode("StorageClass//standard", { facts: [["Default", "Yes"]] }),
    gnode("PersistentVolume//pv-1"),
    gnode("PersistentVolume//pv-2"),
    gnode("PersistentVolumeClaim/shop/data"),
    gnode("HorizontalPodAutoscaler/shop/web", {
      facts: [
        ["Target", "Deployment web"],
        ["Replicas", "5 (1–5)"],
        ["At maximum", "Yes"],
      ],
    }),
    gnode("NetworkPolicy/shop/web"),
    gnode("ServiceAccount/shop/web"),
    gnode("ClusterRoleBinding//web-view"),
    gnode("ClusterRole//view"),
  ];
  const edges = [
    gedge("IngressClass//nginx", "controller", "Service/ingress-nginx/ctrl"),
    gedge(
      "PersistentVolumeClaim/shop/data",
      "volume",
      "PersistentVolume//pv-1",
    ),
    gedge("PersistentVolume//pv-1", "class", "StorageClass//standard"),
    gedge("PersistentVolume//pv-2", "class", "StorageClass//standard"),
    gedge("ClusterRoleBinding//web-view", "binds", "ServiceAccount/shop/web"),
    gedge("ClusterRoleBinding//web-view", "grants", "ClusterRole//view"),
  ];
  return { nodes, edges };
}

const all = (nodes: GraphNode[]) => nodes.map((n) => n.id);

describe("the strip's tiles", () => {
  it("lists load balancers, then classes, storage, autoscaling, policies and access, with their rows", () => {
    const { nodes, edges } = cluster();
    const model = buildModel(nodes, edges);
    const tiles = stripTiles(model, all(nodes), []);
    expect(tiles.map((t) => [t.key, t.label, t.count])).toEqual([
      ["LoadBalancer//203.0.113.12", "Load balancer", "203.0.113.12"],
      ["tile:classes", "Classes", "2 classes"],
      ["tile:storage", "Storage", "1 class · 2 volumes"],
      ["tile:autoscaling", "Autoscaling", "1 autoscaler · 1 at maximum"],
      ["tile:policies", "Network policies", "1 policy in 1 namespace"],
      ["tile:access", "Cluster access", "1 cluster role · 1 binding"],
    ]);
    expect(tiles[1].rows).toEqual([
      {
        id: "GatewayClass//eg",
        detail: "gateway.envoyproxy.io/gatewayclass-controller",
      },
      { id: "IngressClass//nginx", detail: "default · ingress-nginx/ctrl" },
    ]);
    expect(tiles[2].rows).toEqual([
      { id: "StorageClass//standard", detail: "default · 2 volumes · 1 claim" },
    ]);
    expect(tiles[3].rows).toEqual([
      { id: "HorizontalPodAutoscaler/shop/web", detail: "shop · 5 (1–5)" },
    ]);
    expect(tiles[5].rows).toEqual([
      { id: "ClusterRoleBinding//web-view", detail: "view" },
    ]);
    // A bound volume is drawn beside its claim; an unbound one is counted in the tile.
    expect(tiles[2].members).toEqual([
      "StorageClass//standard",
      "PersistentVolume//pv-2",
    ]);
  });

  it("says a tile's kinds are not visible, and leaves out tiles with nothing to show", () => {
    const nodes = [gnode("Deployment/shop/web")];
    const model = buildModel(nodes, []);
    const tiles = stripTiles(model, all(nodes), [
      "storageclasses",
      "persistentvolumes",
      "ingressclasses",
      "clusterroles",
    ]);
    expect(tiles.map((t) => [t.key, t.count])).toEqual([
      ["tile:classes", NOT_VISIBLE],
      ["tile:storage", NOT_VISIBLE],
      ["tile:access", NOT_VISIBLE],
    ]);
  });

  it("gives the classes tile a controller name when no Service is matched", () => {
    const nodes = [
      gnode("IngressClass//nginx", {
        facts: [["Controller", "k8s.io/ingress-nginx"]],
      }),
    ];
    const tiles = stripTiles(buildModel(nodes, []), all(nodes), []);
    expect(tiles[0].rows).toEqual([
      { id: "IngressClass//nginx", detail: "k8s.io/ingress-nginx" },
    ]);
  });
});

describe("the strip's layout", () => {
  const classes = (n: number) =>
    Array.from({ length: n }, (_, i) => gnode(`IngressClass//class-${i + 1}`));

  it("places tiles in a row inside the strip, all as tall as the tallest", () => {
    const { nodes, edges } = cluster();
    const model = buildModel(nodes, edges);
    const strip = layoutStrip(
      stripTiles(model, all(nodes), []),
      model,
      0,
      0,
      1200,
      new Set(),
      new Set(),
    );
    expect(strip?.frame).toMatchObject({
      key: "strip",
      kind: "strip",
      label: "Cluster services",
    });
    const tiles = strip?.tiles ?? [];
    expect(new Set(tiles.map((t) => t.box.h)).size).toBe(1);
    for (let i = 1; i < tiles.length; i++) {
      expect(tiles[i].box.x).toBeCloseTo(
        tiles[i - 1].box.x + tiles[i - 1].box.w + 8,
      );
    }
    const last = tiles[tiles.length - 1];
    expect(last.box.x + last.box.w).toBeCloseTo(1190);
    expect(strip?.alias["ClusterRole//view"]).toBe("tile:access");
    expect(strip?.alias["IngressClass//nginx"]).toBe("tile:classes");
    expect(strip?.tiles[0]).toMatchObject({
      tile: "lb",
      id: "LoadBalancer//203.0.113.12",
      rows: [],
    });
  });

  it("widens past the room when the tiles need more", () => {
    const { nodes, edges } = cluster();
    const model = buildModel(nodes, edges);
    const strip = layoutStrip(
      stripTiles(model, all(nodes), []),
      model,
      0,
      0,
      280,
      new Set(),
      new Set(),
    );
    expect(strip?.width).toBeGreaterThan(280);
    expect(strip?.frame.box.w).toBe(strip?.width);
  });

  it("shows five rows, then +N more; open shows every row", () => {
    const nodes = classes(8);
    const model = buildModel(nodes, []);
    const specs = stripTiles(model, all(nodes), []);
    const folded = layoutStrip(specs, model, 0, 0, 600, new Set(), new Set());
    expect(folded?.tiles[0].rows.map((r) => r.name)).toEqual([
      "class-1",
      "class-2",
      "class-3",
      "class-4",
      "class-5",
    ]);
    expect(folded?.tiles[0].more).toMatchObject({ hidden: 3, open: false });
    const open = layoutStrip(
      specs,
      model,
      0,
      0,
      600,
      new Set(["tile:classes"]),
      new Set(),
    );
    expect(open?.tiles[0].rows).toHaveLength(8);
    expect(open?.tiles[0].more).toMatchObject({ hidden: 3, open: true });
  });

  it("a selected or matching row shows past the first five", () => {
    const nodes = classes(8);
    const model = buildModel(nodes, []);
    const strip = layoutStrip(
      stripTiles(model, all(nodes), []),
      model,
      0,
      0,
      600,
      new Set(),
      new Set(["IngressClass//class-8"]),
    );
    expect(strip?.tiles[0].rows.map((r) => r.id).at(-1)).toBe(
      "IngressClass//class-8",
    );
    expect(strip?.tiles[0].more?.hidden).toBe(2);
  });

  it("draws no strip without a tile", () => {
    const nodes = [gnode("Deployment/shop/web")];
    const model = buildModel(nodes, []);
    expect(
      layoutStrip(
        stripTiles(model, all(nodes), []),
        model,
        0,
        0,
        600,
        new Set(),
        new Set(),
      ),
    ).toBeNull();
  });
});
