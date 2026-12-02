import { describe, expect, it } from "vitest";
import { gedge } from "../../../test/graph";
import type { SceneEdge } from "../scene";
import {
  type ArchFixture,
  archInput,
  argoBelow,
  argoInApp,
  argoTwo,
  bareAndLonely,
  bigOwner,
  configOnly,
  defaultCluster,
  denseBand,
  IDS,
  longNames,
  manyNamespaces,
  noLoadBalancer,
  onlyPlatform,
  rbacMissing,
} from "./architectureFixtures";
import { lanesScene } from "./lanesEdges";
import { neighborhood } from "./neighborhood";
import { settle } from "./partsEdges";
import { sceneProblems } from "./sceneChecks";

const scene = (f: ArchFixture) => lanesScene(archInput(f));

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

describe("Lanes' edges", () => {
  it("draws at rest only the edges whose two ends sit in one band", () => {
    const s = scene(defaultCluster());
    const parts = s.parts;
    if (!parts) throw new Error("no parts");
    const bandOf = new Map<string, string>(
      [...parts.items, ...parts.headers].map((p) => [p.key, p.frame]),
    );
    const rest = s.edges.filter((e) => e.rest);
    expect(rest.length).toBeGreaterThan(0);
    for (const e of rest) {
      const [a = "", b = ""] = e.ends ?? [];
      expect({ key: e.key, a: bandOf.get(a) }).toEqual({
        key: e.key,
        a: bandOf.get(b),
      });
    }
    const restOf = (from: string, rel: string, to: string) =>
      s.edges.find((e) => e.members?.includes(`${from}>${rel}>${to}`))?.rest;
    // Inside the shop band, and inside the platform band.
    expect(restOf(IDS.ingress, "routes", IDS.service)).toBe(true);
    expect(restOf(IDS.roleBinding, "grants", IDS.role)).toBe(true);
    expect(restOf(IDS.ctrlSvc, "selects", IDS.ctrlPod)).toBe(true);
    // To the strip, and between bands: on the path only.
    expect(restOf(IDS.lb, "routes", IDS.ingress)).toBe(false);
    expect(restOf(IDS.ingress, "class", IDS.ingressClass)).toBe(false);
    expect(restOf(IDS.app, "manages", IDS.web)).toBe(false);
    expect(parts.lines).toEqual([]);
  });

  it("draws a manages edge only on the path, even when its two ends sit in one band", () => {
    // Inside an application band: the Application deploys into its own namespace.
    const inApp = scene(argoInApp()).edges.find((e) =>
      e.members?.includes(
        "Application/tools/self>manages>Deployment/tools/runner",
      ),
    );
    expect(inApp?.rest).toBe(false);
    // Inside the Platform band: an Application in argocd manages the ingress controller.
    const f = defaultCluster();
    f.edges.push(gedge(IDS.app, "manages", IDS.ctrl));
    const inPlatform = scene(f).edges.find((e) =>
      e.members?.includes(`${IDS.app}>manages>${IDS.ctrl}`),
    );
    expect(inPlatform?.rest).toBe(false);
  });

  it("keeps a band's own edges inside the band, in the gutter right of its items", () => {
    const s = scene(defaultCluster());
    const shop = s.parts?.frames.find((f) => f.key === "band:shop")?.box;
    if (!shop) throw new Error("no band");
    for (const e of s.edges.filter(
      (x) => x.rest && x.ends?.every((k) => !k.includes("ingress-nginx")),
    )) {
      for (const [x] of e.pts ?? []) {
        expect(x).toBeGreaterThanOrEqual(shop.x);
        expect(x).toBeLessThanOrEqual(shop.x + shop.w);
      }
    }
  });

  it("passes the geometry checks at rest and with the path of every node", () => {
    const inputs = [
      archInput(defaultCluster()),
      archInput(argoBelow()),
      archInput(bigOwner()),
      archInput(bigOwner(), { open: new Set(["Deployment/load/api"]) }),
      // A search match is kept out of the fold (spec §5.2).
      archInput(bigOwner(120, 3), { keep: new Set(["Pod/load/api-6c-119"]) }),
      archInput(manyNamespaces(24)),
      archInput(rbacMissing()),
      archInput(argoTwo()),
      archInput(argoInApp()),
      archInput(noLoadBalancer()),
      archInput(bareAndLonely()),
      archInput(longNames()),
      archInput(onlyPlatform()),
      archInput(configOnly()),
    ];
    for (const input of inputs) {
      const s = lanesScene(input);
      expect(sceneProblems(s)).toEqual([]);
      for (const id of input.ids) {
        const near = new Set(neighborhood(input.model, id, 2));
        expect({
          id,
          problems: sceneProblems(s, settle(s, onPath(s.edges, near))),
        }).toEqual({ id, problems: [] });
      }
    }
  });

  it("spreads a dense band's own edges at rest instead of stacking them", () => {
    for (const platform of [false, true]) {
      for (const n of [12, 24]) {
        const s = scene(denseBand(n, platform));
        const selects = s.edges.filter((e) => e.rel === "selects");
        // Every Service's edge to its Deployment still draws at rest.
        expect({
          platform,
          n,
          rest: selects.filter((e) => e.rest).length,
        }).toEqual({ platform, n, rest: n });
        expect({ platform, n, problems: sceneProblems(s) }).toEqual({
          platform,
          n,
          problems: [],
        });
      }
    }
  });

  it("passes the geometry checks on a dense band with the path of every node", () => {
    const input = archInput(denseBand(12));
    const s = lanesScene(input);
    for (const id of input.ids) {
      const near = new Set(neighborhood(input.model, id, 2));
      expect({
        id,
        problems: sceneProblems(s, settle(s, onPath(s.edges, near))),
      }).toEqual({ id, problems: [] });
    }
  });

  it("keeps every path out from under the lane names at rest", () => {
    // Each lane's name is an 18 px pill 4 px into the lane, as tall as the lane less 4 px each way.
    for (const f of [defaultCluster(), onlyPlatform(), manyNamespaces(24)]) {
      const input = archInput(f);
      const s = lanesScene(input);
      const pills = (s.parts?.frames ?? [])
        .filter((x) => x.kind === "lane")
        .map((x) => ({
          x0: 4,
          x1: 22,
          y0: x.box.y + 4,
          y1: x.box.y + x.box.h - 4,
        }));
      for (const id of input.ids) {
        const near = new Set(neighborhood(input.model, id, 2));
        const under: string[] = [];
        for (const e of settle(s, onPath(s.edges, near))) {
          const pts = e.pts ?? [];
          for (let i = 1; i < pts.length; i++) {
            const [ax, ay] = pts[i - 1];
            const [bx, by] = pts[i];
            const hit = pills.some(
              (p) =>
                Math.min(ax, bx) < p.x1 &&
                Math.max(ax, bx) > p.x0 &&
                Math.min(ay, by) < p.y1 &&
                Math.max(ay, by) > p.y0,
            );
            if (hit) under.push(e.key);
          }
        }
        expect({ id, under }).toEqual({ id, under: [] });
      }
    }
  });

  it("passes the geometry checks on a focused object map at depth 2", () => {
    const f = defaultCluster();
    const model = archInput(f).model;
    const s = lanesScene(
      archInput(f, { ids: neighborhood(model, IDS.web, 2) }),
    );
    expect(sceneProblems(s)).toEqual([]);
  });
});
