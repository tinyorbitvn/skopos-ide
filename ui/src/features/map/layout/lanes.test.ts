import { describe, expect, it } from "vitest";
import { gnode, ns } from "../../../test/graph";
import type { Box } from "../scene";
import {
  type ArchFixture,
  archInput,
  bareAndLonely,
  bigOwner,
  configOnly,
  defaultCluster,
  IDS,
  LONG,
  longNames,
  manyNamespaces,
  noLoadBalancer,
  onlyPlatform,
} from "./architectureFixtures";
import {
  BAND_MAX,
  BAND_MIN,
  LANE_LABEL,
  LANES,
  layoutLanes,
  NAME_W,
} from "./lanes";
import { textW } from "./text";

const lay = (f: ArchFixture, over = {}) => layoutLanes(archInput(f, over));
const bottom = (b: Box) => b.y + b.h;
const within = (inner: Box, outer: Box) =>
  inner.y >= outer.y - 0.5 && bottom(inner) <= bottom(outer) + 0.5;

describe("the Lanes layout", () => {
  it("draws the strip, a band per application namespace and the platform band last, across three lanes", () => {
    const l = lay(defaultCluster());
    const frames = l.parts.frames;
    expect(frames.map((f) => [f.key, f.kind])).toEqual([
      ["strip", "strip"],
      ["band:shop", "band"],
      ["platform", "platform"],
      ["lane:entry", "lane"],
      ["lane:workloads", "lane"],
      ["lane:config", "lane"],
    ]);
    expect(
      frames.filter((f) => f.kind === "lane").map((f) => [f.section, f.label]),
    ).toEqual(LANES.map((id) => [id, LANE_LABEL[id]]));
    expect(LANE_LABEL).toEqual({
      entry: "Entry",
      workloads: "Workloads",
      config: "Config and storage",
    });
    const box = (key: string) => l.boxes[key];
    // The bands sit under the strip, side by side, with the platform band last.
    expect(box("band:shop").y).toBeGreaterThan(bottom(box("strip")));
    expect(box("platform").x).toBeGreaterThan(
      box("band:shop").x + box("band:shop").w,
    );
    expect(frames.find((f) => f.key === "band:shop")).toMatchObject({
      namespace: "shop",
      role: "application",
    });
    expect(frames.find((f) => f.key === "platform")?.label).toBe("Platform");
    // Each lane runs across the whole scene, under the whole strip.
    for (const lane of frames.filter((f) => f.kind === "lane")) {
      expect(lane.box.x).toBe(0);
      expect(lane.box.w).toBeGreaterThanOrEqual(box("strip").w);
    }
    // The band's header carries the namespace's name, status and menu.
    expect(l.parts.headers.find((h) => h.key === "head:shop")).toMatchObject({
      frame: "band:shop",
      look: "card",
      menu: true,
      badge: "Argo CD · shop",
      status: "critical",
    });
  });

  it("puts each kind in its lane: entry, workloads, and config with storage", () => {
    const l = lay(defaultCluster());
    const lane = (key: string) =>
      l.parts.frames.find(
        (f) => f.kind === "lane" && within(l.boxes[key], f.box),
      )?.section;
    expect([IDS.ingress, IDS.service].map(lane)).toEqual(["entry", "entry"]);
    expect([IDS.web, IDS.hpa, IDS.db, IDS.cron].map(lane)).toEqual([
      "workloads",
      "workloads",
      "workloads",
      "workloads",
    ]);
    expect(
      [
        IDS.config,
        IDS.tls,
        IDS.account,
        IDS.role,
        IDS.roleBinding,
        IDS.policy,
        IDS.claim0,
        IDS.pv0,
      ].map(lane),
    ).toEqual(Array(8).fill("config"));
    // An autoscaler right under its target, a bound volume right under its claim.
    expect(l.boxes[IDS.hpa].y).toBe(bottom(l.boxes[IDS.web]) + 8);
    expect(l.boxes[IDS.pv0].y).toBe(bottom(l.boxes[IDS.claim0]) + 8);
    // A ReplicaSet is drawn by its Deployment, a Job by its CronJob.
    expect(l.parts.alias[IDS.webRs]).toBe(IDS.web);
    expect(l.parts.alias[IDS.job]).toBe(IDS.cron);
  });

  it("lines the lanes up: every item sits in one lane, each lane as tall as its tallest cell", () => {
    for (const f of [defaultCluster(), manyNamespaces(24), bigOwner()]) {
      const l = lay(f);
      const lanes = l.parts.frames.filter((x) => x.kind === "lane");
      for (const it of [...l.parts.items, ...l.parts.headers]) {
        if (it.key.startsWith("head:") && it.frame.startsWith("band:"))
          continue;
        expect({
          key: it.key,
          lanes: lanes.filter((x) => within(it.box, x.box)).length,
        }).toEqual({ key: it.key, lanes: 1 });
      }
      for (const lane of lanes) {
        const inside = [...l.parts.items, ...l.parts.headers].filter((it) =>
          within(it.box, lane.box),
        );
        if (inside.length === 0) continue;
        // 8 px under its tallest cell, or as tall as its upright name needs.
        const tallest = Math.max(...inside.map((it) => bottom(it.box)));
        const name = textW(lane.label, 11, true) + 16 + 16;
        expect(
          Math.abs(bottom(lane.box) - 8 - tallest) < 0.5 ||
            Math.abs(lane.box.h - name) < 0.5,
        ).toBe(true);
        expect(bottom(lane.box) - 8).toBeGreaterThanOrEqual(tallest - 0.5);
      }
    }
  });

  it("makes a band as wide as its widest cell, from 240 to 320 px", () => {
    const widths = (f: ArchFixture) =>
      lay(f)
        .parts.frames.filter((x) => x.kind === "band" || x.kind === "platform")
        .map((x) => x.box.w);
    expect(widths(defaultCluster())).toEqual([BAND_MIN, BAND_MIN]);
    const mid = "checkout-payments-gateway";
    const medium: ArchFixture = {
      nodes: [gnode(`Deployment/pay/${mid}`)],
      edges: [],
      namespaces: [ns("pay", 1)],
      missing: [],
    };
    const [w] = widths(medium);
    expect(w).toBeGreaterThan(BAND_MIN);
    expect(w).toBeLessThan(BAND_MAX);
    expect(
      lay(medium).parts.items.find((i) => i.node?.name === mid)?.name,
    ).toBe(mid);
    // A 63-character name stops at BAND_MAX and ends in … (spec §13.4); the tooltip keeps it.
    const l = lay(longNames());
    expect(widths(longNames())).toEqual([BAND_MAX]);
    const item = l.parts.items.find((i) => i.node?.name === LONG);
    expect(item?.name.endsWith("…")).toBe(true);
    expect(item?.title).toContain(LONG);
    const head = l.parts.headers.find((h) => h.namespace === LONG);
    expect(head?.name.endsWith("…")).toBe(true);
    expect(head?.title.startsWith(LONG)).toBe(true);
  });

  it("groups the platform band by namespace in each lane, under labels; the first label has the menu", () => {
    const f = defaultCluster();
    f.nodes.push(gnode("ConfigMap/ingress-nginx/controller"));
    const l = lay(f);
    const labels = l.parts.headers
      .filter((h) => h.look === "label")
      .map((h) => [h.key, h.frame, h.menu]);
    expect(labels).toEqual([
      ["head:ingress-nginx", "platform", true],
      ["head:argocd", "platform", true],
      ["head:ingress-nginx:workloads", "platform", false],
    ]);
    // Rows: the controller Service in Entry; Deployments and the Application in Workloads.
    const row = (id: string) => l.parts.items.find((i) => i.key === id);
    expect(row(IDS.ctrlSvc)).toMatchObject({ frame: "platform", look: "chip" });
    expect(row(IDS.ctrl)).toMatchObject({ frame: "platform", look: "row" });
    expect(row(IDS.app)).toMatchObject({ frame: "platform", look: "row" });
    expect(row(IDS.argoServer)).toMatchObject({ look: "row" });
    // A platform namespace's config is drawn by its first label.
    expect(l.parts.alias["ConfigMap/ingress-nginx/controller"]).toBe(
      "head:ingress-nginx",
    );
    // Its label sits right above its rows.
    expect(l.boxes[IDS.ctrlSvc].y).toBe(
      bottom(l.boxes["head:ingress-nginx"]) + 4,
    );
  });

  it("draws a platform namespace with only config as its label in the Config and storage lane", () => {
    const f = defaultCluster();
    f.nodes.push(gnode("ConfigMap/kube-public/cluster-info"));
    f.namespaces.push({
      ...ns("kube-public", 1),
      role: "platform",
      platformBy: "builtIn",
    });
    const l = lay(f);
    const head = l.parts.headers.find((h) => h.key === "head:kube-public");
    const config = l.parts.frames.find((x) => x.key === "lane:config");
    expect(head?.menu).toBe(true);
    expect(head && config && within(head.box, config.box)).toBe(true);
    expect(l.parts.alias["ConfigMap/kube-public/cluster-info"]).toBe(
      "head:kube-public",
    );
  });

  it("draws the inputs of spec §13: no load balancer, bare Pods, a lone Service, 24 namespaces, a big owner", () => {
    expect(lay(noLoadBalancer()).parts.tiles.some((t) => t.tile === "lb")).toBe(
      false,
    );
    const lonely = lay(bareAndLonely());
    expect(
      lonely.parts.frames
        .filter((x) => x.kind === "band")
        .map((x) => x.namespace),
    ).toEqual(["edge", "scratch"]);
    expect(lonely.parts.items.find((i) => i.key === "pods:scratch")?.sub).toBe(
      "2 Pods",
    );
    expect(lonely.parts.frames.filter((x) => x.kind === "lane")).toHaveLength(
      3,
    );
    const many = lay(manyNamespaces(24));
    const bands = many.parts.frames.filter((x) => x.kind === "band");
    expect(bands.map((x) => x.namespace)).toEqual(
      [...bands.map((x) => x.namespace)].sort(),
    );
    expect(bands).toHaveLength(24);
    const big = lay(bigOwner());
    expect(big.parts.chips).toHaveLength(1);
    expect(
      lay(bigOwner(), { open: new Set(["Deployment/load/api"]) }).parts.chips[0]
        .open,
    ).toBe(true);
  });

  it("draws the Platform band alone across the lanes when no application namespace is drawn", () => {
    const l = lay(onlyPlatform());
    expect(l.parts.frames.map((x) => x.key)).toEqual([
      "strip",
      "platform",
      "lane:entry",
      "lane:workloads",
      "lane:config",
    ]);
    expect(l.boxes.platform.x).toBe(NAME_W);
  });

  it("runs a band whose only objects are config down through all three lanes", () => {
    const l = lay(configOnly());
    const frame = (key: string) => {
      const f = l.parts.frames.find((x) => x.key === key);
      if (!f) throw new Error(`no ${key}`);
      return f.box;
    };
    const band = frame("band:notes");
    expect(band.y).toBeLessThan(frame("lane:entry").y);
    expect(bottom(band)).toBeGreaterThanOrEqual(bottom(frame("lane:config")));
    for (const id of ["ConfigMap/notes/settings", "Secret/notes/token"]) {
      expect(within(l.boxes[id], frame("lane:config"))).toBe(true);
    }
  });

  it("widens a band's right gutter on demand, keeping its items' width and moving the bands after it", () => {
    const base = lay(defaultCluster());
    const wide = layoutLanes(
      archInput(defaultCluster()),
      new Map([["band:shop", 68]]),
    );
    const shop = (l: typeof base) => l.boxes["band:shop"];
    expect(shop(wide).w).toBe(shop(base).w + 40);
    expect(wide.containers["band:shop"].inner[1]).toBe(
      shop(wide).x + shop(wide).w - 12,
    );
    expect(wide.boxes[IDS.web]).toEqual(base.boxes[IDS.web]);
    expect(wide.boxes.platform.x).toBe(base.boxes.platform.x + 40);
  });

  it("draws only the strip when no namespace is drawn", () => {
    const l = lay({
      nodes: [gnode(IDS.lb), gnode(IDS.ingressClass)],
      edges: [],
      namespaces: [],
      missing: [],
    });
    expect(l.parts.frames.map((f) => f.kind)).toEqual(["strip"]);
  });
});
