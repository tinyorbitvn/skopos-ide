import { describe, expect, it } from "vitest";
import { DEMO, demoGraph, gnode } from "../../test/graph";
import { neighborhood } from "./layout/neighborhood";
import { buildModel } from "./model";
import { edgeOnPath, lineOnPath, pathOf } from "./path";
import type { SceneEdge, SceneLine } from "./scene";

const model = () => {
  const { nodes, edges } = demoGraph();
  return buildModel(nodes, edges);
};

const edge = (over: Partial<SceneEdge>): SceneEdge => ({
  key: "e",
  from: "",
  rel: "mounts",
  to: "",
  ids: [],
  d: "",
  head: "",
  style: "use",
  across: false,
  rest: true,
  ...over,
});

describe("the path", () => {
  it("is the neighbourhood at depth 2, and nothing for an id that is not there", () => {
    const m = model();
    expect(pathOf(m, DEMO.podA)).toEqual(
      new Set(neighborhood(m, DEMO.podA, 2)),
    );
    expect(pathOf(m, "Pod/shop/gone")).toBeNull();
    expect(pathOf(m, null)).toBeNull();
  });

  it("holds an edge when one of the graph edges it stands for has both ends on it", () => {
    const path = new Set(["A", "B", "C"]);
    expect(
      edgeOnPath(edge({ from: "A", to: "B", ids: ["A", "B"] }), path),
    ).toBe(true);
    expect(
      edgeOnPath(edge({ from: "A", to: "X", ids: ["A", "X"] }), path),
    ).toBe(false);
    // A box's edge for its Pods: two of its ids on the path.
    expect(
      edgeOnPath(edge({ from: "Box", to: "X", ids: ["Box", "B", "C"] }), path),
    ).toBe(true);
    // Architecture: its members decide, not the drawn ends.
    expect(
      edgeOnPath(
        edge({
          from: "Owner",
          to: "C",
          ids: ["X", "C"],
          members: ["A>mounts>C"],
        }),
        path,
      ),
    ).toBe(true);
    expect(
      edgeOnPath(
        edge({ from: "A", to: "C", ids: ["A", "C"], members: ["X>mounts>C"] }),
        path,
      ),
    ).toBe(false);
  });

  it("holds a line when it reaches both namespaces and the line's Application", () => {
    const m = buildModel(
      [
        gnode("Pod/shop/a"),
        gnode("Pod/ingress-nginx/c"),
        gnode("Application/argocd/shop"),
      ],
      [],
    );
    const line = (over: Partial<SceneLine>): SceneLine => ({
      key: "l",
      kind: "servedBy",
      from: "card:shop",
      to: "card:ingress-nginx",
      pts: [],
      d: "",
      head: "",
      title: "",
      namespaces: ["shop", "ingress-nginx"],
      app: null,
      ...over,
    });
    expect(
      lineOnPath(line({}), new Set(["Pod/shop/a", "Pod/ingress-nginx/c"]), m),
    ).toBe(true);
    expect(lineOnPath(line({}), new Set(["Pod/shop/a"]), m)).toBe(false);
    const argo = line({
      kind: "argo",
      namespaces: ["argocd", "shop"],
      app: "Application/argocd/shop",
    });
    expect(
      lineOnPath(argo, new Set(["Pod/shop/a", "Application/argocd/shop"]), m),
    ).toBe(true);
    expect(lineOnPath(argo, new Set(["Pod/shop/a"]), m)).toBe(false);
  });
});
