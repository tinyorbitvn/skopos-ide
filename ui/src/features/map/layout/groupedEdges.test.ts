import { describe, expect, it } from "vitest";
import type { SceneEdge } from "../scene";
import {
  type ArchFixture,
  archInput,
  argoDense,
  argoTwo,
  bigOwner,
  crossNamespaces,
  defaultCluster,
  denseBand,
  denseCluster,
  GROUPED_FIXTURES,
  IDS,
  platformFan,
} from "./architectureFixtures";
import {
  channelDepths,
  channels,
  groupedEdges,
  groupedScene,
  needFor,
  overCapacity,
  routeGrouped,
} from "./groupedEdges";
import {
  DEFAULT_ROOM,
  type GroupedInput,
  layoutGrouped,
} from "./groupedLayout";
import { neighborhood } from "./neighborhood";
import { settle } from "./partsEdges";
import { sceneProblems } from "./sceneChecks";

const input = (f: ArchFixture, over: Partial<GroupedInput> = {}) =>
  archInput(f, over) as GroupedInput;
const scene = (f: ArchFixture, over: Partial<GroupedInput> = {}) =>
  groupedScene(input(f, over));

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

describe("Grouped's edges", () => {
  it.each(GROUPED_FIXTURES)(
    "routes every edge of %s apart, on its ends and around the parts, at rest and on each path",
    (_, make) => {
      const i = input(make());
      const s = groupedScene(i);
      expect(sceneProblems(s)).toEqual([]);
      // Every node's path for the small fixtures; every 7th node on the big ones keeps this fast.
      const step = i.ids.length > 80 ? 7 : 1;
      i.ids.forEach((id, n) => {
        if (n % step !== 0) return;
        const near = new Set(neighborhood(i.model, id, 2));
        expect({
          id,
          problems: sceneProblems(s, settle(s, onPath(s.edges, near))),
        }).toEqual({ id, problems: [] });
      });
    },
  );

  it.each(GROUPED_FIXTURES)(
    "routes every focused view of %s apart at depth 1 and 2, in the drawer and on the object page",
    (_, make) => {
      const base = input(make());
      // Every node as the focus for the small fixtures; every 7th node on the big ones.
      const step = base.ids.length > 80 ? 7 : 1;
      base.ids.forEach((focus, n) => {
        if (n % step !== 0) return;
        for (const depth of [1, 2] as const) {
          for (const compact of [false, true]) {
            const ids = neighborhood(base.model, focus, depth);
            const s = groupedScene({
              ...base,
              ids,
              compact,
              keep: new Set([focus]),
            });
            expect({
              focus,
              depth,
              compact,
              problems: sceneProblems(s),
            }).toEqual({ focus, depth, compact, problems: [] });
          }
        }
      });
    },
  );

  it("draws every edge at rest but an Application's manages into its own frame", () => {
    const i = input(argoTwo());
    const s = groupedScene(i);
    const path = s.edges.filter((e) => !e.rest);
    expect(path.length).toBeGreaterThan(0);
    for (const e of path)
      expect({ key: e.key, rel: e.rel }).toEqual({
        key: e.key,
        rel: "manages",
      });
    // The Service's route edge stays at rest.
    const routes = s.edges.find((e) =>
      e.members?.includes(`${IDS.ingress}>routes>${IDS.service}`),
    );
    expect(routes?.rest).toBe(true);
  });

  it("keeps an edge between two namespaces at rest, through the lane", () => {
    const s = scene(crossNamespaces());
    const across = s.edges.filter((e) => e.rest && e.across);
    expect(across.length).toBeGreaterThan(0);
  });

  it.each([
    ["default", defaultCluster],
    ["dense namespace 24", () => denseBand(24)],
    ["dense platform namespace 24", () => denseBand(24, true)],
    ["dense cluster row 18", () => denseCluster(18)],
    ["dense Argo CD namespace 24", () => argoDense(24)],
    ["big owner", () => bigOwner()],
  ] as [string, () => ArchFixture][])(
    "widens the channels of %s until each holds the runs through it",
    (_, make) => {
      const { layout, edges } = routeGrouped(input(make()));
      expect(overCapacity(layout, edges)).toEqual([]);
    },
  );

  it("sizes the shelf slots by the busiest one, not by the runs of all slots together", () => {
    const n = 6;
    const { layout, edges } = routeGrouped(input(platformFan(n)));
    expect(
      channels(layout).filter((c) => c.key === "slot").length,
    ).toBeGreaterThan(1);
    expect(channelDepths(layout, edges).get("slot")).toBe(n);
    expect(layout.widths.slot).toBe(needFor(n));
  });

  it("widens the lane and the strip channel past their defaults for a dense cluster row", () => {
    const i = input(denseCluster(18));
    const l = layoutGrouped(i);
    expect(
      Math.max(...channelDepths(l, groupedEdges(i, l)).values()),
    ).toBeGreaterThan(3);
    expect(overCapacity(l, groupedEdges(i, l)).length).toBeGreaterThan(0);
    const { layout } = routeGrouped(i);
    expect(layout.widths.lane).toBeGreaterThan(DEFAULT_ROOM.lane);
    expect(layout.widths.strip).toBeGreaterThan(DEFAULT_ROOM.strip);
  });

  it("draws a Pod that a search keeps out of its row's fold as a square in that row", () => {
    const kept = "Pod/load/api-6c-117";
    const folded = scene(bigOwner());
    expect(folded.parts?.squares.some((q) => q.id === kept)).toBe(false);
    const s = scene(bigOwner(), { keep: new Set([kept]) });
    const square = s.parts?.squares.find((q) => q.id === kept);
    const row = s.parts?.items
      .flatMap((i) => i.rows ?? [])
      .find((r) => r.id === "ReplicaSet/load/api-6c");
    if (!square || !row) throw new Error("no square or row");
    expect(square.box.y).toBeGreaterThanOrEqual(row.box.y);
    expect(square.box.y + square.box.h).toBeLessThanOrEqual(
      row.box.y + row.box.h,
    );
    expect(sceneProblems(s)).toEqual([]);
  });

  it("draws the cluster row alone when the view holds no namespace, its edges at rest", () => {
    const f = defaultCluster();
    const ids = f.nodes.filter((n) => n.namespace === "").map((n) => n.id);
    const s = scene(f, { ids });
    expect([...new Set(s.parts?.frames.map((x) => x.kind))].sort()).toEqual([
      "section",
      "strip",
    ]);
    expect(s.edges.length).toBeGreaterThan(0);
    expect(s.edges.every((e) => e.rest)).toBe(true);
    expect(sceneProblems(s)).toEqual([]);
  });

  it("draws an empty scene with a finite extent when the view holds nothing", () => {
    const s = scene(defaultCluster(), { ids: [] });
    expect(s.parts?.frames).toEqual([]);
    expect(s.parts?.items).toEqual([]);
    expect(s.edges).toEqual([]);
    expect(Object.values(s.extent).every(Number.isFinite)).toBe(true);
  });
});
