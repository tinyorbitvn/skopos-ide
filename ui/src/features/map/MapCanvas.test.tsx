import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clickAt, doubleClickAt } from "../../test/clicks";
import { CSS_FILES, cssRules } from "../../test/css";
import {
  DEMO,
  demoGraph,
  drawnHiding,
  gedge,
  gnode,
  RBAC,
  rbacGraph,
} from "../../test/graph";
import { mockElementSize } from "../../test/size";
import { foldLabel, foldTitle } from "./ArchitectureParts";
import {
  type ArchFixture,
  argoTwo,
  bigOwner,
  defaultCluster,
  denseBand,
  IDS,
  manyNamespaces,
  rbacMissing,
} from "./layout/architectureFixtures";
import { groupedScene, routeGrouped } from "./layout/groupedEdges";
import { MapCanvas, type MapCanvasProps, resetMovedForTest } from "./MapCanvas";
import { buildModel } from "./model";
import type { LayoutName } from "./scene";

// Pass-through spies: how often Grouped is laid out, and whether its moved scene is nudged.
vi.mock("./layout/groupedEdges", async (importOriginal) => {
  const real = await importOriginal<typeof import("./layout/groupedEdges")>();
  return {
    ...real,
    routeGrouped: vi.fn(real.routeGrouped),
    groupedScene: vi.fn(real.groupedScene),
  };
});

function demoModel() {
  const { nodes, edges } = demoGraph();
  return buildModel(nodes, edges);
}

function draw(over: Partial<MapCanvasProps> = {}) {
  const model = over.model ?? demoModel();
  const props: MapCanvasProps = {
    model,
    ids: model.nodes.map((n) => n.id),
    layout: "grouped",
    page: "cluster",
    memoryKey: "c1|cluster|grouped",
    selected: null,
    onSelect: vi.fn(),
    ...over,
  };
  const view = render(<MapCanvas {...props} />);
  return { ...view, props };
}

const node = (id: string) =>
  screen
    .getAllByTestId("map-node")
    .find((el) => el.getAttribute("data-id") === id) as Element;

const edges = () =>
  screen
    .getAllByTestId("map-edge")
    .map(
      (el) =>
        `${el.getAttribute("data-from")} ${el.getAttribute("data-rel")} ${el.getAttribute("data-to")}`,
    );

const offPath = (el: Element) => el.getAttribute("data-off-path") === "true";

const zoom = () => screen.getByTestId("map-zoom-label").textContent;

beforeEach(() => {
  mockElementSize(1000, 600);
  resetMovedForTest();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("MapCanvas", () => {
  it("is one tab stop with the spec's label", () => {
    draw();
    const canvas = screen.getByTestId("map-canvas");
    expect(canvas.getAttribute("role")).toBe("application");
    expect(canvas.tabIndex).toBe(0);
    expect(canvas.getAttribute("aria-label")).toBe(
      "Resource map. Drag to pan, scroll to zoom, select a resource to see its connections. Double-click it or press Enter to open it in a new tab.",
    );
  });

  it("points canvasRef at the canvas element, and lets go of it when unmounted", () => {
    const canvasRef = { current: null as HTMLDivElement | null };
    const { unmount } = draw({ canvasRef });
    expect(canvasRef.current).toBe(screen.getByTestId("map-canvas"));
    unmount();
    expect(canvasRef.current).toBeNull();
  });

  it("draws every node with its test attributes, owners as boxes in Grouped", () => {
    draw();
    expect(screen.getAllByTestId("map-node")).toHaveLength(22);
    const pod = node(DEMO.podB);
    expect(pod.getAttribute("data-kind")).toBe("Pod");
    expect(pod.getAttribute("data-status")).toBe("critical");
    expect(pod.getAttribute("aria-selected")).toBe("false");
    expect(node(DEMO.deployment).querySelector("rect")).not.toBeNull();
    expect(
      screen
        .getAllByTestId("map-namespace")
        .map((el) => el.getAttribute("data-namespace")),
    ).toEqual(["edge", "jobs", "shop"]);
    // A Service that selects every Pod of an owner points at the owner's box.
    expect(edges()).toContain(`${DEMO.service} selects ${DEMO.deployment}`);
    expect(edges().some((e) => e.includes(" owns "))).toBe(false);
  });

  it.each<LayoutName>(["layered", "force"])(
    "draws owns as lines and namespaces as areas in %s",
    (layout) => {
      draw({
        layout,
        memoryKey: `c1|cluster|${layout}`,
        selected: DEMO.gateway,
      });
      expect(screen.getAllByTestId("map-node")).toHaveLength(22);
      expect(edges()).toContain(`${DEMO.deployment} owns ${DEMO.replicaSet}`);
      expect(edges()).toContain(`${DEMO.podA} mounts ${DEMO.configMap}`);
      expect(screen.getAllByTestId("map-namespace")).toHaveLength(3);
    },
  );

  it("draws edges between namespaces under Force only for the selection", () => {
    draw({ layout: "force", memoryKey: "c1|cluster|force" });
    expect(edges()).not.toContain(`${DEMO.gateway} routes ${DEMO.route}`);
    expect(edges()).toContain(`${DEMO.route} routes ${DEMO.service}`);
  });

  it("draws binds and grants as dotted access links in every layout", () => {
    const { nodes, edges: links } = rbacGraph();
    const model = buildModel(nodes, links);
    for (const layout of ["grouped", "layered", "force"] as const) {
      const view = draw({ model, layout, memoryKey: `c1|cluster|${layout}` });
      expect(edges(), layout).toEqual(
        expect.arrayContaining([
          `${RBAC.binding} binds ${DEMO.account}`,
          `${RBAC.binding} grants ${RBAC.role}`,
        ]),
      );
      const access = screen
        .getAllByTestId("map-edge")
        .filter((el) =>
          ["binds", "grants"].includes(el.getAttribute("data-rel") ?? ""),
        );
      for (const el of access) {
        expect(el.getAttribute("class")?.split(" "), layout).toContain(
          "access",
        );
      }
      view.unmount();
    }
  });

  it("puts the ClusterRoleBinding and its ClusterRole in the cluster row's Cluster-wide access group", () => {
    const { nodes, edges: links } = rbacGraph();
    const model = buildModel(nodes, links);
    draw({ model });
    const group = screen
      .getAllByTestId("map-section")
      .find((s) => s.getAttribute("data-section") === "access") as Element;
    expect(group.textContent).toBe("Cluster-wide access");
    const [gx, gy, gw, gh] = ["x", "y", "width", "height"].map((a) =>
      Number(group.querySelector(":scope > rect")?.getAttribute(a)),
    );
    for (const id of [RBAC.clusterBinding, RBAC.clusterRole]) {
      const [cx, cy] = ["cx", "cy"].map((a) =>
        Number(node(id).querySelector(":scope > circle")?.getAttribute(a)),
      );
      expect(cx > gx && cx < gx + gw && cy > gy && cy < gy + gh, id).toBe(true);
    }
    expect(screen.queryByTestId("map-access")).toBeNull();
    expect(document.querySelector("[data-box]")).toBeNull();
  });

  it("dims the nodes the search does not match", () => {
    draw({ search: "WEB-7D9-A" });
    expect(node(DEMO.podA).classList.contains("dim")).toBe(false);
    expect(node(DEMO.podB).classList.contains("dim")).toBe(true);
    expect(node(DEMO.deployment).classList.contains("dim")).toBe(true);
  });

  it("outlines the selection and announces it", () => {
    draw({ selected: DEMO.podB });
    expect(node(DEMO.podB).getAttribute("aria-selected")).toBe("true");
    expect(node(DEMO.podB).classList.contains("selected")).toBe(true);
    expect(screen.getByTestId("map-live").textContent).toBe(
      "Pod web-7d9-b, CrashLoopBackOff",
    );
  });

  it("selects a node on click", () => {
    const { props } = draw();
    fireEvent.click(node(DEMO.service));
    expect(props.onSelect).toHaveBeenCalledWith(DEMO.service);
  });

  it("moves the selection to the nearest node with the arrow keys", () => {
    const service = gnode("Service/a/s");
    const a = gnode("Pod/a/a");
    const b = gnode("Pod/a/b");
    const model = buildModel(
      [service, a, b],
      [gedge(service.id, "selects", a.id), gedge(service.id, "selects", b.id)],
    );
    const onSelect = vi.fn();
    const { rerender, props } = draw({
      model,
      ids: [service.id, a.id, b.id],
      layout: "layered",
      page: "object",
      memoryKey: "c1|object|layered",
      onSelect,
    });
    const canvas = screen.getByTestId("map-canvas");
    fireEvent.keyDown(canvas, { key: "ArrowRight" });
    expect(onSelect).toHaveBeenLastCalledWith(service.id);
    rerender(<MapCanvas {...props} selected={a.id} />);
    fireEvent.keyDown(canvas, { key: "ArrowDown" });
    expect(onSelect).toHaveBeenLastCalledWith(b.id);
    fireEvent.keyDown(canvas, { key: "ArrowLeft" });
    expect(onSelect).toHaveBeenLastCalledWith(service.id);
    onSelect.mockClear();
    fireEvent.keyDown(canvas, { key: "ArrowUp" });
    expect(onSelect).not.toHaveBeenCalled();
  });

  it("clears the selection with Esc", () => {
    const { props } = draw({ selected: DEMO.podA });
    fireEvent.keyDown(screen.getByTestId("map-canvas"), { key: "Escape" });
    expect(props.onSelect).toHaveBeenCalledWith(null);
  });

  it("zooms with the buttons and the keys, and 0 fits", () => {
    draw();
    const fitted = zoom();
    fireEvent.click(screen.getByTestId("map-zoom-in"));
    expect(zoom()).toBe(
      `${Math.round(Number.parseInt(fitted ?? "", 10) * 1.25)}%`,
    );
    fireEvent.keyDown(screen.getByTestId("map-canvas"), { key: "0" });
    expect(zoom()).toBe(fitted);
    fireEvent.keyDown(screen.getByTestId("map-canvas"), { key: "-" });
    expect(zoom()).not.toBe(fitted);
    fireEvent.click(screen.getByTestId("map-fit"));
    expect(zoom()).toBe(fitted);
    for (let i = 0; i < 20; i++) {
      fireEvent.keyDown(screen.getByTestId("map-canvas"), { key: "=" });
    }
    expect(zoom()).toBe("400%");
  });

  it("keeps a moved node in place after a new snapshot, until Reset layout", () => {
    const { rerender, props } = draw({
      layout: "layered",
      memoryKey: "c1|cluster|layered",
    });
    const before = node(DEMO.podA).getAttribute("transform");
    const world = screen.getByTestId("map-canvas").querySelector("svg > g");
    const k = Number(
      /scale\(([\d.]+)\)/.exec(world?.getAttribute("transform") ?? "")?.[1],
    );
    fireEvent.pointerDown(node(DEMO.podA), {
      button: 0,
      clientX: 10,
      clientY: 10,
    });
    fireEvent.pointerMove(window, { clientX: 110, clientY: 60 });
    fireEvent.pointerUp(window);
    const after = node(DEMO.podA).getAttribute("transform");
    expect(after).not.toBe(before);
    const [x0, y0] = (before ?? "").match(/-?[\d.]+/g)?.map(Number) ?? [];
    const [x1, y1] = (after ?? "").match(/-?[\d.]+/g)?.map(Number) ?? [];
    expect(x1 - x0).toBeCloseTo(100 / k, 3);
    expect(y1 - y0).toBeCloseTo(50 / k, 3);

    rerender(<MapCanvas {...props} model={demoModel()} />);
    expect(node(DEMO.podA).getAttribute("transform")).toBe(after);

    rerender(<MapCanvas {...props} model={demoModel()} resetSignal={1} />);
    expect(node(DEMO.podA).getAttribute("transform")).toBe(before);
  });

  it("draws a node drag once per frame, with the last point of the frame", () => {
    const frames: FrameRequestCallback[] = [];
    const raf = vi
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((cb) => frames.push(cb));
    try {
      draw({ layout: "layered", memoryKey: "c1|cluster|layered" });
      const before = node(DEMO.podA).getAttribute("transform");
      fireEvent.pointerDown(node(DEMO.podA), {
        button: 0,
        clientX: 10,
        clientY: 10,
      });
      fireEvent.pointerMove(window, { clientX: 40, clientY: 10 });
      fireEvent.pointerMove(window, { clientX: 70, clientY: 10 });
      fireEvent.pointerMove(window, { clientX: 110, clientY: 60 });
      expect(frames).toHaveLength(1);
      expect(node(DEMO.podA).getAttribute("transform")).toBe(before);
      act(() => frames[0](0));
      const moved = node(DEMO.podA).getAttribute("transform");
      expect(moved).not.toBe(before);
      fireEvent.pointerUp(window);
      expect(node(DEMO.podA).getAttribute("transform")).toBe(moved);
    } finally {
      raf.mockRestore();
    }
  });

  it("does not select a node at the end of a drag", () => {
    const { props } = draw();
    fireEvent.pointerDown(node(DEMO.podA), {
      button: 0,
      clientX: 10,
      clientY: 10,
    });
    fireEvent.pointerMove(window, { clientX: 60, clientY: 10 });
    fireEvent.pointerUp(window);
    fireEvent.click(node(DEMO.podA));
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it("fits afresh when the layout (memoryKey) changes after a pan or zoom", () => {
    const first = draw();
    fireEvent.click(screen.getByTestId("map-zoom-in"));
    fireEvent.click(screen.getByTestId("map-zoom-in"));
    const zoomed = zoom();
    first.rerender(
      <MapCanvas
        {...first.props}
        layout="layered"
        memoryKey="c1|cluster|layered"
      />,
    );
    const after = zoom();
    expect(after).not.toBe(zoomed);
    first.unmount();
    draw({ layout: "layered", memoryKey: "c1|cluster|layered" });
    expect(after).toBe(zoom());
  });

  it("does not refit the view while a node is dragged", () => {
    draw();
    const fitted = zoom();
    fireEvent.pointerDown(node(DEMO.podA), {
      button: 0,
      clientX: 10,
      clientY: 10,
    });
    fireEvent.pointerMove(window, { clientX: 810, clientY: 10 });
    expect(zoom()).toBe(fitted);
    fireEvent.pointerUp(window);
    expect(zoom()).toBe(fitted);
  });

  it("centres a node on demand at the same zoom", () => {
    const { rerender, props } = draw({
      layout: "layered",
      memoryKey: "c1|cluster|layered",
    });
    const world = () =>
      screen
        .getByTestId("map-canvas")
        .querySelector("svg > g")
        ?.getAttribute("transform") ?? "";
    const [, , k] =
      world()
        .match(/-?[\d.]+/g)
        ?.map(Number) ?? [];
    const [x, y] =
      node(DEMO.podA)
        .getAttribute("transform")
        ?.match(/-?[\d.]+/g)
        ?.map(Number) ?? [];
    rerender(<MapCanvas {...props} centre={{ id: DEMO.podA, n: 1 }} />);
    const [tx, ty, k2] =
      world()
        .match(/-?[\d.]+/g)
        ?.map(Number) ?? [];
    expect(k2).toBe(k);
    expect(tx + x * k).toBeCloseTo(500, 3);
    expect(ty + y * k).toBeCloseTo(300, 3);
  });

  it("compact: fits the width at most 100%, is as tall as the drawing, with no controls", () => {
    draw({ compact: true, page: "object", focusId: DEMO.podA });
    expect(screen.queryByTestId("map-zoom-in")).toBeNull();
    expect(screen.queryByTestId("map-fit")).toBeNull();
    expect(screen.queryByTestId("map-legend-toggle")).toBeNull();
    const canvas = screen.getByTestId("map-canvas");
    expect(canvas.getAttribute("aria-label")).toBe(
      "Resource map. Select a resource to see its connections. Double-click it or press Enter to open it in a new tab.",
    );
    const svg = canvas.querySelector("svg") as SVGSVGElement;
    const [tx, ty, k] =
      svg
        .querySelector("g")
        ?.getAttribute("transform")
        ?.match(/-?[\d.]+/g)
        ?.map(Number) ?? [];
    expect(k).toBeLessThanOrEqual(1);
    expect(tx).toBeGreaterThanOrEqual(24 - 1e-6);
    expect(ty).toBeDefined();
    expect(Number(svg.getAttribute("height"))).toBeGreaterThan(48);
  });

  it("compact: a click selects, but drags, the wheel and zoom keys do nothing", () => {
    const { props } = draw({ compact: true, page: "object" });
    const canvas = screen.getByTestId("map-canvas");
    const world = () =>
      canvas.querySelector("svg > g")?.getAttribute("transform");
    // Grouped draws a Pod as a square in its owner's box.
    const at = () =>
      `${node(DEMO.podA).getAttribute("x")} ${node(DEMO.podA).getAttribute("y")}`;
    const before = at();
    expect(before).toMatch(/^-?[\d.]+ -?[\d.]+$/);
    const view = world();
    fireEvent.pointerDown(node(DEMO.podA), {
      button: 0,
      clientX: 10,
      clientY: 10,
    });
    fireEvent.pointerMove(window, { clientX: 110, clientY: 60 });
    fireEvent.pointerUp(window);
    fireEvent.pointerDown(canvas, { button: 0, clientX: 10, clientY: 10 });
    fireEvent.pointerMove(window, { clientX: 110, clientY: 60 });
    fireEvent.pointerUp(window);
    fireEvent.wheel(canvas, { deltaY: -200 });
    fireEvent.keyDown(canvas, { key: "+" });
    expect(at()).toBe(before);
    expect(world()).toBe(view);
    fireEvent.click(node(DEMO.podA));
    expect(props.onSelect).toHaveBeenCalledWith(DEMO.podA);
  });

  it("shows the legend on demand", () => {
    draw({ layout: "layered", memoryKey: "c1|cluster|layered" });
    expect(screen.queryByTestId("map-legend")).toBeNull();
    const toggle = screen.getByTestId("map-legend-toggle");
    expect(toggle.getAttribute("aria-label")).toBe("Show or hide the legend");
    fireEvent.click(toggle);
    const legend = within(screen.getByTestId("map-legend"));
    expect(legend.getByText("Legend")).toBeTruthy();
    for (const text of [
      "Healthy",
      "Pending or degraded",
      "Failing",
      "Config or completed",
      "Box holds what it owns",
      "Outside the cluster (load balancers)",
      "Owns",
      "Routes traffic: LB, Gateway, Route, Ingress, Service",
      "Mounts or uses (config, classes, storage, TLS, autoscaling)",
      "Grants access: binding to ServiceAccount and role",
    ]) {
      expect(legend.getByText(text)).toBeTruthy();
    }
    const lines = [...screen.getByTestId("map-legend").querySelectorAll("li")];
    const access = lines.findIndex(
      (li) =>
        li.textContent === "Grants access: binding to ServiceAccount and role",
    );
    expect(lines[access - 1].textContent).toBe(
      "Mounts or uses (config, classes, storage, TLS, autoscaling)",
    );
    expect(lines[access].querySelector(".key-access")).not.toBeNull();
  });

  it("draws a bridge dashed, with a via mark and its hidden kinds on hover", () => {
    const model = drawnHiding(["ReplicaSet"]);
    draw({
      model,
      ids: model.nodes.map((n) => n.id),
      layout: "layered",
      memoryKey: "c1|cluster|layered",
    });
    const all = screen.getAllByTestId("map-edge");
    const bridge = all.find(
      (el) =>
        el.getAttribute("data-rel") === "owns" &&
        el.getAttribute("data-to") === DEMO.podA,
    ) as Element;
    expect(bridge.getAttribute("data-from")).toBe(DEMO.deployment);
    expect(bridge.getAttribute("data-via")).toBe("ReplicaSet");
    expect(bridge.getAttribute("class")?.split(" ")).toContain("bridge");
    expect(bridge.querySelector("title")?.textContent).toBe("via ReplicaSet");
    const k = Number(
      /scale\(([^)]+)\)/.exec(
        document.querySelector("svg g[transform]")?.getAttribute("transform") ??
          "",
      )?.[1],
    );
    const marks = screen.getAllByTestId("map-via-mark");
    const mark = marks.find(
      (el) =>
        el.getAttribute("data-from") === DEMO.deployment &&
        el.getAttribute("data-to") === DEMO.podA,
    ) as Element;
    expect(Number(mark.getAttribute("r"))).toBeCloseTo(Math.min(4 / k, 8));
    expect(Number(mark.getAttribute("stroke-width"))).toBeCloseTo(
      Math.min(1.5 / k, 3),
    );
    const real = all.find(
      (el) => el.getAttribute("data-rel") === "selects",
    ) as Element;
    expect(real.hasAttribute("data-via")).toBe(false);
    expect(
      marks.some(
        (el) =>
          el.getAttribute("data-from") === real.getAttribute("data-from") &&
          el.getAttribute("data-to") === real.getAttribute("data-to"),
      ),
    ).toBe(false);
  });

  it("keeps the via marks the same size on screen as the map zooms", () => {
    const model = drawnHiding(["ReplicaSet"]);
    draw({
      model,
      ids: model.nodes.map((n) => n.id),
      layout: "layered",
      memoryKey: "c1|cluster|layered",
    });
    const scale = () =>
      Number(
        /scale\(([^)]+)\)/.exec(
          document
            .querySelector("svg g[transform]")
            ?.getAttribute("transform") ?? "",
        )?.[1],
      );
    const before = scale();
    fireEvent.click(screen.getByTestId("map-zoom-out"));
    const k = scale();
    expect(k).toBeLessThan(before);
    const mark = screen.getAllByTestId("map-via-mark")[0];
    expect(Number(mark.getAttribute("r"))).toBeCloseTo(Math.min(4 / k, 8));
  });

  it("draws a selected bridge on top, still dashed", () => {
    const model = drawnHiding(["ReplicaSet"]);
    draw({
      model,
      ids: model.nodes.map((n) => n.id),
      layout: "layered",
      memoryKey: "c1|cluster|layered",
      selected: DEMO.podA,
    });
    expect(document.querySelectorAll(".hot .hotBridge").length).toBeGreaterThan(
      0,
    );
  });

  it("names bridges in the legend only while one is drawn", () => {
    const first = draw();
    fireEvent.click(screen.getByTestId("map-legend-toggle"));
    expect(screen.queryByTestId("map-legend-bridge")).toBeNull();
    first.unmount();
    const model = drawnHiding(["ReplicaSet"]);
    draw({
      model,
      ids: model.nodes.map((n) => n.id),
      layout: "layered",
      memoryKey: "c1|cluster|layered",
    });
    fireEvent.click(screen.getByTestId("map-legend-toggle"));
    const line = screen.getByTestId("map-legend-bridge");
    expect(line.textContent).toBe("Through a hidden kind (hover for which)");
    expect(line.querySelector(".key-bridge")).not.toBeNull();
    expect(edges()).toContain(`${DEMO.deployment} owns ${DEMO.podA}`);
  });
});

describe("the selection's halo", () => {
  const halos = () => screen.queryAllByTestId("map-halo");
  const num = (el: Element | null | undefined, name: string) =>
    Number(el?.getAttribute(name));

  it("rings a selected node outside its line and follows the selection", () => {
    const { rerender, props } = draw({
      layout: "layered",
      memoryKey: "c1|cluster|layered",
      selected: DEMO.podB,
    });
    expect(halos().map((h) => h.getAttribute("data-for"))).toEqual([DEMO.podB]);
    const halo = halos()[0];
    expect(halo.getAttribute("transform")).toBe(
      node(DEMO.podB).getAttribute("transform"),
    );
    const ring = node(DEMO.podB).querySelector("circle");
    // The ring's 4 px line ends 2 px out; the halo's 6 px line starts there.
    expect(num(halo.querySelector("circle"), "r")).toBe(num(ring, "r") + 5);
    rerender(<MapCanvas {...props} selected={DEMO.podA} />);
    expect(halos().map((h) => h.getAttribute("data-for"))).toEqual([DEMO.podA]);
    rerender(<MapCanvas {...props} selected={null} />);
    expect(halos()).toEqual([]);
  });

  it("frames a selected box outside its line", () => {
    draw({ selected: DEMO.deployment });
    const frame = node(DEMO.deployment).querySelector("rect");
    const halo = halos()[0].querySelector("rect");
    expect(halos()[0].getAttribute("data-for")).toBe(DEMO.deployment);
    // The box's 2.5 px line ends 1.25 px out; the halo's 6 px line starts there.
    expect([
      num(halo, "x"),
      num(halo, "y"),
      num(halo, "width"),
      num(halo, "height"),
    ]).toEqual([
      num(frame, "x") - 4.25,
      num(frame, "y") - 4.25,
      num(frame, "width") + 8.5,
      num(frame, "height") + 8.5,
    ]);
  });

  it("fades with its node when the search leaves the node out", () => {
    draw({ selected: DEMO.podB, search: "WEB-7D9-A" });
    expect(halos()[0].classList.contains("dim")).toBe(true);
  });

  it("plays again when the selected node is clicked again", () => {
    const { props } = draw({ selected: DEMO.service });
    const before = halos()[0];
    fireEvent.click(node(DEMO.service));
    expect(props.onSelect).toHaveBeenCalledWith(DEMO.service);
    expect(halos()).toHaveLength(1);
    expect(halos()[0]).not.toBe(before);
  });

  it("grows, blinks three times and stays, and holds still under reduced motion", () => {
    const css = CSS_FILES["/src/features/map/MapCanvas.module.css"] ?? "";
    const rules = cssRules(css).filter((r) => r.selector === ".halo");
    const animation = rules.map(
      (r) => r.decls.find(([p]) => p === "animation")?.[1] ?? "",
    );
    expect(animation.map((a) => a.replace(/\s+/g, " "))).toEqual([
      "halo-grow var(--dur-slow) var(--ease-out), halo-blink var(--dur-sheet) var(--ease-in-out) var(--dur-slow) 3",
      "none",
    ]);
    expect(css).toMatch(
      /@media \(prefers-reduced-motion: reduce\) \{\s*\.halo \{\s*animation: none;/,
    );
    const line = cssRules(css).find((r) =>
      r.selector
        .split(",")
        .map((s) => s.trim())
        .includes(".archItem.selected > rect"),
    );
    expect(line?.decls).toContainEqual(["stroke-width", "2.5"]);
  });
});

describe("the path", () => {
  const layered = {
    layout: "layered" as LayoutName,
    memoryKey: "c1|cluster|layered",
  };

  it("draws a hovered node's path and dims the rest, until the pointer leaves", () => {
    draw(layered);
    fireEvent.pointerOver(node(DEMO.podA));
    expect(offPath(node(DEMO.podA))).toBe(false);
    expect(offPath(node(DEMO.service))).toBe(false);
    expect(offPath(node(DEMO.jobPod))).toBe(true);
    // The search's dim class is not the path's.
    expect(node(DEMO.jobPod).classList.contains("dim")).toBe(false);
    const marks = screen
      .getAllByTestId("map-edge")
      .map((e) => e.getAttribute("data-path"));
    expect(marks).toContain("true");
    expect(marks).toContain("false");
    fireEvent.pointerLeave(screen.getByTestId("map-canvas"));
    expect(offPath(node(DEMO.jobPod))).toBe(false);
    expect(
      screen
        .getAllByTestId("map-edge")
        .some((e) => e.hasAttribute("data-path")),
    ).toBe(false);
  });

  it("keeps the selection's path, which a hover replaces while it lasts", () => {
    draw({ ...layered, selected: DEMO.jobPod });
    expect(offPath(node(DEMO.podA))).toBe(true);
    fireEvent.pointerOver(node(DEMO.podA));
    expect(offPath(node(DEMO.podA))).toBe(false);
    expect(offPath(node(DEMO.jobPod))).toBe(true);
    fireEvent.pointerLeave(screen.getByTestId("map-canvas"));
    expect(offPath(node(DEMO.podA))).toBe(true);
  });

  it("shows the path in Grouped and Force too", () => {
    for (const layout of ["grouped", "force"] as const) {
      const { unmount } = draw({
        layout,
        memoryKey: `c1|cluster|${layout}`,
        selected: DEMO.podA,
      });
      expect(offPath(node(DEMO.service))).toBe(false);
      expect(offPath(node(DEMO.jobPod))).toBe(true);
      unmount();
    }
  });

  it("the path clears when its object goes, and the selection's path returns when the pointer leaves", () => {
    const { rerender, props } = draw({ ...layered, selected: DEMO.jobPod });
    fireEvent.pointerOver(node(DEMO.podA));
    const { nodes, edges } = demoGraph();
    const without = buildModel(
      nodes.filter((n) => n.id !== DEMO.podA),
      edges.filter((e) => e.from !== DEMO.podA && e.to !== DEMO.podA),
    );
    rerender(
      <MapCanvas
        {...props}
        model={without}
        ids={without.nodes.map((n) => n.id)}
      />,
    );
    expect(offPath(node(DEMO.jobPod))).toBe(false);
    expect(offPath(node(DEMO.podB))).toBe(true);
    fireEvent.pointerLeave(screen.getByTestId("map-canvas"));
    expect(offPath(node(DEMO.jobPod))).toBe(false);
    expect(offPath(node(DEMO.podB))).toBe(true);
  });
});

describe("MapCanvas in Grouped", () => {
  function drawGrouped(f: ArchFixture, over: Partial<MapCanvasProps> = {}) {
    return draw({
      model: buildModel(f.nodes, f.edges),
      ids: f.nodes.map((n) => n.id),
      namespaces: f.namespaces,
      missing: f.missing,
      ...over,
    });
  }
  const world = () =>
    (
      screen
        .getByTestId("map-canvas")
        .querySelector("svg > g")
        ?.getAttribute("transform") ?? ""
    )
      .match(/-?[\d.]+/g)
      ?.map(Number) ?? [];
  const at = (key: string) =>
    document.querySelector(`[data-key="${key}"]`) as Element;
  /** A drawn shape's box: a rect's, or a circle's centre and radius. */
  const rectOf = (el: Element | null) =>
    ["x", "y", "width", "height"].map((a) => Number(el?.getAttribute(a)));
  const ringOf = (id: string) =>
    ["cx", "cy", "r"].map((a) =>
      Number(node(id).querySelector(":scope > circle")?.getAttribute(a)),
    );
  const ownRect = (el: Element) => el.querySelector(":scope > rect");
  const holds = (outer: Element | null, inner: Element | null) => {
    const [ox, oy, ow, oh] = rectOf(outer);
    const [ix, iy, iw, ih] = rectOf(inner);
    return ix >= ox && iy >= oy && ix + iw <= ox + ow && iy + ih <= oy + oh;
  };
  const drag = (el: Element, dx: number, dy: number) => {
    fireEvent.pointerDown(el, { button: 0, clientX: 100, clientY: 100 });
    fireEvent.pointerMove(window, { clientX: 100 + dx, clientY: 100 + dy });
    fireEvent.pointerUp(window);
  };
  const ARGO_FRAME = `argo:${IDS.app}`;

  it("draws the cluster row, namespace frames, the Argo CD frame, circles, owner rows and squares with their test ids", () => {
    drawGrouped(defaultCluster());
    expect(screen.getByTestId("map-strip")).toBeTruthy();
    const groups = screen.getAllByTestId("map-section");
    expect(groups.map((s) => s.getAttribute("data-section"))).toEqual([
      "entry",
      "storage",
      "access",
    ]);
    expect(groups.map((s) => s.textContent)).toEqual([
      "Entry",
      "Storage",
      "Cluster-wide access",
    ]);
    expect(
      screen
        .getAllByTestId("map-namespace")
        .map((s) => [
          s.getAttribute("data-namespace"),
          s.getAttribute("data-role"),
        ]),
    ).toEqual(
      expect.arrayContaining([
        ["shop", "application"],
        ["argocd", "platform"],
        ["ingress-nginx", "platform"],
      ]),
    );
    expect(screen.getByTestId("map-platform")).toBeTruthy();
    // The Application frames its namespace; the frame is not a node, its tab is.
    const argo = screen.getByTestId("map-argo-frame");
    expect(argo.getAttribute("data-apps")).toBe(IDS.app);
    expect(argo.hasAttribute("data-id")).toBe(false);
    expect(holds(ownRect(argo), ownRect(at("ns:shop")))).toBe(true);
    expect(node(IDS.app).getAttribute("data-kind")).toBe("Application");
    expect(node(IDS.app).textContent).toContain("shop");
    expect(holds(ownRect(argo), ownRect(node(IDS.app)))).toBe(true);
    // A namespace's header is its frame's corner tab, with the Argo CD badge.
    const head = at("head:shop");
    expect(head.textContent).toContain("shop");
    expect(head.textContent).toContain("Argo CD · shop");
    expect(holds(ownRect(at("ns:shop")), ownRect(head))).toBe(true);
    // A circle: its ring, the kind icon in it, and its name under it.
    const service = node(IDS.service);
    expect(service.getAttribute("data-kind")).toBe("Service");
    expect(service.getAttribute("data-status")).toBe("nominal");
    const [cx, cy, r] = ringOf(IDS.service);
    expect(r).toBe(22);
    expect(
      service.querySelector(":scope > circle")?.classList.contains("nominal"),
    ).toBe(true);
    const icon = service.querySelector("svg");
    expect(Number(icon?.getAttribute("x")) + 12).toBe(cx);
    expect(Number(icon?.getAttribute("y")) + 12).toBe(cy);
    const lines = [...service.querySelectorAll(":scope > text")];
    expect(lines.map((t) => t.textContent)).toEqual(["web"]);
    expect(Number(lines[0].getAttribute("y"))).toBeGreaterThan(cy + r);
    expect(service.querySelector("title")?.textContent).toBe(
      "Service web, Healthy",
    );
    // An owner box holds a row per ReplicaSet, which is a node of its own, and its Pods.
    const box = ownRect(node(IDS.web));
    const row = node(IDS.webRs);
    expect(row.getAttribute("data-kind")).toBe("ReplicaSet");
    expect(row.getAttribute("aria-selected")).toBe("false");
    expect(holds(box, ownRect(row))).toBe(true);
    expect(holds(box, node(IDS.podA))).toBe(true);
    expect(node(IDS.podB).getAttribute("data-status")).toBe("critical");
    expect(node(IDS.podA).getAttribute("data-kind")).toBe("Pod");
    // A StorageClass's PersistentVolumes are squares of their own kind.
    expect(node(IDS.pv0).tagName).toBe("rect");
    expect(node(IDS.pv0).getAttribute("data-kind")).toBe("PersistentVolume");
  });

  it("paints the Platform frame, then Argo CD frames, then the namespace frames they hold", () => {
    drawGrouped(defaultCluster());
    const under = (a: string, b: string) =>
      (at(a).compareDocumentPosition(at(b)) &
        Node.DOCUMENT_POSITION_FOLLOWING) !==
      0;
    expect(under("platform", ARGO_FRAME)).toBe(true);
    expect(under(ARGO_FRAME, "ns:shop")).toBe(true);
    expect(under("platform", "ns:argocd")).toBe(true);
    expect(under("strip:cluster", "group:entry")).toBe(true);
  });

  it("draws a cluster row group's note when its kinds are not visible", () => {
    drawGrouped(rbacMissing());
    const access = screen
      .getAllByTestId("map-section")
      .find((s) => s.getAttribute("data-section") === "access");
    expect(access?.textContent).toBe(
      "Cluster-wide accessNot visible to this account",
    );
  });

  it("frames several Applications of one namespace with a chip each", () => {
    drawGrouped(argoTwo());
    const argo = screen.getByTestId("map-argo-frame");
    const apps = (argo.getAttribute("data-apps") ?? "").split(" ");
    expect(apps).toHaveLength(2);
    expect(apps).toContain(IDS.app);
    for (const id of apps) {
      expect(node(id).getAttribute("data-kind")).toBe("Application");
      expect(node(id).classList.contains("look-chip")).toBe(true);
    }
  });

  it("selects a circle, an owner row, a square and the Argo CD tab on click, never a frame", () => {
    const { props } = drawGrouped(defaultCluster());
    for (const id of [IDS.service, IDS.webRs, IDS.podA, IDS.app]) {
      fireEvent.click(node(id));
      expect(props.onSelect).toHaveBeenLastCalledWith(id);
    }
    vi.mocked(props.onSelect).mockClear();
    fireEvent.click(ownRect(screen.getByTestId("map-argo-frame")) as Element);
    fireEvent.click(ownRect(at("ns:shop")) as Element);
    fireEvent.click(ownRect(at("head:shop")) as Element);
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it("marks a selected owner row alone, with its halo around the row", () => {
    drawGrouped(defaultCluster(), { selected: IDS.webRs });
    expect(node(IDS.webRs).getAttribute("aria-selected")).toBe("true");
    expect(node(IDS.webRs).classList.contains("selected")).toBe(true);
    expect(node(IDS.web).getAttribute("aria-selected")).toBe("false");
    const halos = screen.getAllByTestId("map-halo");
    expect(halos.map((h) => h.getAttribute("data-for"))).toEqual([IDS.webRs]);
    const [x, y, w, h] = rectOf(ownRect(node(IDS.webRs)));
    expect(rectOf(halos[0].querySelector("rect"))).toEqual([
      x - 4.25,
      y - 4.25,
      w + 8.5,
      h + 8.5,
    ]);
  });

  it("rings a selected circle with a round halo outside its line", () => {
    drawGrouped(defaultCluster(), { selected: IDS.service });
    const halo = screen.getByTestId("map-halo").querySelector("circle");
    const [cx, cy, r] = ringOf(IDS.service);
    expect(["cx", "cy", "r"].map((a) => Number(halo?.getAttribute(a)))).toEqual(
      [cx, cy, r + 4.25],
    );
  });

  it("moves an owner box with its rows and Pods by the drag's offset, and nothing else", () => {
    drawGrouped(defaultCluster());
    const k = world()[2];
    const box = rectOf(ownRect(node(IDS.web)));
    const row = rectOf(ownRect(node(IDS.webRs)));
    const pod = rectOf(node(IDS.podA));
    const service = ringOf(IDS.service);
    drag(node(IDS.web), 60, 30);
    const moved = (before: number[], after: number[]) => {
      expect(after[0]).toBeCloseTo(before[0] + 60 / k, 3);
      expect(after[1]).toBeCloseTo(before[1] + 30 / k, 3);
    };
    moved(box, rectOf(ownRect(node(IDS.web))));
    moved(row, rectOf(ownRect(node(IDS.webRs))));
    moved(pod, rectOf(node(IDS.podA)));
    expect(ringOf(IDS.service)).toEqual(service);
    // A Pod's square and a row move their box too, from where it is now.
    const now = rectOf(ownRect(node(IDS.web)));
    drag(node(IDS.podB), -20, 0);
    expect(rectOf(ownRect(node(IDS.web)))[0]).toBeCloseTo(now[0] - 20 / k, 3);
    drag(node(IDS.webRs), 0, 10);
    expect(rectOf(ownRect(node(IDS.web)))[1]).toBeCloseTo(now[1] + 10 / k, 3);
  });

  it("moves a namespace frame with what it holds by its header, and its Argo CD frame grows around it", () => {
    drawGrouped(defaultCluster());
    const k = world()[2];
    const frame = rectOf(ownRect(at("ns:shop")));
    const service = ringOf(IDS.service);
    const lb = ringOf(IDS.lb);
    drag(at("head:shop"), 80, 40);
    const now = rectOf(ownRect(at("ns:shop")));
    expect(now[0]).toBeCloseTo(frame[0] + 80 / k, 3);
    expect(now[1]).toBeCloseTo(frame[1] + 40 / k, 3);
    expect(ringOf(IDS.service)[0]).toBeCloseTo(service[0] + 80 / k, 3);
    expect(ringOf(IDS.lb)).toEqual(lb);
    expect(holds(ownRect(at(ARGO_FRAME)), ownRect(at("ns:shop")))).toBe(true);
  });

  it("moves a cluster row group and an Argo CD frame by their own frames", () => {
    drawGrouped(defaultCluster());
    const k = world()[2];
    const lb = ringOf(IDS.lb);
    drag(ownRect(at("group:entry")) as Element, 30, 0);
    expect(ringOf(IDS.lb)[0]).toBeCloseTo(lb[0] + 30 / k, 3);
    const tab = rectOf(ownRect(node(IDS.app)));
    const frame = rectOf(ownRect(at("ns:shop")));
    drag(node(IDS.app), 0, 50);
    expect(rectOf(ownRect(node(IDS.app)))[1]).toBeCloseTo(tab[1] + 50 / k, 3);
    expect(rectOf(ownRect(at("ns:shop")))[1]).toBeCloseTo(frame[1] + 50 / k, 3);
  });

  it("pans from the cluster strip, the Platform frame and empty space", () => {
    drawGrouped(defaultCluster());
    const web = rectOf(ownRect(node(IDS.web)));
    const lb = ringOf(IDS.lb);
    for (const el of [
      ownRect(screen.getByTestId("map-strip")) as Element,
      ownRect(screen.getByTestId("map-platform")) as Element,
      screen.getByTestId("map-canvas"),
    ]) {
      const [tx, ty] = world();
      drag(el, 40, 20);
      expect(world()[0]).toBeCloseTo(tx + 40, 3);
      expect(world()[1]).toBeCloseTo(ty + 20, 3);
    }
    expect(rectOf(ownRect(node(IDS.web)))).toEqual(web);
    expect(ringOf(IDS.lb)).toEqual(lb);
  });

  it("keeps a moved unit after a new snapshot, until Reset layout", () => {
    const f = defaultCluster();
    const { rerender, props } = drawGrouped(f);
    const before = rectOf(ownRect(node(IDS.web)));
    drag(node(IDS.web), 60, 30);
    const after = rectOf(ownRect(node(IDS.web)));
    expect(after).not.toEqual(before);
    rerender(<MapCanvas {...props} model={buildModel(f.nodes, f.edges)} />);
    expect(rectOf(ownRect(node(IDS.web)))).toEqual(after);
    rerender(
      <MapCanvas
        {...props}
        model={buildModel(f.nodes, f.edges)}
        resetSignal={1}
      />,
    );
    expect(rectOf(ownRect(node(IDS.web)))).toEqual(before);
  });

  it("does not select what a drag moved, and the drawer never drags", () => {
    const first = drawGrouped(defaultCluster());
    drag(node(IDS.web), 60, 30);
    fireEvent.click(node(IDS.web));
    expect(first.props.onSelect).not.toHaveBeenCalled();
    first.unmount();
    const { props } = drawGrouped(defaultCluster(), { compact: true });
    const box = rectOf(ownRect(node(IDS.web)));
    const view = world();
    drag(node(IDS.web), 60, 30);
    drag(screen.getByTestId("map-canvas"), 60, 30);
    expect(rectOf(ownRect(node(IDS.web)))).toEqual(box);
    expect(world()).toEqual(view);
    fireEvent.click(node(IDS.web));
    expect(props.onSelect).toHaveBeenCalledWith(IDS.web);
  });

  /** Drag frames run when the test says, as `requestAnimationFrame` would run them. */
  function heldFrames() {
    const frames: FrameRequestCallback[] = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) =>
      frames.push(cb),
    );
    return {
      move(x: number, y: number) {
        fireEvent.pointerMove(window, { clientX: x, clientY: y });
        act(() => frames.shift()?.(0));
      },
    };
  }

  it("lays the scene out and routes it once, not on each frame of a drag", () => {
    const route = vi.mocked(routeGrouped);
    const frames = heldFrames();
    drawGrouped(defaultCluster());
    const calls = route.mock.calls.length;
    const box = rectOf(ownRect(node(IDS.web)));
    fireEvent.pointerDown(node(IDS.web), {
      button: 0,
      clientX: 100,
      clientY: 100,
    });
    for (const x of [120, 140, 160]) {
      frames.move(x, 100);
      expect(rectOf(ownRect(node(IDS.web)))[0]).toBeGreaterThan(box[0]);
    }
    fireEvent.pointerUp(window);
    fireEvent.click(node(IDS.service));
    expect(route.mock.calls.length).toBe(calls);
  });

  it("reaches each owner row with the arrow keys, and leaves a row from its own centre", () => {
    const f = defaultCluster();
    const view = drawGrouped(f);
    const onSelect = vi.mocked(view.props.onSelect);
    const canvas = screen.getByTestId("map-canvas");
    const reached = new Set<string>();
    for (const n of f.nodes) {
      view.rerender(<MapCanvas {...view.props} selected={n.id} />);
      for (const key of ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"]) {
        onSelect.mockClear();
        fireEvent.keyDown(canvas, { key });
        const to = onSelect.mock.lastCall?.[0];
        if (typeof to === "string") reached.add(to);
      }
    }
    expect(reached).toContain(IDS.webRs);
    expect(reached).toContain(IDS.ctrlRs);
    // From the row, up is its owner's header, not a step off the box's centre.
    view.rerender(<MapCanvas {...view.props} selected={IDS.webRs} />);
    onSelect.mockClear();
    fireEvent.keyDown(canvas, { key: "ArrowUp" });
    expect(onSelect).toHaveBeenLastCalledWith(IDS.web);
  });

  it("routes again when what may fold or a status changes, not on a selection, a search or the same graph again", () => {
    const route = vi.mocked(routeGrouped);
    const f = defaultCluster();
    const view = drawGrouped(f);
    const again = (over: Partial<MapCanvasProps>) =>
      view.rerender(<MapCanvas {...view.props} {...over} />);
    const fresh = (nodes = f.nodes) => ({
      model: buildModel(nodes, f.edges),
      ids: nodes.map((n) => n.id),
    });
    const start = route.mock.calls.length;
    again({ selected: IDS.service });
    again({ selected: IDS.web });
    again({ selected: IDS.web, search: "config" });
    again({ selected: IDS.web, search: "web-con" });
    again({ ...fresh(), selected: IDS.web, search: "web-con" });
    again({ ...fresh(), selected: null });
    expect(route.mock.calls.length).toBe(start);
    // A selected Pod and a Pod the search finds never fold.
    again({ ...fresh(), selected: IDS.podA });
    expect(route.mock.calls.length).toBe(start + 1);
    again({ ...fresh(), selected: IDS.podA, search: "web-7d9-b" });
    expect(route.mock.calls.length).toBe(start + 2);
    const sick = f.nodes.map((n) =>
      n.id === IDS.db ? { ...n, status: "critical" as const } : n,
    );
    again({ ...fresh(sick), selected: IDS.podA, search: "web-7d9-b" });
    expect(route.mock.calls.length).toBe(start + 3);
    // A new status text under the same status is drawn too.
    const counted = sick.map((n) =>
      n.id === IDS.web ? { ...n, statusText: "3 of 4 available" } : n,
    );
    again({ ...fresh(counted), selected: IDS.podA, search: "web-7d9-b" });
    expect(route.mock.calls.length).toBe(start + 4);
    expect(document.body.textContent).toContain("3 of 4 available");
  });

  it("leaves the nudge out while a drag moves a scene of more than 200 rest edges, and nudges on pointer up", () => {
    const scene = vi.mocked(groupedScene);
    const frames = heldFrames();
    const nudges = (from: number) =>
      scene.mock.calls.slice(from).map((c) => c[3]);
    const owner = "Deployment/shop/app-00";
    const run = (n: number) => {
      const view = drawGrouped(denseBand(n));
      const start = scene.mock.calls.length;
      fireEvent.pointerDown(node(owner), {
        button: 0,
        clientX: 100,
        clientY: 100,
      });
      frames.move(140, 100);
      frames.move(160, 120);
      const during = nudges(start);
      const mid = scene.mock.calls.length;
      fireEvent.pointerUp(window);
      const after = nudges(mid);
      view.unmount();
      return { during, after };
    };
    // 51 owners hold 204 rest edges; 50 hold 200.
    const big = run(51);
    expect(big.during.length).toBeGreaterThan(0);
    expect(big.during.every((n) => n === false)).toBe(true);
    expect(big.after.at(-1)).toBe(true);
    const small = run(50);
    expect(small.during.length).toBeGreaterThan(0);
    expect([...small.during, ...small.after].every((n) => n === true)).toBe(
      true,
    );
  });

  it("starts at the top, fitted to the width, in the drawer too, and 0 fits again", () => {
    const first = drawGrouped(defaultCluster(), { flow: "v" });
    const [, ty, k] = world();
    expect(k).toBeLessThanOrEqual(1);
    // The cluster row's top (y = 0) sits FIT_PAD below the canvas's top.
    expect(ty).toBeCloseTo(24, 3);
    fireEvent.click(screen.getByTestId("map-zoom-in"));
    fireEvent.keyDown(screen.getByTestId("map-canvas"), { key: "0" });
    expect(world()[1]).toBeCloseTo(24, 3);
    expect(world()[2]).toBe(k);
    first.unmount();
    drawGrouped(defaultCluster(), { compact: true });
    expect(world()[1]).toBeCloseTo(24, 3);
    expect(world()[2]).toBe(k);
  });

  it("names the cluster row in the legend", () => {
    const first = drawGrouped(defaultCluster());
    fireEvent.click(screen.getByTestId("map-legend-toggle"));
    const legend = within(screen.getByTestId("map-legend"));
    const line = legend.getByText(
      "Cluster row: load balancers, classes, storage, cluster-wide access",
    );
    expect(line.querySelector(".key-cluster")).not.toBeNull();
    expect(
      legend.queryByText("Outside the cluster (load balancers)"),
    ).toBeNull();
    expect(legend.getByText("Box holds what it owns")).toBeTruthy();
    first.unmount();
    draw({ layout: "layered", memoryKey: "c1|cluster|layered" });
    fireEvent.click(screen.getByTestId("map-legend-toggle"));
    expect(
      within(screen.getByTestId("map-legend")).queryByText(
        "Cluster row: load balancers, classes, storage, cluster-wide access",
      ),
    ).toBeNull();
  });

  it("folds a big row's Pods into a chip that opens and closes, in the drawer too", () => {
    for (const compact of [false, true]) {
      const view = drawGrouped(bigOwner(120, 3), { compact });
      const squares = () =>
        screen
          .getAllByTestId("map-node")
          .filter((el) => el.getAttribute("data-kind") === "Pod");
      const folded = squares().length;
      expect(folded).toBeLessThan(120);
      const chip = screen.getByTestId("map-pod-fold");
      expect(chip.getAttribute("data-owner")).toBe("ReplicaSet/load/api-6c");
      expect(chip.getAttribute("aria-label")).toBe(
        `Show ${120 - folded} more Pods`,
      );
      expect(chip.getAttribute("title")).toBe(
        `${120 - folded} Pods not drawn. Click to show them.`,
      );
      fireEvent.click(chip);
      expect(squares()).toHaveLength(120);
      fireEvent.click(screen.getByTestId("map-pod-fold"));
      expect(squares()).toHaveLength(folded);
      view.unmount();
    }
  });
});

describe("MapCanvas in Architecture", () => {
  function drawArch(f: ArchFixture, over: Partial<MapCanvasProps> = {}) {
    return draw({
      model: buildModel(f.nodes, f.edges),
      ids: f.nodes.map((n) => n.id),
      layout: "architecture",
      memoryKey: "c1|cluster|architecture",
      namespaces: f.namespaces,
      missing: f.missing,
      ...over,
    });
  }
  const world = () =>
    (
      screen
        .getByTestId("map-canvas")
        .querySelector("svg > g")
        ?.getAttribute("transform") ?? ""
    )
      .match(/-?[\d.]+/g)
      ?.map(Number) ?? [];
  const centreOf = (el: Element) => {
    const [x, y, w, h] = ["x", "y", "width", "height"].map((a) =>
      Number(el.getAttribute(a) ?? el.querySelector("rect")?.getAttribute(a)),
    );
    return [x + w / 2, y + h / 2];
  };

  it("draws the strip, cards, sections, platform box, items and squares with their test ids", () => {
    drawArch(defaultCluster());
    expect(screen.getByTestId("map-strip")).toBeTruthy();
    expect(
      screen.getAllByTestId("map-tile").map((t) => t.getAttribute("data-tile")),
    ).toEqual([
      "lb",
      "classes",
      "storage",
      "autoscaling",
      "policies",
      "access",
    ]);
    expect(
      screen
        .getAllByTestId("map-tile-row")
        .map((r) => r.getAttribute("data-id")),
    ).toEqual(
      expect.arrayContaining([
        IDS.ingressClass,
        IDS.storageClass,
        IDS.hpa,
        IDS.clusterBinding,
      ]),
    );
    const cards = screen.getAllByTestId("map-namespace");
    expect(
      cards.map((c) => [
        c.getAttribute("data-namespace"),
        c.getAttribute("data-role"),
      ]),
    ).toEqual(
      expect.arrayContaining([
        ["shop", "application"],
        ["argocd", "platform"],
        ["ingress-nginx", "platform"],
      ]),
    );
    expect(
      screen
        .getAllByTestId("map-section")
        .filter((s) => s.getAttribute("data-namespace") === "shop")
        .map((s) => s.getAttribute("data-section")),
    ).toEqual(["entry", "workloads", "config", "storage"]);
    expect(screen.getByTestId("map-platform")).toBeTruthy();
    expect(node(IDS.web).getAttribute("data-kind")).toBe("Deployment");
    expect(node(IDS.podB).getAttribute("data-kind")).toBe("Pod");
    expect(node(IDS.podB).getAttribute("data-status")).toBe("critical");
    // A load balancer's tile is its node.
    expect(
      screen
        .getAllByTestId("map-tile")
        .find((t) => t.getAttribute("data-tile") === "lb")
        ?.getAttribute("data-id"),
    ).toBe(IDS.lb);
    // A ReplicaSet is drawn by its Deployment.
    expect(
      screen
        .getAllByTestId("map-node")
        .some((el) => el.getAttribute("data-id") === IDS.webRs),
    ).toBe(false);
    const rest = screen
      .getAllByTestId("map-edge")
      .map((e) => [e.getAttribute("data-from"), e.getAttribute("data-rest")]);
    expect(rest).toEqual([[IDS.lb, "true"]]);
    expect(
      screen
        .getAllByTestId("map-line")
        .map((l) => [l.getAttribute("data-line"), l.getAttribute("data-to")]),
    ).toEqual([
      ["served-by", "card:ingress-nginx"],
      ["argo", "card:shop"],
    ]);
  });

  it("draws an Argo CD line per Application and card", () => {
    drawArch(argoTwo());
    expect(
      screen
        .getAllByTestId("map-line")
        .filter((l) => l.getAttribute("data-line") === "argo")
        .map((l) => l.getAttribute("data-to")),
    ).toEqual(expect.arrayContaining(["card:shop", "card:shop-canary"]));
  });

  it("folds a big owner's Pods into a chip that opens and closes", () => {
    drawArch(bigOwner(120, 3));
    const squares = () =>
      screen
        .getAllByTestId("map-node")
        .filter((el) => el.getAttribute("data-kind") === "Pod");
    expect(squares()).toHaveLength(30);
    const chip = screen.getByTestId("map-pod-fold");
    expect(chip.getAttribute("data-owner")).toBe("Deployment/load/api");
    expect(chip.getAttribute("data-count")).toBe("90");
    expect(chip.getAttribute("aria-label")).toBe("Show 90 more Pods");
    expect(chip.getAttribute("title")).toBe(
      "90 Pods not drawn. Click to show them.",
    );
    expect(screen.getByTestId("map-canvas").textContent).toContain("+90");
    fireEvent.click(chip);
    expect(squares()).toHaveLength(120);
    expect(screen.getByTestId("map-pod-fold").getAttribute("aria-label")).toBe(
      "Show fewer Pods",
    );
    expect(screen.getByTestId("map-canvas").textContent).toContain("Less");
    fireEvent.click(screen.getByTestId("map-pod-fold"));
    expect(squares()).toHaveLength(30);
  });

  it("opens a tile past its first five rows", () => {
    const nodes = Array.from({ length: 8 }, (_, i) =>
      gnode(`IngressClass//class-${i + 1}`),
    );
    draw({
      model: buildModel(nodes, []),
      ids: nodes.map((n) => n.id),
      layout: "architecture",
      memoryKey: "c1|cluster|architecture",
    });
    expect(screen.getAllByTestId("map-tile-row")).toHaveLength(5);
    const more = screen.getByTestId("map-tile-more");
    expect(more.getAttribute("data-tile")).toBe("classes");
    expect(more.getAttribute("aria-label")).toBe("Show 3 more");
    expect(screen.getByTestId("map-canvas").textContent).toContain("+3 more");
    fireEvent.click(more);
    expect(screen.getAllByTestId("map-tile-row")).toHaveLength(8);
    expect(screen.getByTestId("map-tile-more").getAttribute("aria-label")).toBe(
      "Show fewer",
    );
  });

  it("selects a tile row, a square and an item on click", () => {
    const { props } = drawArch(defaultCluster());
    const row = screen
      .getAllByTestId("map-tile-row")
      .find((r) => r.getAttribute("data-id") === IDS.ingressClass) as Element;
    fireEvent.click(row);
    expect(props.onSelect).toHaveBeenLastCalledWith(IDS.ingressClass);
    fireEvent.click(node(IDS.podA));
    expect(props.onSelect).toHaveBeenLastCalledWith(IDS.podA);
    fireEvent.click(node(IDS.config));
    expect(props.onSelect).toHaveBeenLastCalledWith(IDS.config);
  });

  it("pans from anywhere and never moves a node", () => {
    drawArch(defaultCluster());
    const before = node(IDS.web).querySelector("rect")?.getAttribute("x");
    const [tx] = world();
    fireEvent.pointerDown(node(IDS.web), {
      button: 0,
      clientX: 100,
      clientY: 100,
    });
    fireEvent.pointerMove(window, { clientX: 160, clientY: 130 });
    // `pointerup` draws the last frame of the drag.
    fireEvent.pointerUp(window);
    expect(node(IDS.web).querySelector("rect")?.getAttribute("x")).toBe(before);
    expect(world()[0]).not.toBe(tx);
  });

  it("starts at the top, fitted to the width, and 0 fits again", () => {
    drawArch(defaultCluster());
    const [, ty, k] = world();
    expect(k).toBeLessThanOrEqual(1);
    // The strip's top (y = 0) sits FIT_PAD below the canvas's top.
    expect(ty).toBeCloseTo(24, 3);
    fireEvent.click(screen.getByTestId("map-zoom-in"));
    fireEvent.keyDown(screen.getByTestId("map-canvas"), { key: "0" });
    expect(world()[1]).toBeCloseTo(24, 3);
  });

  it("selecting a folded Pod unfolds it, and an aliased ReplicaSet centres on its Deployment", () => {
    const { rerender, props } = drawArch(bigOwner(120, 3));
    const folded = "Pod/load/api-6c-100";
    expect(
      screen
        .getAllByTestId("map-node")
        .some((el) => el.getAttribute("data-id") === folded),
    ).toBe(false);
    rerender(
      <MapCanvas {...props} selected={folded} centre={{ id: folded, n: 1 }} />,
    );
    expect(node(folded).getAttribute("aria-selected")).toBe("true");
    let [tx, ty, k] = world();
    let [cx, cy] = centreOf(node(folded));
    expect(tx + cx * k).toBeCloseTo(500, 3);
    expect(ty + cy * k).toBeCloseTo(300, 3);
    rerender(
      <MapCanvas
        {...props}
        selected="ReplicaSet/load/api-6c"
        centre={{ id: "ReplicaSet/load/api-6c", n: 2 }}
      />,
    );
    expect(node("Deployment/load/api").getAttribute("aria-selected")).toBe(
      "true",
    );
    [tx, ty, k] = world();
    [cx, cy] = centreOf(node("Deployment/load/api"));
    expect(tx + cx * k).toBeCloseTo(500, 3);
    expect(ty + cy * k).toBeCloseTo(300, 3);
    expect(screen.getAllByTestId("map-halo")).toHaveLength(1);
  });

  it("names the Architecture lines in the legend and leaves out the outside box", () => {
    drawArch(defaultCluster());
    fireEvent.click(screen.getByTestId("map-legend-toggle"));
    const legend = within(screen.getByTestId("map-legend"));
    expect(
      legend.getByText("Entry served by a platform namespace"),
    ).toBeTruthy();
    expect(legend.getByText("Deployed by an Argo CD Application")).toBeTruthy();
    expect(
      legend.queryByText("Outside the cluster (load balancers)"),
    ).toBeNull();
  });

  it("draws the path's own edges while it shows, and marks the lines", () => {
    drawArch(defaultCluster());
    expect(screen.getAllByTestId("map-edge")).toHaveLength(1);
    fireEvent.pointerOver(node(IDS.podA));
    const drawn = screen.getAllByTestId("map-edge");
    expect(drawn.length).toBeGreaterThan(1);
    const pathOnly = drawn.filter(
      (e) => e.getAttribute("data-rest") === "false",
    );
    expect(pathOnly.length).toBeGreaterThan(0);
    expect(pathOnly.every((e) => e.getAttribute("data-path") === "true")).toBe(
      true,
    );
    expect(offPath(node(IDS.podA))).toBe(false);
    expect(offPath(node(IDS.web))).toBe(false);
    expect(offPath(node(IDS.db))).toBe(true);
    expect(
      screen
        .getAllByTestId("map-line")
        .every((l) => l.hasAttribute("data-path")),
    ).toBe(true);
    fireEvent.pointerLeave(screen.getByTestId("map-canvas"));
    expect(screen.getAllByTestId("map-edge")).toHaveLength(1);
    expect(
      screen
        .getAllByTestId("map-line")
        .some((l) => l.hasAttribute("data-path")),
    ).toBe(false);
  });

  it("has no namespace actions menu", () => {
    drawArch(defaultCluster());
    expect(screen.queryByTestId("map-namespace-menu")).toBeNull();
  });
});

describe("MapCanvas in Lanes", () => {
  function drawLanes(f: ArchFixture, over: Partial<MapCanvasProps> = {}) {
    return draw({
      model: buildModel(f.nodes, f.edges),
      ids: f.nodes.map((n) => n.id),
      layout: "lanes",
      memoryKey: "c1|cluster|lanes",
      namespaces: f.namespaces,
      missing: f.missing,
      ...over,
    });
  }
  const world = () =>
    (
      screen
        .getByTestId("map-canvas")
        .querySelector("svg > g")
        ?.getAttribute("transform") ?? ""
    )
      .match(/-?[\d.]+/g)
      ?.map(Number) ?? [];
  const nameX = (lane: string) =>
    Number(
      screen
        .getAllByTestId("map-lane-name")
        .find((n) => n.getAttribute("data-lane") === lane)
        ?.getAttribute("transform")
        ?.match(/-?[\d.]+/)?.[0],
    );

  it("draws the strip, the lanes, a band per namespace and the platform band with their test ids", () => {
    drawLanes(defaultCluster());
    expect(screen.getByTestId("map-strip")).toBeTruthy();
    expect(
      screen.getAllByTestId("map-lane").map((l) => l.getAttribute("data-lane")),
    ).toEqual(["entry", "workloads", "config"]);
    expect(
      screen
        .getAllByTestId("map-lane-name")
        .map((n) => [n.getAttribute("data-lane"), n.textContent]),
    ).toEqual([
      ["entry", "Entry"],
      ["workloads", "Workloads"],
      ["config", "Config and storage"],
    ]);
    expect(
      screen
        .getAllByTestId("map-namespace")
        .map((n) => [
          n.getAttribute("data-namespace"),
          n.getAttribute("data-role"),
        ]),
    ).toEqual([["shop", "application"]]);
    expect(screen.getByTestId("map-platform")).toBeTruthy();
    expect(screen.queryByTestId("map-section")).toBeNull();
    expect(node(IDS.web).getAttribute("data-kind")).toBe("Deployment");
    expect(node(IDS.podB).getAttribute("data-status")).toBe("critical");
    expect(node(IDS.ctrl).getAttribute("data-kind")).toBe("Deployment");
  });

  it("starts fitted to the height at the left, and 0 fits again", () => {
    drawLanes(manyNamespaces(24));
    const [tx, ty, k] = world();
    expect(k).toBeLessThanOrEqual(1);
    // The scene's left (x = 0) and top sit FIT_PAD in from the canvas's corner; 24 bands run off
    // to the right rather than shrink to the width.
    expect(tx).toBeCloseTo(24, 3);
    expect(ty).toBeCloseTo(24, 3);
    expect(k).toBeGreaterThan(0.5);
    fireEvent.click(screen.getByTestId("map-zoom-in"));
    fireEvent.keyDown(screen.getByTestId("map-canvas"), { key: "0" });
    expect(world()[0]).toBeCloseTo(24, 3);
  });

  it("keeps each lane name at the view's left edge while panning, inside its lane", () => {
    drawLanes(manyNamespaces(24));
    const rest = nameX("entry");
    expect(rest).toBe(4);
    // Pan 500 px to the left: the lane's own column leaves the view, its name stays at the edge.
    fireEvent.pointerDown(screen.getByTestId("map-canvas"), {
      button: 0,
      clientX: 600,
      clientY: 300,
    });
    fireEvent.pointerMove(window, { clientX: 100, clientY: 300 });
    fireEvent.pointerUp(window);
    const [tx, , k] = world();
    expect(nameX("entry")).toBeCloseTo((4 - tx) / k, 3);
    expect(
      screen
        .getAllByTestId("map-lane-name")
        .every((n) => n.getAttribute("data-x") === "4"),
    ).toBe(true);
    // Far past the scene's right end: the name stops inside its lane, 4 px short of its end.
    fireEvent.pointerDown(screen.getByTestId("map-canvas"), {
      button: 0,
      clientX: 100,
      clientY: 300,
    });
    fireEvent.pointerMove(window, { clientX: -40000, clientY: 300 });
    fireEvent.pointerUp(window);
    const lane = screen
      .getAllByTestId("map-lane")
      .find((l) => l.getAttribute("data-lane") === "entry")
      ?.querySelector("rect");
    const end =
      Number(lane?.getAttribute("x")) + Number(lane?.getAttribute("width"));
    expect(nameX("entry")).toBeCloseTo(end - 18 - 4, 3);
    // Back past the start: the name returns to its column.
    fireEvent.pointerDown(screen.getByTestId("map-canvas"), {
      button: 0,
      clientX: 100,
      clientY: 300,
    });
    fireEvent.pointerMove(window, { clientX: 60000, clientY: 300 });
    fireEvent.pointerUp(window);
    expect(nameX("entry")).toBe(4);
  });

  it("draws only the edges inside a band at rest, and the path's own edges while it shows", () => {
    drawLanes(defaultCluster());
    const rest = screen.getAllByTestId("map-edge");
    expect(rest.every((e) => e.getAttribute("data-rest") === "true")).toBe(
      true,
    );
    expect(rest.some((e) => e.getAttribute("data-from") === IDS.lb)).toBe(
      false,
    );
    fireEvent.pointerOver(node(IDS.ingress));
    const drawn = screen.getAllByTestId("map-edge");
    expect(
      drawn.some(
        (e) =>
          e.getAttribute("data-from") === IDS.lb &&
          e.getAttribute("data-path") === "true",
      ),
    ).toBe(true);
    fireEvent.pointerLeave(screen.getByTestId("map-canvas"));
    expect(screen.getAllByTestId("map-edge")).toHaveLength(rest.length);
    expect(screen.queryByTestId("map-line")).toBeNull();
  });

  it("draws every edge over the lane names, and the lane names over the items", () => {
    drawLanes(defaultCluster());
    fireEvent.pointerOver(node(IDS.ingress));
    const name = screen.getAllByTestId("map-lane-name")[0];
    const fromLb = screen
      .getAllByTestId("map-edge")
      .find((e) => e.getAttribute("data-from") === IDS.lb);
    if (!fromLb) throw new Error("no path edge from the load balancer");
    const follows = (a: Node, b: Node) =>
      (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    // Later in the SVG is drawn on top.
    expect(follows(name, fromLb)).toBe(true);
    expect(follows(name, screen.getAllByTestId("map-edge")[0])).toBe(true);
    expect(follows(node(IDS.web), name)).toBe(true);
  });

  it("pans from anywhere and never moves a node", () => {
    drawLanes(defaultCluster());
    const before = node(IDS.web).querySelector("rect")?.getAttribute("y");
    const [, ty] = world();
    fireEvent.pointerDown(node(IDS.web), {
      button: 0,
      clientX: 100,
      clientY: 100,
    });
    fireEvent.pointerMove(window, { clientX: 140, clientY: 160 });
    fireEvent.pointerUp(window);
    expect(node(IDS.web).querySelector("rect")?.getAttribute("y")).toBe(before);
    expect(world()[1]).not.toBe(ty);
  });

  it("leaves the outside box and Architecture's lines out of the legend", () => {
    drawLanes(defaultCluster());
    fireEvent.click(screen.getByTestId("map-legend-toggle"));
    const legend = within(screen.getByTestId("map-legend"));
    expect(
      legend.queryByText("Outside the cluster (load balancers)"),
    ).toBeNull();
    expect(
      legend.queryByText("Entry served by a platform namespace"),
    ).toBeNull();
    expect(legend.getByText("Box holds what it owns")).toBeTruthy();
  });
});

describe("fold chips", () => {
  const chip = (owner: string, hidden: number, open = false) => ({
    owner,
    box: { x: 0, y: 0, w: 34, h: 16 },
    hidden,
    open,
  });

  it("name the Pods or the Argo CD Applications they hide", () => {
    expect(foldLabel(chip("Deployment/shop/web", 1204))).toBe(
      "Show 1,204 more Pods",
    );
    expect(foldTitle(chip("Deployment/shop/web", 1204))).toBe(
      "1,204 Pods not drawn. Click to show them.",
    );
    expect(foldLabel(chip("pods:shop", 1))).toBe("Show 1 more Pod");
    expect(foldTitle(chip("pods:shop", 1))).toBe(
      "1 Pod not drawn. Click to show it.",
    );
    expect(foldLabel(chip("argo:Application/argocd/shop", 4))).toBe(
      "Show 4 more Applications",
    );
    expect(foldLabel(chip("argo:Application/argocd/shop", 4, true))).toBe(
      "Show fewer Applications",
    );
    expect(foldTitle(chip("ReplicaSet/shop/web-6c", 4, true))).toBe(
      "Show fewer Pods",
    );
  });
});

describe("opening a resource in a new tab", () => {
  const open = (over: Partial<MapCanvasProps> = {}) => {
    const onOpen = vi.fn();
    return { ...draw({ onOpen, ...over }), onOpen };
  };

  it.each<LayoutName>(["architecture", "grouped", "lanes", "layered", "force"])(
    "a double-click opens the resource in %s",
    (layout) => {
      const { props, onOpen } = open({
        layout,
        memoryKey: `c1|cluster|${layout}`,
      });
      clickAt(node(DEMO.service), { at: 1000 });
      // The first click selects at once.
      expect(props.onSelect).toHaveBeenCalledExactlyOnceWith(DEMO.service);
      expect(onOpen).not.toHaveBeenCalled();
      clickAt(node(DEMO.service), { at: 1200 });
      expect(onOpen).toHaveBeenCalledExactlyOnceWith(DEMO.service);
      expect(props.onSelect).toHaveBeenCalledTimes(1);
    },
  );

  it("opens it in the drawer's compact map too", () => {
    const { onOpen } = open({ compact: true, page: "object" });
    doubleClickAt(node(DEMO.podA));
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(DEMO.podA);
  });

  it("opens the resource of the first click when the map moved under the second", () => {
    const { props, onOpen } = open();
    doubleClickAt(node(DEMO.podA), () => node(DEMO.service));
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(DEMO.podA);
    expect(props.onSelect).toHaveBeenCalledExactlyOnceWith(DEMO.podA);
  });

  it("takes the second click wherever it lands, so what came under it does not act", () => {
    const { onOpen } = open();
    const acted = vi.fn();
    const button = document.createElement("button");
    button.addEventListener("click", acted);
    document.body.append(button);
    try {
      doubleClickAt(node(DEMO.podA), () => button);
      expect(onOpen).toHaveBeenCalledExactlyOnceWith(DEMO.podA);
      expect(acted).not.toHaveBeenCalled();
      // Only that one click.
      clickAt(button, { at: 1300 });
      expect(acted).toHaveBeenCalledTimes(1);
    } finally {
      button.remove();
    }
  });

  it("still opens a resource that went away between the two clicks", () => {
    const { rerender, props, onOpen } = open();
    clickAt(node(DEMO.podA), { at: 1000 });
    const { nodes, edges } = demoGraph();
    const model = buildModel(
      nodes.filter((n) => n.id !== DEMO.podA),
      edges.filter((e) => e.from !== DEMO.podA && e.to !== DEMO.podA),
    );
    const later = vi.fn();
    rerender(
      <MapCanvas
        {...props}
        model={model}
        ids={model.nodes.map((n) => n.id)}
        onOpen={later}
      />,
    );
    clickAt(screen.getByTestId("map-canvas"), { at: 1200 });
    // The callback of the first click: its model still has the resource.
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(DEMO.podA);
    expect(later).not.toHaveBeenCalled();
  });

  it("two slow clicks, or two apart, only select", () => {
    const { props, onOpen } = open();
    clickAt(node(DEMO.podA), { at: 1000 });
    clickAt(node(DEMO.podA), { at: 1501 });
    expect(props.onSelect).toHaveBeenCalledTimes(2);
    clickAt(node(DEMO.service), { at: 3000, x: 100 });
    clickAt(node(DEMO.podA), { at: 3100, x: 105 });
    expect(props.onSelect).toHaveBeenLastCalledWith(DEMO.podA);
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("a third quick click starts over", () => {
    const { props, onOpen } = open();
    doubleClickAt(node(DEMO.podA));
    clickAt(node(DEMO.podA), { at: 1300 });
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(props.onSelect).toHaveBeenCalledTimes(2);
  });

  it("a drag right after a click drags, even when it ends where it began", () => {
    const { onOpen } = open({
      layout: "layered",
      memoryKey: "c1|cluster|layered",
    });
    clickAt(node(DEMO.podA), { at: 1000 });
    const before = node(DEMO.podA).getAttribute("transform");
    const at = { button: 0, clientX: 100, clientY: 100 };
    fireEvent.pointerDown(node(DEMO.podA), at);
    fireEvent.pointerMove(window, { clientX: 160, clientY: 100 });
    fireEvent.pointerUp(window);
    expect(node(DEMO.podA).getAttribute("transform")).not.toBe(before);
    clickAt(node(DEMO.podA), { at: 1200 });
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("a double-click on a fold chip opens and closes it, as two clicks do", () => {
    const { nodes, edges } = bigOwner(120, 3);
    const { onOpen } = open({
      model: buildModel(nodes, edges),
      layout: "architecture",
      memoryKey: "c1|cluster|architecture",
    });
    const count = () => screen.getAllByTestId("map-node").length;
    const before = count();
    const chip = () => screen.getByTestId("map-pod-fold");
    clickAt(chip(), { at: 1000 });
    expect(count()).toBeGreaterThan(before);
    clickAt(chip(), { at: 1200 });
    expect(count()).toBe(before);
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("a double-click on a namespace or the background does nothing", () => {
    const { onOpen, props } = open({
      layout: "layered",
      memoryKey: "c1|cluster|layered",
    });
    doubleClickAt(screen.getAllByTestId("map-namespace")[0]);
    doubleClickAt(screen.getByTestId("map-canvas"));
    expect(onOpen).not.toHaveBeenCalled();
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it.each([false, true])(
    "Enter opens the selection (compact: %s)",
    (compact) => {
      const { onOpen } = open({ selected: DEMO.podA, compact });
      const canvas = screen.getByTestId("map-canvas");
      expect(fireEvent.keyDown(canvas, { key: "Enter" })).toBe(false);
      expect(onOpen).toHaveBeenCalledExactlyOnceWith(DEMO.podA);
      // Held down, or with a modifier, it opens no more tabs.
      fireEvent.keyDown(canvas, { key: "Enter", repeat: true });
      fireEvent.keyDown(canvas, { key: "Enter", ctrlKey: true });
      expect(onOpen).toHaveBeenCalledTimes(1);
    },
  );

  it("Enter with nothing selected does nothing", () => {
    const { onOpen } = open();
    fireEvent.keyDown(screen.getByTestId("map-canvas"), { key: "Enter" });
    expect(onOpen).not.toHaveBeenCalled();
  });
});
