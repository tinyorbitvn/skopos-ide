import { describe, expect, it } from "vitest";
import type { GraphStatus } from "../../../ipc/generated/GraphStatus";
import { gedge, gnode } from "../../../test/graph";
import { buildModel } from "../model";
import {
  CARD_SQUARES,
  podStrip,
  ROW_SQUARES,
  type StripPod,
  stripPods,
} from "./squares";

const pod = (
  name: string,
  status: GraphStatus = "nominal",
  pinned = false,
): StripPod => ({
  id: `Pod/a/${name}`,
  name,
  status,
  title: name,
  pinned,
});
const pods = (n: number, status: GraphStatus = "nominal", pinned = false) =>
  Array.from({ length: n }, (_, i) => pod(`p-${i}`, status, pinned));

describe("Pod squares", () => {
  it("puts unhealthy Pods first, then natural name order", () => {
    const strip = podStrip(
      "Deployment/a/web",
      [
        pod("pod-10"),
        pod("pod-2"),
        pod("pod-3", "critical"),
        pod("pod-1", "warning"),
        pod("pod-4", "neutral"),
      ],
      0,
      0,
      216,
      false,
      CARD_SQUARES,
    );
    expect(strip.squares.map((s) => s.id)).toEqual([
      "Pod/a/pod-3",
      "Pod/a/pod-1",
      "Pod/a/pod-2",
      "Pod/a/pod-10",
      "Pod/a/pod-4",
    ]);
    expect(strip.chip).toBeNull();
    expect(strip.height).toBe(10);
    expect(strip.squares[1].box).toEqual({ x: 14, y: 0, w: 10, h: 10 });
  });

  it("folds what does not fit two rows into a +N chip of two slots", () => {
    const strip = podStrip("o", pods(40), 100, 50, 216, false, CARD_SQUARES);
    // 15 squares a row, 30 in two rows, two slots for the chip.
    expect(strip.squares).toHaveLength(28);
    expect(strip.chip).toEqual({
      owner: "o",
      box: { x: 100 + 13 * 14, y: 50 + 14 - 2, w: 24, h: 14 },
      hidden: 12,
      open: false,
    });
    expect(strip.height).toBe(24);
  });

  it("a pinned Pod never folds, even past two rows", () => {
    const strip = podStrip(
      "o",
      [...pods(35, "critical", true), ...pods(5)],
      0,
      0,
      216,
      false,
      CARD_SQUARES,
    );
    expect(strip.squares).toHaveLength(35);
    expect(strip.squares.every((s) => s.status === "critical")).toBe(true);
    expect(strip.chip?.hidden).toBe(5);
    expect(strip.height).toBe(38);
  });

  it("emits no chip when every Pod is pinned, even over the cap", () => {
    for (const open of [false, true]) {
      const strip = podStrip(
        "o",
        pods(40, "nominal", true),
        0,
        0,
        216,
        open,
        CARD_SQUARES,
      );
      expect(strip.squares).toHaveLength(40);
      expect(strip.chip).toBeNull();
    }
  });

  it("takes three slots for a count of 100 or more", () => {
    const strip = podStrip("o", pods(250), 0, 0, 216, false, CARD_SQUARES);
    expect(strip.squares).toHaveLength(27);
    expect(strip.chip?.hidden).toBe(223);
    expect(strip.chip?.box.w).toBe(38);
  });

  it("shows every square when open and keeps the chip", () => {
    const strip = podStrip("o", pods(40), 0, 0, 216, true, CARD_SQUARES);
    expect(strip.squares).toHaveLength(40);
    expect(strip.chip).toMatchObject({ hidden: 12, open: true });
    expect(strip.height).toBe(38);
  });

  it("fits six small squares in a platform row", () => {
    const strip = podStrip("o", pods(10), 0, 0, 63, false, ROW_SQUARES);
    expect(strip.squares).toHaveLength(4);
    expect(strip.chip?.hidden).toBe(6);
    expect(strip.height).toBe(8);
  });
});

describe("pinned Pods", () => {
  it("pins a Pod with its own edge, a failing Pod and a kept Pod, not a shared edge", () => {
    const nodes = [
      gnode("StatefulSet/a/db"),
      gnode("Pod/a/db-0"),
      gnode("Pod/a/db-1", { status: "critical" }),
      gnode("Pod/a/db-2"),
      gnode("Pod/a/db-3"),
      gnode("PersistentVolumeClaim/a/data-db-0"),
      gnode("ConfigMap/a/db"),
    ];
    const edges = [
      ...["db-0", "db-1", "db-2", "db-3"].flatMap((p) => [
        gedge("StatefulSet/a/db", "owns", `Pod/a/${p}`),
        gedge(`Pod/a/${p}`, "mounts", "ConfigMap/a/db"),
      ]),
      gedge("Pod/a/db-0", "claims", "PersistentVolumeClaim/a/data-db-0"),
    ];
    const model = buildModel(nodes, edges);
    const strip = stripPods(
      model,
      ["Pod/a/db-0", "Pod/a/db-1", "Pod/a/db-2", "Pod/a/db-3"],
      new Set(["Pod/a/db-3"]),
    );
    expect(strip.map((p) => p.pinned)).toEqual([true, true, false, true]);
    expect(strip[1]).toMatchObject({
      name: "db-1",
      status: "critical",
      title: "Pod db-1, Failing",
    });
  });
});
