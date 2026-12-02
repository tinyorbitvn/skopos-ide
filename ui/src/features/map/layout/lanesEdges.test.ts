import { describe, expect, it } from "vitest";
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

  it("passes the geometry checks on a focused object map at depth 2", () => {
    const f = defaultCluster();
    const model = archInput(f).model;
    const s = lanesScene(
      archInput(f, { ids: neighborhood(model, IDS.web, 2) }),
    );
    expect(sceneProblems(s)).toEqual([]);
  });
});
