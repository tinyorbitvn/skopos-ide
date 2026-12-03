import { describe, expect, it } from "vitest";
import type { Box, Scene } from "../scene";
import {
  type ArchFixture,
  archInput,
  argoTwo,
  crossNamespaces,
  defaultCluster,
  denseCluster,
  IDS,
  platformFan,
  twoOwners,
} from "./architectureFixtures";
import { groupedScene, routeGrouped } from "./groupedEdges";
import type { GroupedInput } from "./groupedLayout";
import { moveHandles } from "./groupedMoves";
import { movedProblems, sceneProblems } from "./sceneChecks";

const input = (f: ArchFixture, over: Partial<GroupedInput> = {}) =>
  archInput(f, over) as GroupedInput;
const itemBox = (s: Scene, key: string): Box => {
  const i = s.parts?.items.find((x) => x.key === key);
  if (!i) throw new Error(`no item ${key}`);
  return i.box;
};
const frameBox = (s: Scene, key: string): Box => {
  const f = s.parts?.frames.find((x) => x.key === key);
  if (!f) throw new Error(`no frame ${key}`);
  return f.box;
};
const shift = (b: Box, x: number, y: number): Box => ({
  ...b,
  x: b.x + x,
  y: b.y + y,
});
const inside = (a: Box, b: Box) =>
  a.x >= b.x && a.y >= b.y && a.x + a.w <= b.x + b.w && a.y + a.h <= b.y + b.h;

/** A small deterministic generator, so a failing draw can be replayed. */
function prng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

describe("moving Grouped's units by hand", () => {
  it("draws the rest scene when nothing moved", () => {
    const i = input(defaultCluster());
    const rest = routeGrouped(i);
    expect(groupedScene(i, rest, {})).toEqual(groupedScene(i));
    expect(groupedScene(i, rest, { "ns:shop": { x: 0, y: 0 } })).toEqual(
      groupedScene(i),
    );
  });

  it("keeps a moved namespace's rows flowing when a fold chip above them opens", () => {
    const moved = { "ns:load": { x: 120, y: 60 } };
    const closed = input(twoOwners());
    const r1 = routeGrouped(closed);
    const s1 = groupedScene(closed, r1, moved);
    expect(itemBox(s1, "Deployment/load/zz")).toEqual(
      shift(r1.layout.boxes["Deployment/load/zz"], 120, 60),
    );
    const opened = input(twoOwners(), {
      open: new Set(["ReplicaSet/load/api-6c"]),
    });
    const r2 = routeGrouped(opened);
    const s2 = groupedScene(opened, r2, moved);
    const api = itemBox(s2, "Deployment/load/api");
    const zz = itemBox(s2, "Deployment/load/zz");
    expect(zz.y).toBeGreaterThan(itemBox(s1, "Deployment/load/zz").y);
    expect(zz.y).toBeGreaterThanOrEqual(api.y + api.h);
    expect(zz).toEqual(shift(r2.layout.boxes["Deployment/load/zz"], 120, 60));
    expect(movedProblems(s1)).toEqual([]);
    expect(movedProblems(s2)).toEqual([]);
  });

  it("moves an item with its rows and squares by its own offset and its frames'", () => {
    const i = input(defaultCluster());
    const rest = routeGrouped(i);
    const s0 = groupedScene(i, rest);
    const argo = "argo:Application/argocd/shop";
    const s = groupedScene(i, rest, {
      "Deployment/shop/web": { x: 40, y: 0 },
      "ns:shop": { x: 0, y: 30 },
      [argo]: { x: 10, y: 0 },
    });
    const web = "Deployment/shop/web";
    expect(itemBox(s, web)).toEqual(shift(itemBox(s0, web), 50, 30));
    const rows = (x: Scene) =>
      x.parts?.items.find((it) => it.key === web)?.rows ?? [];
    expect(rows(s).map((r) => r.box)).toEqual(
      rows(s0).map((r) => shift(r.box, 50, 30)),
    );
    const squares = (x: Scene) =>
      (x.parts?.squares ?? []).filter((q) => q.owner === web).map((q) => q.box);
    expect(squares(s)).toEqual(squares(s0).map((b) => shift(b, 50, 30)));
    const head = (x: Scene) =>
      x.parts?.headers.find((h) => h.key === "head:shop")?.box;
    expect(head(s)).toEqual(shift(head(s0) as Box, 10, 30));
    expect(itemBox(s, "Application/argocd/shop")).toEqual(
      shift(itemBox(s0, "Application/argocd/shop"), 10, 0),
    );
    expect(movedProblems(s)).toEqual([]);
  });

  it("grows the frames a moved unit leaves, up to the Platform frame and the cluster row", () => {
    const i = input(defaultCluster());
    const rest = routeGrouped(i);
    const s = groupedScene(i, rest, {
      "Service/shop/web": { x: 0, y: 900 },
      "ns:argocd": { x: 1400, y: 0 },
      "IngressClass//nginx": { x: 0, y: -200 },
    });
    expect(inside(itemBox(s, "Service/shop/web"), frameBox(s, "ns:shop"))).toBe(
      true,
    );
    expect(
      inside(
        frameBox(s, "ns:shop"),
        frameBox(s, "argo:Application/argocd/shop"),
      ),
    ).toBe(true);
    expect(inside(frameBox(s, "ns:argocd"), frameBox(s, "platform"))).toBe(
      true,
    );
    expect(
      inside(itemBox(s, "IngressClass//nginx"), frameBox(s, "strip:cluster")),
    ).toBe(true);
    const e = s.extent;
    for (const f of s.parts?.frames ?? []) {
      expect(f.box.x >= e.x0 && f.box.y >= e.y0).toBe(true);
      expect(f.box.x + f.box.w <= e.x1 && f.box.y + f.box.h <= e.y1).toBe(true);
    }
    expect(movedProblems(s)).toEqual([]);
  });

  it.each([
    ["default", defaultCluster],
    ["two Applications", argoTwo],
    ["across namespaces", crossNamespaces],
    ["two platform namespaces", () => platformFan(3)],
    ["dense cluster row", () => denseCluster(6)],
  ] as [string, () => ArchFixture][])(
    "routes every edge of %s orthogonally onto its ends, whatever moves where",
    (_, make) => {
      const i = input(make());
      const rest = routeGrouped(i);
      const units = [
        ...new Set(Object.values(moveHandles(rest.layout))),
      ].sort();
      const next = prng(7);
      for (let trial = 0; trial < 25; trial++) {
        const moved: Record<string, { x: number; y: number }> = {};
        const n = 1 + Math.floor(next() * 4);
        for (let k = 0; k < n; k++) {
          const u = units[Math.floor(next() * units.length)];
          moved[u] = {
            x: Math.round((next() - 0.5) * 600),
            y: Math.round((next() - 0.5) * 600),
          };
        }
        expect({
          trial,
          moved,
          problems: movedProblems(groupedScene(i, rest, moved)),
        }).toEqual({
          trial,
          moved,
          problems: [],
        });
      }
    },
  );

  it("moves a frame by its header and tab, an owner box by its rows and Pods, and leaves the derived frames still", () => {
    const i = input(defaultCluster());
    const h = moveHandles(routeGrouped(i).layout);
    expect(h["head:shop"]).toBe("ns:shop");
    expect(h["ns:shop"]).toBe("ns:shop");
    expect(h["Application/argocd/shop"]).toBe("argo:Application/argocd/shop");
    expect(h["Deployment/shop/web"]).toBe("Deployment/shop/web");
    expect(h[IDS.webRs]).toBe("Deployment/shop/web");
    expect(h[IDS.podA]).toBe("Deployment/shop/web");
    expect(h["group:entry"]).toBe("group:entry");
    expect(h["IngressClass//nginx"]).toBe("IngressClass//nginx");
    expect(h["strip:cluster"]).toBeUndefined();
    expect(h.platform).toBeUndefined();
  });

  it("leaves the nudge out of a moved scene when asked, its edges still orthogonal on their ends", () => {
    const i = input(defaultCluster());
    const rest = routeGrouped(i);
    const moved = { "ns:shop": { x: 160, y: 40 } };
    const raw = groupedScene(i, rest, moved, false);
    const nudged = groupedScene(i, rest, moved);
    expect(movedProblems(raw)).toEqual([]);
    expect(raw.edges.map((e) => e.key)).toEqual(nudged.edges.map((e) => e.key));
    expect(raw.edges.map((e) => e.pts)).not.toEqual(
      nudged.edges.map((e) => e.pts),
    );
  });

  it("reports what a move breaks, and not the overlaps a person made", () => {
    const i = input(defaultCluster());
    const rest = routeGrouped(i);
    const s = groupedScene(i, rest, { "Service/shop/web": { x: -150, y: 0 } });
    expect(sceneProblems(s).some((p) => p.includes("overlaps"))).toBe(true);
    expect(movedProblems(s)).toEqual([]);
    const e = s.edges.find((x) => x.rest && x.pts && x.pts.length > 1);
    if (!e?.pts) throw new Error("no edge");
    const last = e.pts[e.pts.length - 1];
    e.pts[e.pts.length - 1] = [last[0] + 0.5, last[1] + 7];
    expect(movedProblems(s).length).toBeGreaterThan(0);
  });

  it("leaves the scene at rest for the offset of a unit no longer drawn", () => {
    const i = input(defaultCluster());
    const rest = routeGrouped(i);
    const gone = {
      "Deployment/shop/gone": { x: 300, y: 120 },
      "ns:gone": { x: -80, y: 40 },
    };
    expect(groupedScene(i, rest, gone)).toEqual(groupedScene(i, rest));
  });
});
