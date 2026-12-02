import { describe, expect, it } from "vitest";
import type { Box } from "../scene";
import {
  type Container,
  type End,
  nudge,
  ortho,
  Ports,
  type Routed,
  routeAcross,
  routeFromTile,
  routeInside,
  routeTiles,
} from "./route";

const end = (key: string, box: Box, side: End["side"] = "R"): End => ({
  key,
  box,
  side,
});
const card = (x: number, channel: number): Container => ({
  box: { x, y: channel + 18, w: 280, h: 400 },
  inner: [x + 7, x + 271],
  outer: [x - 6, x + 286],
  channel,
});

describe("orthogonal polylines", () => {
  it("drops repeated and straight-run points and ends in an arrow head", () => {
    const g = ortho(
      [
        [0, 0],
        [0, 0],
        [10, 0],
        [20, 0],
        [20, 10],
      ],
      true,
    );
    expect(g.pts).toEqual([
      [0, 0],
      [20, 0],
      [20, 10],
    ]);
    // The bend's radius is 6 px, or half the shorter leg: 5 px here.
    expect(g.d.startsWith("M0 0 L14 0 Q20 0 20 5")).toBe(true);
    expect(g.head).not.toBe("");
    expect(
      ortho(
        [
          [0, 0],
          [20, 0],
        ],
        false,
      ).head,
    ).toBe("");
  });
});

describe("ports", () => {
  it("gives each class its own point on a side, 6 px apart, inside the item", () => {
    const ports = new Ports();
    const a = end("a", { x: 0, y: 0, w: 100, h: 36 });
    expect(ports.y(a, "R", "use")).toBe(18);
    expect(ports.y(a, "R", "net")).toBe(24);
    expect(ports.y(a, "R", "use")).toBe(18);
    expect(ports.y(a, "L", "net")).toBe(18);
    const small = end("s", { x: 0, y: 0, w: 100, h: 10 });
    ports.y(small, "R", "use");
    expect(ports.y(small, "R", "net")).toBe(5);
  });
});

describe("routes", () => {
  const c = card(0, 82);
  it("runs inside a container along its gutter", () => {
    const a = end("a", { x: 22, y: 60, w: 232, h: 36 });
    const b = end("b", { x: 22, y: 110, w: 232, h: 36 });
    expect(routeInside(a, b, c, new Ports(), "use")).toEqual([
      [254, 78],
      [271, 78],
      [271, 128],
      [254, 128],
    ]);
  });

  it("crosses under the upper item, in its free band, only when each end has one side and they differ", () => {
    // Rows 16 px apart: the band under the upper row runs from 226 to 242.
    const upper = {
      ...end("a", { x: 22, y: 200, w: 111, h: 26 }, "L"),
      below: 234,
    };
    const lower = {
      ...end("b", { x: 143, y: 242, w: 111, h: 26 }, "R"),
      below: 276,
    };
    expect(routeInside(upper, lower, c, new Ports(), "use")).toEqual([
      [22, 213],
      [7, 213],
      [7, 234],
      [271, 234],
      [271, 255],
      [254, 255],
    ]);
    const left = {
      ...end("c", { x: 22, y: 242, w: 111, h: 26 }, "L"),
      below: 276,
    };
    const right = {
      ...end("d", { x: 143, y: 200, w: 111, h: 26 }, "R"),
      below: 234,
    };
    expect(routeInside(left, right, c, new Ports(), "use")).toEqual([
      [22, 255],
      [7, 255],
      [7, 234],
      [271, 234],
      [271, 213],
      [254, 213],
    ]);
  });

  it("joins two items level with each other by a straight line between their facing sides", () => {
    const a = end("a", { x: 22, y: 200, w: 111, h: 26 }, "L");
    const b = end("b", { x: 141, y: 200, w: 111, h: 26 }, "R");
    expect(routeInside(a, b, c, new Ports(), "use")).toEqual([
      [133, 213],
      [141, 213],
    ]);
    expect(routeInside(b, a, c, new Ports(), "use")).toEqual([
      [141, 213],
      [133, 213],
    ]);
  });

  it("keeps a route on one side of its container when both ends may attach there", () => {
    // `a` has no neighbour in its row, so it may attach on its right side too.
    const a = {
      ...end("a", { x: 22, y: 200, w: 111, h: 26 }, "L"),
      sides: ["L", "R"] as const,
    };
    const b = end("b", { x: 143, y: 234, w: 111, h: 26 }, "R");
    expect(routeInside(a, b, c, new Ports(), "use")).toEqual([
      [133, 213],
      [271, 213],
      [271, 247],
      [254, 247],
    ]);
  });

  it("runs between containers along the channel above the target", () => {
    const a = end("a", { x: 22, y: 160, w: 232, h: 36 });
    const b = end("b", { x: 330, y: 160, w: 232, h: 36 });
    expect(routeAcross(a, c, b, card(308, 82), new Ports(), "net")).toEqual([
      [254, 178],
      [286, 178],
      [286, 82],
      [594, 82],
      [594, 178],
      [562, 178],
    ]);
  });

  // Cards as Architecture lays them out: 280 wide, 28 apart, so neighbours share a gutter.
  const gridCard = (x: number, top: number, h: number): Container => ({
    box: { x, y: top, w: 280, h },
    inner: [x + 6, x + 274],
    outer: [x - 14, x + 294],
    channel: top - 14,
  });
  const both = (e: End): End => ({
    ...e,
    sides: [e.side, e.side === "L" ? "R" : "L"],
  });

  it("runs straight along the gutter two containers share when both ends may face it", () => {
    const upper = gridCard(308, 100, 380);
    const lower = gridCard(0, 508, 200);
    const app = both(end("app", { x: 20, y: 560, w: 116, h: 28 }, "L"));
    const band = both(end("card:shop", { x: 308, y: 100, w: 280, h: 52 }, "R"));
    expect(routeAcross(app, lower, band, upper, new Ports(), "argo")).toEqual([
      [136, 574],
      [294, 574],
      [294, 126],
      [308, 126],
    ]);
  });

  it("turns in the channel between two rows, not above the upper one", () => {
    const upper = gridCard(308, 100, 380);
    const lower = gridCard(0, 508, 200);
    const a = end("a", { x: 20, y: 560, w: 116, h: 28 }, "L");
    const b = end("b", { x: 452, y: 200, w: 116, h: 28 }, "R");
    expect(routeAcross(a, lower, b, upper, new Ports(), "net")).toEqual([
      [20, 574],
      [-14, 574],
      [-14, 494],
      [602, 494],
      [602, 214],
      [568, 214],
    ]);
  });

  it("enters an item from a tile on the side nearer the tile", () => {
    const box = gridCard(0, 200, 300);
    const tile = end("tile:access", { x: 400, y: 28, w: 150, h: 82 });
    const b = both(end("b", { x: 20, y: 260, w: 116, h: 28 }, "L"));
    expect(routeFromTile(tile, b, box, 130, new Ports(), "use")).toEqual([
      [475, 110],
      [475, 130],
      [294, 130],
      [294, 274],
      [136, 274],
    ]);
  });

  it("ends a square's route on its owner's bottom edge under the square", () => {
    const a = end("a", { x: 22, y: 60, w: 232, h: 36 });
    const sq: End = {
      key: "Pod/a/p",
      box: { x: 22, y: 110, w: 232, h: 70 },
      side: "R",
      squareX: 45,
    };
    expect(routeInside(a, sq, c, new Ports(), "use")).toEqual([
      [254, 78],
      [271, 78],
      [271, 183],
      [45, 183],
      [45, 180],
    ]);
  });

  it("leaves a tile at its bottom and runs along the channel under the strip", () => {
    const tile = end("tile:classes", { x: 10, y: 28, w: 150, h: 82 });
    const b = end("b", { x: 22, y: 220, w: 232, h: 36 });
    expect(routeFromTile(tile, b, c, 130, new Ports(), "use")).toEqual([
      [85, 110],
      [85, 130],
      [286, 130],
      [286, 238],
      [254, 238],
    ]);
    const other = end("tile:storage", { x: 168, y: 28, w: 150, h: 82 });
    expect(routeTiles(tile, other, 130, new Ports(), "use")).toEqual([
      [85, 110],
      [85, 130],
      [243, 130],
      [243, 110],
    ]);
  });
});

describe("nudging", () => {
  it("spreads two runs of different classes 4 px apart, the shorter one inside", () => {
    const long: Routed = {
      pts: [
        [254, 100],
        [286, 100],
        [286, 300],
        [254, 300],
      ],
      cls: "use",
      ends: ["A", "B"],
    };
    const short: Routed = {
      pts: [
        [254, 150],
        [286, 150],
        [286, 250],
        [254, 250],
      ],
      cls: "net",
      ends: ["C", "D"],
    };
    nudge([long, short], [], [], () => undefined);
    expect(long.pts[1][0] - short.pts[1][0]).toBe(4);
    expect(long.pts[1][0]).toBe(long.pts[2][0]);
    expect(short.pts[0]).toEqual([254, 150]);
  });

  it("lets one class through a shared end keep one run", () => {
    const a: Routed = {
      pts: [
        [254, 100],
        [286, 100],
        [286, 300],
        [254, 300],
      ],
      cls: "use",
      ends: ["A", "B"],
    };
    const b: Routed = {
      pts: [
        [254, 100],
        [286, 100],
        [286, 250],
        [254, 250],
      ],
      cls: "use",
      ends: ["A", "C"],
    };
    nudge([a, b], [], [], () => undefined);
    expect(a.pts[1][0]).toBe(286);
    expect(b.pts[1][0]).toBe(286);
  });

  it("keeps pinned routes and moves the others off them", () => {
    const pinned: Routed = {
      pts: [
        [0, 0],
        [50, 0],
        [50, 100],
        [100, 100],
      ],
      cls: "net",
      ends: ["A", "B"],
    };
    const moving: Routed = {
      pts: [
        [0, 10],
        [50, 10],
        [50, 90],
        [100, 90],
      ],
      cls: "use",
      ends: ["C", "D"],
    };
    nudge([pinned, moving], [], [], () => undefined, 1);
    expect(pinned.pts).toEqual([
      [0, 0],
      [50, 0],
      [50, 100],
      [100, 100],
    ]);
    expect(moving.pts[1][0]).toBe(54);
    expect(moving.pts[2][0]).toBe(54);
    expect(moving.pts[0]).toEqual([0, 10]);
  });
  it("moves a free run out of the gap between two pinned runs", () => {
    const left: Routed = {
      pts: [
        [280, -20],
        [292, -20],
        [292, 120],
        [300, 120],
      ],
      cls: "net",
      ends: ["A", "B"],
    };
    const right: Routed = {
      pts: [
        [280, -30],
        [296, -30],
        [296, 130],
        [310, 130],
      ],
      cls: "net",
      ends: ["C", "D"],
    };
    const free: Routed = {
      pts: [
        [200, 0],
        [294, 0],
        [294, 100],
        [400, 100],
      ],
      cls: "use",
      ends: ["E", "F"],
    };
    nudge([left, right, free], [], [], () => undefined, 2);
    expect(left.pts[2][0]).toBe(292);
    expect(right.pts[2][0]).toBe(296);
    const x = free.pts[1][0];
    expect(Math.abs(x - 292) >= 4 && Math.abs(x - 296) >= 4).toBe(true);
    expect(x <= 288 || x >= 300).toBe(true);
  });
});
