import { describe, expect, it } from "vitest";
import { buildModel } from "../model";
import { columnsFor, layoutArchitecture, toScene } from "./architecture";
import {
  type ArchFixture,
  archInput,
  argoTwo,
  bareAndLonely,
  bigOwner,
  defaultCluster,
  IDS,
  LONG,
  longNames,
  manyNamespaces,
  rbacMissing,
} from "./architectureFixtures";
import { neighborhood } from "./neighborhood";
import { sceneProblems } from "./sceneChecks";
import { NOT_VISIBLE } from "./strip";

const lay = (f: ArchFixture, over = {}) =>
  layoutArchitecture(archInput(f, over));
const itemOf = (l: ReturnType<typeof lay>, key: string) =>
  l.parts.items.find((i) => i.key === key);

describe("the Architecture layout", () => {
  it("draws the strip, a card per application namespace and the platform box", () => {
    const f = defaultCluster();
    const l = lay(f);
    const frames = l.parts.frames.map((fr) => [fr.key, fr.kind, fr.parent]);
    expect(frames).toEqual(
      expect.arrayContaining([
        ["strip", "strip", ""],
        ["card:shop", "card", ""],
        ["section:shop:entry", "section", "card:shop"],
        ["section:shop:workloads", "section", "card:shop"],
        ["section:shop:config", "section", "card:shop"],
        ["section:shop:storage", "section", "card:shop"],
        ["platform", "platform", ""],
        ["card:argocd", "card", "platform"],
        ["card:ingress-nginx", "card", "platform"],
      ]),
    );
    const shop = l.parts.headers.find((h) => h.namespace === "shop");
    expect(shop).toMatchObject({
      key: "head:shop",
      role: "application",
      sub: `${f.nodes.filter((n) => n.namespace === "shop").length} objects`,
      badge: "Argo CD · shop",
      status: "critical",
    });
    expect(
      l.parts.headers.find((h) => h.namespace === "ingress-nginx"),
    ).toMatchObject({
      role: "platform",
      sub: "Built-in list",
      badge: "",
    });
    // The strip on top, the cards under it, the platform box under them.
    const box = (key: string) => l.boxes[key];
    expect(box("card:shop").y).toBeGreaterThan(box("strip").y + box("strip").h);
    expect(box("platform").y).toBeGreaterThan(
      box("card:shop").y + box("card:shop").h,
    );
  });

  it("puts each kind in its section", () => {
    const l = lay(defaultCluster());
    const frameOf = (id: string) => itemOf(l, id)?.frame;
    expect(frameOf(IDS.ingress)).toBe("section:shop:entry");
    expect(frameOf(IDS.service)).toBe("section:shop:entry");
    for (const id of [IDS.web, IDS.db, IDS.cron, IDS.hpa])
      expect(frameOf(id)).toBe("section:shop:workloads");
    for (const id of [
      IDS.config,
      IDS.tls,
      IDS.account,
      IDS.role,
      IDS.roleBinding,
      IDS.policy,
    ]) {
      expect(frameOf(id)).toBe("section:shop:config");
    }
    expect(frameOf(IDS.claim0)).toBe("section:shop:storage");
    expect(itemOf(l, IDS.web)?.look).toBe("box");
    expect(itemOf(l, IDS.ingress)?.look).toBe("tile");
    expect(itemOf(l, IDS.config)?.look).toBe("chip");
  });

  it("draws a ReplicaSet and a Job inside their top owner, and Pods as its squares", () => {
    const l = lay(defaultCluster());
    expect(l.parts.alias[IDS.webRs]).toBe(IDS.web);
    expect(l.parts.alias[IDS.job]).toBe(IDS.cron);
    expect(itemOf(l, IDS.webRs)).toBeUndefined();
    const squares = (owner: string) =>
      l.parts.squares.filter((s) => s.owner === owner).map((s) => s.id);
    // The failing Pod comes first.
    expect(squares(IDS.web)).toEqual([IDS.podB, IDS.podA]);
    expect(squares(IDS.cron)).toEqual([IDS.jobPod]);
    expect(l.strips[IDS.web]).toEqual([IDS.podA, IDS.podB]);
  });

  it("puts an autoscaler right after its target", () => {
    const l = lay(defaultCluster());
    const web = itemOf(l, IDS.web)?.box;
    const hpa = itemOf(l, IDS.hpa)?.box;
    expect(hpa?.y).toBe((web?.y ?? 0) + (web?.h ?? 0) + 8);
    expect(itemOf(l, IDS.db)?.box.y).toBeGreaterThan(hpa?.y ?? 0);
  });

  it("puts a bound volume beside its claim and leaves cluster-scoped kinds to the strip", () => {
    const l = lay(defaultCluster());
    const claim = itemOf(l, IDS.claim0);
    const pv = itemOf(l, IDS.pv0);
    expect(pv?.box.y).toBe(claim?.box.y);
    expect(pv?.box.x).toBeGreaterThan(
      (claim?.box.x ?? 0) + (claim?.box.w ?? 0),
    );
    expect([claim?.side, pv?.side]).toEqual(["L", "R"]);
    expect(l.parts.alias[IDS.pvSpare]).toBe("tile:storage");
    expect(l.parts.alias[IDS.storageClass]).toBe("tile:storage");
    expect(l.parts.alias[IDS.ingressClass]).toBe("tile:classes");
    expect(l.parts.alias[IDS.clusterRole]).toBe("tile:access");
    expect(l.parts.tiles.map((t) => t.key)).toEqual([
      IDS.lb,
      "tile:classes",
      "tile:storage",
      "tile:autoscaling",
      "tile:policies",
      "tile:access",
    ]);
  });

  it("draws a platform namespace as rows, with the rest in its header", () => {
    const l = lay(defaultCluster());
    expect(itemOf(l, IDS.ctrl)).toMatchObject({
      look: "row",
      frame: "card:ingress-nginx",
    });
    expect(l.parts.squares.find((s) => s.id === IDS.ctrlPod)?.owner).toBe(
      IDS.ctrl,
    );
    expect(l.parts.alias[IDS.ctrlSvc]).toBe("head:ingress-nginx");
    expect(l.parts.alias[IDS.ctrlRs]).toBe(IDS.ctrl);
    expect(itemOf(l, IDS.app)).toMatchObject({
      look: "row",
      frame: "card:argocd",
    });
    expect(l.containerOf[IDS.app]).toBe("card:argocd");
    expect(l.containerOf["head:ingress-nginx"]).toBe("card:ingress-nginx");
  });

  it("leaves out empty sections and namespaces with no node", () => {
    const l = lay(bareAndLonely());
    const sections = (n: string) =>
      l.parts.frames
        .filter((f) => f.kind === "section" && f.namespace === n)
        .map((f) => f.section);
    expect(sections("scratch")).toEqual(["workloads"]);
    expect(itemOf(l, "pods:scratch")).toMatchObject({
      look: "pods",
      node: null,
      name: "Pods",
    });
    expect(
      l.parts.squares.filter((s) => s.owner === "pods:scratch"),
    ).toHaveLength(2);
    expect(sections("edge")).toEqual(["entry"]);
    expect(l.parts.frames.some((f) => f.namespace === "empty")).toBe(false);
    expect(
      l.parts.frames.some((f) => f.key === "strip" || f.key === "platform"),
    ).toBe(false);
  });

  it("wraps the cards to the columns the width holds", () => {
    expect(columnsFor(null)).toBe(3);
    expect(columnsFor(1000)).toBe(3);
    expect(columnsFor(400)).toBe(1);
    expect(columnsFor(1600)).toBe(5);
    const l = lay(manyNamespaces(24));
    const x = (n: string) => l.boxes[`card:${n}`].x;
    expect([x("team-01"), x("team-02"), x("team-03"), x("team-04")]).toEqual([
      0, 308, 616, 0,
    ]);
    const first = l.boxes["card:team-01"];
    expect(l.boxes["card:team-04"].y).toBeGreaterThanOrEqual(
      first.y + first.h + 28,
    );
    expect(l.containers["card:team-04"].channel).toBe(
      l.boxes["card:team-04"].y - 14,
    );
    const one = lay(manyNamespaces(3), { columns: 1 });
    expect(
      new Set(
        ["team-01", "team-02", "team-03"].map((n) => one.boxes[`card:${n}`].x),
      ),
    ).toEqual(new Set([0]));
  });

  it("folds the Pods of a big owner, failing ones first, and opens them", () => {
    const f = bigOwner(120, 3);
    const folded = lay(f);
    const squares = folded.parts.squares.filter(
      (s) => s.owner === "Deployment/load/api",
    );
    expect(squares).toHaveLength(30);
    expect(squares.slice(0, 3).map((s) => s.status)).toEqual([
      "critical",
      "critical",
      "critical",
    ]);
    expect(folded.parts.chips).toEqual([
      expect.objectContaining({
        owner: "Deployment/load/api",
        hidden: 90,
        open: false,
      }),
    ]);
    expect(folded.parts.alias["Pod/load/api-6c-100"]).toBe(
      "Deployment/load/api",
    );
    const open = lay(f, { open: new Set(["Deployment/load/api"]) });
    expect(open.parts.squares).toHaveLength(120);
    expect(open.parts.chips[0]).toMatchObject({ hidden: 90, open: true });
  });

  it("draws a kept Pod that would fold, and centres an alias on what draws it", () => {
    const l = lay(bigOwner(120, 3), { keep: new Set(["Pod/load/api-6c-119"]) });
    expect(l.parts.squares.some((s) => s.id === "Pod/load/api-6c-119")).toBe(
      true,
    );
    expect(l.parts.alias["Pod/load/api-6c-119"]).toBeUndefined();
    expect(l.centres["Pod/load/api-6c-100"]).toEqual(
      l.centres["Deployment/load/api"],
    );
    const d = lay(defaultCluster());
    expect(d.centres[IDS.webRs]).toEqual(d.centres[IDS.web]);
    expect(d.centres[IDS.ctrlSvc]).toBeDefined();
    expect(d.centres[IDS.ingressClass]).toBeDefined();
  });

  it("cuts a long name with an ellipsis and keeps the card's width", () => {
    const l = lay(longNames());
    const head = l.parts.headers[0];
    expect(head.name.endsWith("…")).toBe(true);
    expect(head.title.startsWith(LONG)).toBe(true);
    expect(l.boxes[`card:${LONG}`].w).toBe(280);
    const dep = l.parts.items[0];
    expect(dep.name.endsWith("…")).toBe(true);
    expect(dep.title).toContain(LONG);
  });

  it("says a tile is not visible when the account cannot list its kinds", () => {
    const l = lay(rbacMissing());
    const count = (key: string) =>
      l.parts.tiles.find((t) => t.key === key)?.count;
    expect(count("tile:classes")).toBe(NOT_VISIBLE);
    expect(count("tile:storage")).toBe(NOT_VISIBLE);
    expect(count("tile:access")).toBe(NOT_VISIBLE);
    expect(itemOf(l, IDS.claim0)).toBeDefined();
  });

  it("badges a namespace deployed by two Applications", () => {
    const l = lay(argoTwo());
    expect(
      l.parts.headers.find((h) => h.namespace === "shop-canary")?.badge,
    ).toBe("Argo CD · 2 Applications");
  });

  it("passes the geometry checks on every input", () => {
    const f = defaultCluster();
    const focus = archInput(f, {
      ids: neighborhood(buildModel(f.nodes, f.edges), IDS.web, 2),
    });
    const searched = archInput(bigOwner(), {
      keep: new Set(["Pod/load/api-6c-50", "Pod/load/api-6c-51"]),
    });
    const inputs = [
      archInput(f),
      archInput(bigOwner()),
      archInput(bigOwner(), { open: new Set(["Deployment/load/api"]) }),
      archInput(manyNamespaces(24)),
      archInput(rbacMissing()),
      archInput(argoTwo()),
      archInput(bareAndLonely()),
      archInput(longNames()),
      archInput(f, { columns: 1 }),
      focus,
      searched,
    ];
    for (const input of inputs) {
      expect(sceneProblems(toScene(layoutArchitecture(input), []))).toEqual([]);
    }
  });
});
