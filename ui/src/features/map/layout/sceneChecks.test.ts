import { describe, expect, it } from "vitest";
import type {
  Box,
  Pt,
  Scene,
  SceneEdge,
  SceneItem,
  SceneParts,
} from "../scene";
import { sceneProblems } from "./sceneChecks";

const box = (x: number, y: number, w: number, h: number): Box => ({
  x,
  y,
  w,
  h,
});

function item(key: string, b: Box, frame = "card:a"): SceneItem {
  return {
    key,
    node: null,
    look: "tile",
    frame,
    box: b,
    name: key,
    sub: "",
    title: key,
    side: "R",
  };
}

function edge(
  key: string,
  pts: Pt[],
  ends: [string, string],
  style: SceneEdge["style"] = "use",
): SceneEdge {
  return {
    key,
    from: ends[0],
    rel: "mounts",
    to: ends[1],
    ids: ends,
    d: "",
    head: "",
    style,
    across: false,
    rest: true,
    pts,
    ends,
  };
}

function scene(parts: Partial<SceneParts>, edges: SceneEdge[] = []): Scene {
  return {
    icons: [],
    boxes: [],
    edges,
    hulls: [],
    extent: { x0: 0, y0: 0, x1: 400, y1: 400, lab: 0, cx: 200, cy: 200 },
    centres: {},
    tree: null,
    parts: {
      frames: [
        {
          key: "card:a",
          kind: "card",
          box: box(0, 0, 300, 300),
          label: "a",
          sub: "",
          status: null,
          parent: "",
          namespace: "a",
          role: "application",
          section: null,
        },
      ],
      headers: [],
      items: [],
      squares: [],
      chips: [],
      tiles: [],
      lines: [],
      alias: {},
      ...parts,
    },
  };
}

const A = item("A", box(20, 20, 100, 30));
const B = item("B", box(20, 80, 100, 30));

describe("scene checks", () => {
  it("passes a scene whose items sit apart inside their frame and whose edge joins them", () => {
    const e = edge(
      "A>B",
      [
        [120, 35],
        [140, 35],
        [140, 95],
        [120, 95],
      ],
      ["A", "B"],
    );
    expect(sceneProblems(scene({ items: [A, B] }, [e]))).toEqual([]);
  });

  it("finds an item outside its frame and two items on top of each other", () => {
    const out = item("C", box(280, 20, 60, 30));
    const over = item("D", box(30, 30, 40, 20));
    const problems = sceneProblems(scene({ items: [A, out, over] }));
    expect(problems).toContain("C is outside its frame card:a");
    expect(problems).toContain("A overlaps D");
  });

  it("finds a square outside its owner", () => {
    const problems = sceneProblems(
      scene({
        items: [A],
        squares: [
          {
            id: "Pod/a/p",
            owner: "A",
            box: box(118, 30, 10, 10),
            status: "nominal",
            title: "p",
          },
        ],
      }),
    );
    expect(problems).toContain("square Pod/a/p is outside A");
  });

  it("finds a diagonal edge, an edge off its end and an edge through an item", () => {
    const C = item("C", box(160, 40, 60, 40));
    const diagonal = edge(
      "d",
      [
        [120, 35],
        [140, 95],
        [120, 95],
      ],
      ["A", "B"],
    );
    const off = edge(
      "o",
      [
        [120, 35],
        [140, 35],
        [140, 100],
        [125, 100],
      ],
      ["A", "B"],
    );
    const through = edge(
      "t",
      [
        [120, 35],
        [190, 35],
        [190, 95],
        [120, 95],
      ],
      ["A", "B"],
    );
    const problems = sceneProblems(
      scene({ items: [A, B, C] }, [diagonal, off, through]),
    );
    expect(problems).toContain("edge d is not orthogonal");
    expect(problems).toContain("edge o ends off B");
    expect(problems).toContain("edge t crosses C");
  });

  it("allows one style through a shared end on one run, and nothing else", () => {
    const C = item("C", box(20, 140, 100, 30));
    const ab = edge(
      "ab",
      [
        [120, 35],
        [140, 35],
        [140, 95],
        [120, 95],
      ],
      ["A", "B"],
    );
    const ac = edge(
      "ac",
      [
        [120, 35],
        [140, 35],
        [140, 155],
        [120, 155],
      ],
      ["A", "C"],
    );
    expect(sceneProblems(scene({ items: [A, B, C] }, [ab, ac]))).toEqual([]);
    const other = edge(
      "x",
      [
        [120, 40],
        [140, 40],
        [140, 155],
        [120, 155],
      ],
      ["A", "C"],
      "access",
    );
    expect(sceneProblems(scene({ items: [A, B, C] }, [ab, other]))).toContain(
      "edges ab and x run on top of each other",
    );
  });

  it("checks path edges handed in, not rest: false edges, for runs on top of each other", () => {
    const C = item("C", box(20, 140, 100, 30));
    const ab = {
      ...edge(
        "ab",
        [
          [120, 35],
          [140, 35],
          [140, 95],
          [120, 95],
        ],
        ["A", "B"],
      ),
      rest: false,
    };
    const bc = edge(
      "bc",
      [
        [120, 90],
        [140, 90],
        [140, 155],
        [120, 155],
      ],
      ["B", "C"],
      "access",
    );
    expect(sceneProblems(scene({ items: [A, B, C] }, [ab, bc]))).toEqual([]);
    expect(sceneProblems(scene({ items: [A, B, C] }, [bc]), [ab])).toContain(
      "edges bc and ab run on top of each other",
    );
  });
});
