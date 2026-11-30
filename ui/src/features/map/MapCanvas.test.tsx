import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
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
import { MapCanvas, type MapCanvasProps, resetMovedForTest } from "./MapCanvas";
import { buildModel } from "./model";
import type { LayoutName } from "./scene";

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
      "Resource map. Drag to pan, scroll to zoom, select a resource to see its connections.",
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
    expect(edges()).toContain(`${DEMO.service} selects ${DEMO.replicaSet}`);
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

  it("draws the Cluster-wide access box like a namespace box, with the c-role icon", () => {
    const { nodes, edges: links } = rbacGraph();
    const model = buildModel(nodes, links);
    const first = draw({ model });
    const box = screen.getByTestId("map-access");
    expect(box.getAttribute("class")?.split(" ")).toContain("boxAccess");
    expect(box.getAttribute("data-box")).toBe("access");
    expect(box.querySelector("svg")?.getAttribute("data-icon")).toBe("c-role");
    expect(box.textContent).toBe(
      "Cluster-wide accessClusterRoleBindings and ClusterRoles",
    );
    expect(
      screen
        .getAllByTestId("map-namespace")
        .map((el) => el.getAttribute("data-namespace")),
    ).toEqual(["edge", "jobs", "shop"]);
    first.unmount();
    draw({ model, layout: "layered", memoryKey: "c1|cluster|layered" });
    expect(screen.queryByTestId("map-access")).toBeNull();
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
    draw({ compact: true, page: "object", flow: "v", focusId: DEMO.podA });
    expect(screen.queryByTestId("map-zoom-in")).toBeNull();
    expect(screen.queryByTestId("map-fit")).toBeNull();
    expect(screen.queryByTestId("map-legend-toggle")).toBeNull();
    const canvas = screen.getByTestId("map-canvas");
    expect(canvas.getAttribute("aria-label")).toBe(
      "Resource map. Select a resource to see its connections.",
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
    const { props } = draw({ compact: true, page: "object", flow: "v" });
    const canvas = screen.getByTestId("map-canvas");
    const world = () =>
      canvas.querySelector("svg > g")?.getAttribute("transform");
    const before = node(DEMO.podA).getAttribute("transform");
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
    expect(node(DEMO.podA).getAttribute("transform")).toBe(before);
    expect(world()).toBe(view);
    fireEvent.click(node(DEMO.podA));
    expect(props.onSelect).toHaveBeenCalledWith(DEMO.podA);
  });

  it("shows the legend on demand", () => {
    draw();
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
      memoryKey: "c1|cluster|grouped|b",
    });
    fireEvent.click(screen.getByTestId("map-legend-toggle"));
    const line = screen.getByTestId("map-legend-bridge");
    expect(line.textContent).toBe("Through a hidden kind (hover for which)");
    expect(line.querySelector(".key-bridge")).not.toBeNull();
    // Grouped draws the bridged owns edges as branches in the owner's box.
    expect(edges()).toContain(`${DEMO.deployment} owns ${DEMO.podA}`);
  });
});

describe("the selection's halo", () => {
  const halos = () => screen.queryAllByTestId("map-halo");
  const num = (el: Element | null | undefined, name: string) =>
    Number(el?.getAttribute(name));

  it("rings a selected node outside its line and follows the selection", () => {
    const { rerender, props } = draw({ selected: DEMO.podB });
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
    const line = cssRules(css).find(
      (r) => r.selector === ".box.selected > rect",
    );
    expect(line?.decls).toContainEqual(["stroke-width", "2.5"]);
  });
});
