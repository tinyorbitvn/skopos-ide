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

  it("crosses above the target when the two sides differ", () => {
    const a = end("a", { x: 22, y: 200, w: 111, h: 26 }, "L");
    const b = end("b", { x: 143, y: 232, w: 111, h: 26 }, "R");
    expect(routeInside(a, b, c, new Ports(), "use")).toEqual([
      [22, 213],
      [7, 213],
      [7, 229],
      [271, 229],
      [271, 245],
      [254, 245],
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
