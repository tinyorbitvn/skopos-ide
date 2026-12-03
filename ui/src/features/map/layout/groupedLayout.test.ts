import { describe, expect, it } from "vitest";
import { gnode, ns } from "../../../test/graph";
import { buildModel } from "../model";
import type { Box, SceneItem } from "../scene";
import {
  type ArchFixture,
  archInput,
  argoAppOfApps,
  argoGone,
  argoMany,
  argoMixed,
  argoShared,
  argoTwo,
  bareAndLonely,
  bigOwner,
  crossNamespaces,
  defaultCluster,
  denseBand,
  GROUPED_FIXTURES,
  IDS,
  LONG,
  longNames,
  manyNamespaces,
  rbacMissing,
} from "./architectureFixtures";
import {
  CIRCLE_W,
  GROUP_LABEL,
  type GroupedInput,
  layoutGrouped,
  NOT_VISIBLE,
  OWN_W,
} from "./groupedLayout";
import { TAB_ROOM, toScene } from "./partsBuilder";
import { sceneProblems } from "./sceneChecks";
import { FIT, textW } from "./text";

const input = (f: ArchFixture, over: Partial<GroupedInput> = {}) =>
  archInput(f, over) as GroupedInput;
const lay = (f: ArchFixture, over: Partial<GroupedInput> = {}) =>
  layoutGrouped(input(f, over));
const right = (b: Box) => b.x + b.w;
const bottom = (b: Box) => b.y + b.h;
const inside = (a: Box, b: Box) =>
  a.x >= b.x - 0.5 &&
  a.y >= b.y - 0.5 &&
  right(a) <= right(b) + 0.5 &&
  bottom(a) <= bottom(b) + 0.5;

const item = (l: ReturnType<typeof lay>, key: string) =>
  l.parts.items.find((i) => i.key === key) as SceneItem;
const frame = (l: ReturnType<typeof lay>, key: string) =>
  l.parts.frames.find((f) => f.key === key);

describe("the Grouped layout", () => {
  it.each(GROUPED_FIXTURES)(
    "places every drawn node of %s, its parts apart and inside their frames",
    (_, make) => {
      const f = make();
      const l = lay(f);
      for (const id of f.nodes.map((n) => n.id)) {
        expect(l.centres[id], id).toBeDefined();
      }
      expect(sceneProblems(toScene(l, []))).toEqual([]);
    },
  );

  it("draws the cluster row's groups in order, each with its kinds", () => {
    const l = lay(defaultCluster());
    expect(frame(l, "strip:cluster")).toMatchObject({
      kind: "strip",
      label: "Cluster",
      parent: "",
    });
    const groups = l.parts.frames.filter((f) => f.parent === "strip:cluster");
    expect(groups.map((g) => [g.key, g.section, g.label])).toEqual([
      ["group:entry", "entry", GROUP_LABEL.entry],
      ["group:storage", "storage", GROUP_LABEL.storage],
      ["group:access", "access", GROUP_LABEL.access],
    ]);
    expect(GROUP_LABEL).toEqual({
      entry: "Entry",
      storage: "Storage",
      access: "Cluster-wide access",
      policies: "Policies",
    });
    expect(item(l, IDS.lb)).toMatchObject({
      look: "circle",
      frame: "group:entry",
    });
    expect(item(l, IDS.ingressClass).frame).toBe("group:entry");
    expect(item(l, IDS.clusterBinding).frame).toBe("group:access");
    expect(item(l, IDS.clusterRole).frame).toBe("group:access");
    // A StorageClass is a box with its PersistentVolumes as squares.
    const sc = item(l, IDS.storageClass);
    expect(sc).toMatchObject({ look: "box", frame: "group:storage" });
    expect(sc.sub).toBe("3 volumes");
    const pvs = l.parts.squares.filter((s) => s.owner === IDS.storageClass);
    expect(pvs.map((s) => s.id).sort()).toEqual(
      [IDS.pv0, IDS.pv1, IDS.pvSpare].sort(),
    );
    // Groups share one height; the row sits above everything else.
    expect(new Set(groups.map((g) => g.box.h)).size).toBe(1);
    const row = l.boxes["strip:cluster"];
    for (const f of l.parts.frames.filter((x) => x.parent === "")) {
      if (f.key !== "strip:cluster")
        expect(f.box.y).toBeGreaterThan(bottom(row));
    }
  });

  it("puts a PersistentVolume with no drawn StorageClass in Storage as a circle", () => {
    const f = defaultCluster();
    const nodes = f.nodes.filter((n) => n.kind !== "StorageClass");
    const kept = new Set(nodes.map((n) => n.id));
    const l = lay({
      ...f,
      nodes,
      edges: f.edges.filter((e) => kept.has(e.from) && kept.has(e.to)),
    });
    expect(item(l, IDS.pvSpare)).toMatchObject({
      look: "circle",
      frame: "group:storage",
    });
  });

  it("leaves out an empty group, and says so when the account may not list its kinds", () => {
    expect(frame(lay(defaultCluster()), "group:policies")).toBeUndefined();
    const l = lay(rbacMissing());
    expect(frame(l, "group:storage")?.sub).toBe(NOT_VISIBLE);
    expect(frame(l, "group:access")?.sub).toBe(NOT_VISIBLE);
    expect(NOT_VISIBLE).toBe("Not visible to this account");
    // The drawer shows a group only when it has items.
    const drawer = lay(rbacMissing(), { compact: true });
    expect(frame(drawer, "group:storage")).toBeUndefined();
    expect(frame(drawer, "group:access")).toBeUndefined();
    expect(frame(drawer, "group:entry")).toBeDefined();
  });

  it("puts a group's note on its own line, above the items the account may list", () => {
    const l = lay(rbacMissing());
    const entry = frame(l, "group:entry");
    expect(entry?.sub).toBe(NOT_VISIBLE);
    const lb = item(l, IDS.lb);
    expect(lb.frame).toBe("group:entry");
    // The note sits on a 29 px baseline under the group's top; the items start 8 px or more below it.
    expect(lb.box.y).toBeGreaterThanOrEqual((entry?.box.y ?? 0) + 29 + 8);
  });

  it("draws no cluster row and no Platform frame when they would be empty", () => {
    const l = lay(manyNamespaces(3));
    expect(frame(l, "strip:cluster")).toBeUndefined();
    expect(frame(l, "platform")).toBeUndefined();
  });

  it("stacks the application namespaces in one column by name, under the cluster row", () => {
    const l = lay(manyNamespaces(4));
    const tops = l.parts.frames.filter((f) => f.kind === "namespace");
    expect(tops.map((f) => f.key)).toEqual([
      "ns:team-01",
      "ns:team-02",
      "ns:team-03",
      "ns:team-04",
    ]);
    const xs = new Set(tops.map((f) => f.box.x));
    expect(xs.size).toBe(1);
    for (let i = 1; i < tops.length; i++) {
      expect(tops[i].box.y).toBeGreaterThan(bottom(tops[i - 1].box));
    }
    // The lane runs left of the column.
    expect(l.lane).toBeLessThan(tops[0].box.x);
  });

  it("lays a namespace out in columns by level, with its header in a corner tab", () => {
    const l = lay(defaultCluster());
    const shop = l.boxes["ns:shop"];
    expect(frame(l, "ns:shop")).toMatchObject({
      kind: "namespace",
      namespace: "shop",
      role: "application",
    });
    const head = l.parts.headers.find((h) => h.key === "head:shop");
    expect(head).toMatchObject({ look: "tab", frame: "ns:shop", menu: true });
    expect(head?.box.x).toBe(shop.x);
    expect(head?.box.y).toBe(shop.y);
    expect(head?.sub).toBe("21 objects");
    expect(head?.badge).toBe("Argo CD · shop");
    const x = (id: string) => item(l, id).box.x;
    // Entry, then Services and policies, owners, config, bindings, roles.
    expect(x(IDS.ingress)).toBeLessThan(x(IDS.service));
    expect(x(IDS.service)).toBe(x(IDS.policy));
    expect(x(IDS.service)).toBe(x(IDS.hpa));
    expect(x(IDS.service)).toBeLessThan(x(IDS.web));
    expect(x(IDS.web)).toBe(x(IDS.db));
    expect(x(IDS.web)).toBe(x(IDS.cron));
    expect(x(IDS.web) + OWN_W).toBeLessThan(x(IDS.config));
    expect(x(IDS.config)).toBe(x(IDS.claim0));
    expect(x(IDS.config)).toBeLessThan(x(IDS.roleBinding));
    expect(x(IDS.roleBinding)).toBeLessThan(x(IDS.role));
    expect(item(l, IDS.service)).toMatchObject({ look: "circle" });
    expect(item(l, IDS.service).box.w).toBe(CIRCLE_W);
    // What serves an owner sits in its row; a binding level with what it binds.
    const y = (id: string) => item(l, id).box.y;
    expect(y(IDS.service)).toBe(y(IDS.web));
    expect(y(IDS.ingress)).toBe(y(IDS.web));
    expect(y(IDS.config)).toBe(y(IDS.web));
    expect(y(IDS.roleBinding)).toBe(y(IDS.account));
    expect(y(IDS.role)).toBe(y(IDS.roleBinding));
  });

  it("keeps each owner's config, bindings and Roles in its row, the row as tall as they need", () => {
    const l = lay(denseBand(12));
    const item = (id: string) => {
      const i = l.parts.items.find((x) => x.key === id);
      if (!i) throw new Error(`no item ${id}`);
      return i.box;
    };
    for (let i = 0; i < 12; i++) {
      const app = `app-${String(i).padStart(2, "0")}`;
      const own = item(`Deployment/shop/${app}`);
      const next =
        i < 11
          ? item(`Deployment/shop/app-${String(i + 1).padStart(2, "0")}`).y
          : Infinity;
      for (const kind of ["ConfigMap", "Secret", "ServiceAccount"]) {
        const id = `${kind}/shop/${app}`;
        const c = item(id);
        expect({ id, top: c.y >= own.y, under: bottom(c) < next }).toEqual({
          id,
          top: true,
          under: true,
        });
      }
    }
  });

  it("gives an owner a row per ReplicaSet or Job with its own Pods, and squares under the header otherwise", () => {
    const l = lay(defaultCluster());
    const web = item(l, IDS.web);
    expect(web.look).toBe("box");
    expect(web.rows?.map((r) => r.id)).toEqual([IDS.webRs]);
    const sq = (owner: string) =>
      l.parts.squares.filter((s) => s.owner === owner).map((s) => s.id);
    expect(sq(IDS.web).sort()).toEqual([IDS.podA, IDS.podB].sort());
    const row = web.rows?.[0].box as Box;
    for (const s of l.parts.squares.filter((s) => s.owner === IDS.web)) {
      expect(inside(s.box, row)).toBe(true);
    }
    expect(l.parts.alias[IDS.webRs]).toBe(IDS.web);
    expect(item(l, IDS.cron).rows?.map((r) => r.id)).toEqual([IDS.job]);
    expect(sq(IDS.cron)).toEqual([IDS.jobPod]);
    expect(item(l, IDS.db).rows).toBeUndefined();
    expect(sq(IDS.db).sort()).toEqual([IDS.db0, IDS.db1].sort());
  });

  it("shows a rollout as two rows, and folds each row's Pods behind its own chip", () => {
    const f = bigOwner(40, 1);
    const old = "ReplicaSet/load/api-5b";
    f.nodes.push(
      { ...f.nodes[1], id: old, name: "api-5b" },
      ...[0, 1, 2].map((i) => ({
        ...f.nodes[3],
        id: `Pod/load/api-5b-${i}`,
        name: `api-5b-${i}`,
      })),
    );
    f.edges.push(
      { from: "Deployment/load/api", rel: "owns", to: old },
      ...[0, 1, 2].map((i) => ({
        from: old,
        rel: "owns" as const,
        to: `Pod/load/api-5b-${i}`,
      })),
    );
    const l = lay(f);
    const api = item(l, "Deployment/load/api");
    expect(api.rows?.map((r) => r.id)).toEqual([old, "ReplicaSet/load/api-6c"]);
    const chip = l.parts.chips.find(
      (c) => c.owner === "ReplicaSet/load/api-6c",
    );
    expect(chip?.hidden).toBeGreaterThan(0);
    expect(l.parts.chips.find((c) => c.owner === old)).toBeUndefined();
    // The failing Pod never folds; folded Pods stand for their owner.
    expect(l.parts.squares.some((s) => s.id === "Pod/load/api-6c-0")).toBe(
      true,
    );
    const folded = "Pod/load/api-6c-39";
    expect(l.parts.squares.some((s) => s.id === folded)).toBe(false);
    expect(l.parts.alias[folded]).toBe("Deployment/load/api");
    const opened = lay(f, { open: new Set(["ReplicaSet/load/api-6c"]) });
    expect(opened.parts.squares.some((s) => s.id === folded)).toBe(true);
  });

  it("puts the platform namespaces on a shelf in the Platform frame, below the application column", () => {
    const l = lay(defaultCluster());
    const pf = l.boxes.platform;
    expect(frame(l, "platform")).toMatchObject({
      kind: "platform",
      label: "Platform",
      sub: "2 namespaces",
    });
    const argocd = frame(l, "ns:argocd");
    const nginx = frame(l, "ns:ingress-nginx");
    expect(argocd?.parent).toBe("platform");
    expect(nginx?.parent).toBe("platform");
    expect(argocd?.role).toBe("platform");
    expect(argocd?.box.y).toBe(nginx?.box.y);
    expect(nginx?.box.x).toBeGreaterThan(right(argocd?.box as Box));
    expect(pf.y).toBeGreaterThan(
      bottom(l.boxes["argo:Application/argocd/shop"]),
    );
    expect(l.shelves).toHaveLength(1);
    expect(l.shelves[0]).toBeLessThan(argocd?.box.y as number);
  });

  it("frames a namespace with the Application that deploys it, the Application as its tab and nowhere else", () => {
    const l = lay(defaultCluster());
    const argo = frame(l, "argo:Application/argocd/shop");
    expect(argo).toMatchObject({ kind: "argo", label: "shop", parent: "" });
    expect(frame(l, "ns:shop")?.parent).toBe("argo:Application/argocd/shop");
    const tab = item(l, IDS.app);
    expect(tab).toMatchObject({
      look: "tab",
      frame: "argo:Application/argocd/shop",
      sub: "Healthy",
    });
    expect(tab.box.y).toBeLessThan(l.boxes["ns:shop"].y);
    expect(l.parts.items.filter((i) => i.key === IDS.app)).toHaveLength(1);
    // The argocd namespace keeps its other objects.
    expect(item(l, IDS.argoServer).frame).toBe("ns:argocd");
  });

  it("draws every Application once, however the destinations meet", () => {
    for (const [, make] of GROUPED_FIXTURES) {
      const f = make();
      const l = lay(f);
      for (const n of f.nodes.filter((x) => x.kind === "Application")) {
        const drawnAs = l.parts.items.filter((i) => i.key === n.id).length;
        const folded = l.parts.alias[n.id] !== undefined ? 1 : 0;
        expect(drawnAs + folded, n.id).toBe(1);
      }
    }
  });

  it("shares one frame among Applications whose destinations meet, with a chip each", () => {
    const l = lay(argoShared());
    const shop = frame(l, "argo:Application/argocd/back");
    expect(shop?.label).toBe("2 Applications");
    expect(frame(l, "ns:shop")?.parent).toBe(shop?.key);
    expect(item(l, "Application/argocd/back").look).toBe("chip");
    expect(item(l, "Application/argocd/front").look).toBe("chip");
    // `one` and `two` meet in `beta`: one frame holds alpha, beta and gamma.
    const ab = frame(l, "argo:Application/argocd/one");
    for (const ns of ["alpha", "beta", "gamma"])
      expect(frame(l, `ns:${ns}`)?.parent).toBe(ab?.key);
    const two = argoTwo();
    const t = lay(two);
    // A frame takes its key from its first Application by name.
    const both = frame(t, "argo:Application/argocd/canary");
    expect(both?.label).toBe("2 Applications");
    expect(frame(t, "ns:shop")?.parent).toBe(both?.key);
    expect(frame(t, "ns:shop-canary")?.parent).toBe(both?.key);
  });

  it("shows three Applications' chips by name, then +N, and every chip when open", () => {
    const l = lay(argoMany(5));
    const key = "argo:Application/argocd/part-0";
    expect(
      l.parts.items.filter((i) => i.frame === key).map((i) => i.key),
    ).toEqual([0, 1, 2].map((i) => `Application/argocd/part-${i}`));
    expect(l.parts.chips.find((c) => c.owner === key)).toMatchObject({
      hidden: 2,
      open: false,
    });
    expect(l.parts.alias["Application/argocd/part-4"]).toBe(key);
    expect(l.centres["Application/argocd/part-4"]).toBeDefined();
    const opened = lay(argoMany(5), { open: new Set([key]) });
    expect(
      opened.parts.items.filter((i) => i.frame === key).map((i) => i.key),
    ).toHaveLength(5);
    expect(opened.parts.chips.find((c) => c.owner === key)?.open).toBe(true);
    // A selected Application keeps its chip.
    const kept = lay(argoMany(5), {
      keep: new Set(["Application/argocd/part-4"]),
    });
    expect(
      kept.parts.items.some((i) => i.key === "Application/argocd/part-4"),
    ).toBe(true);
  });

  it("sets a frame in the application column when it holds an application namespace", () => {
    const l = lay(argoMixed());
    const argo = frame(l, "argo:Application/argocd/stack");
    expect(argo?.parent).toBe("");
    expect(frame(l, "ns:monitoring")?.parent).toBe(argo?.key);
    expect(frame(l, "ns:web")?.parent).toBe(argo?.key);
    expect(frame(l, "ns:argocd")?.parent).toBe("platform");
  });

  it("draws an Application with no drawn destination as a circle in its own namespace", () => {
    const l = lay(crossNamespaces());
    expect(item(l, "Application/argocd/loose")).toMatchObject({
      look: "circle",
      frame: "ns:argocd",
    });
    const gone = lay(argoGone());
    expect(gone.parts.frames.some((f) => f.kind === "argo")).toBe(false);
    expect(gone.parts.headers.find((h) => h.key === "head:shop")?.badge).toBe(
      "Argo CD · gone",
    );
  });

  it("keeps a namespace tab's name whole, and cuts its Argo CD badge to the tab first", () => {
    for (const [name, app] of [
      ["monitoring", "kube-prometheus-stack"],
      ["payments-api", "payments-production-eu-west-1-blue-green-rollout"],
    ]) {
      const nodes = [gnode(`Deployment/${name}/web`)];
      const l = layoutGrouped({
        model: buildModel(nodes, []),
        ids: nodes.map((n) => n.id),
        namespaces: [
          { ...ns(name, 1), deployedBy: [`Application/argocd/${app}`] },
        ],
        missing: [],
        open: new Set(),
        keep: new Set(),
      });
      const head = l.parts.headers.find((h) => h.key === `head:${name}`);
      expect(head?.name).toBe(name);
      expect(head?.badge.startsWith("Argo CD")).toBe(true);
      expect(head?.badge.endsWith("…")).toBe(true);
      expect(head?.title).toContain(app);
      const text =
        textW(head?.name ?? "", 13, true) / FIT +
        (head?.sub ? 8 + textW(head.sub, 12) / FIT : 0) +
        (head?.badge ? 8 + textW(head.badge, 11) / FIT : 0);
      expect(TAB_ROOM + text).toBeLessThanOrEqual((head?.box.w ?? 0) + 0.5);
    }
  });

  it("frames an app of apps' namespace with the root, its children as their own frames' tabs", () => {
    const l = lay(argoAppOfApps());
    expect(frame(l, "ns:argocd")?.parent).toBe("argo:Application/argocd/root");
    expect(item(l, "Application/argocd/child-a").frame).toBe(
      "argo:Application/argocd/child-a",
    );
    expect(item(l, "AppProject/argocd/default").frame).toBe("ns:argocd");
  });

  it("cuts a 63-character name with … and keeps the frame narrow enough", () => {
    const l = lay(longNames());
    const head = l.parts.headers.find((h) => h.namespace === LONG);
    expect(head?.name.endsWith("…")).toBe(true);
    expect(l.boxes[`ns:${LONG}`].w).toBeLessThan(420);
    expect(head?.title.startsWith(LONG)).toBe(true);
    const lines = (l.parts.items[0]?.lines ?? []).length;
    expect(lines).toBeLessThanOrEqual(3);
  });

  it("keeps an empty namespace and a node-less record out, and draws a namespace of bare Pods", () => {
    const l = lay(bareAndLonely());
    expect(frame(l, "ns:empty")).toBeUndefined();
    expect(item(l, "pods:scratch")).toMatchObject({ look: "pods" });
    expect(item(l, "Service/edge/api").look).toBe("circle");
  });

  it("keeps the frame and header of a namespace whose only objects are Applications drawn as tabs", () => {
    const f = defaultCluster();
    const ids = f.nodes
      .filter((n) => n.namespace !== "argocd" || n.kind === "Application")
      .map((n) => n.id);
    const l = lay(f, { ids });
    expect(frame(l, "ns:argocd")).toMatchObject({ kind: "namespace" });
    expect(l.parts.headers.some((h) => h.key === "head:argocd")).toBe(true);
    expect(l.parts.items.filter((i) => i.frame === "ns:argocd")).toEqual([]);
    expect(item(l, IDS.app).look).toBe("tab");
    expect(sceneProblems(toScene(l, []))).toEqual([]);
  });
});
