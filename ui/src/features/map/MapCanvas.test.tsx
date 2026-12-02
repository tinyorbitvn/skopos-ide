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
import {
  type ArchFixture,
  argoTwo,
  bigOwner,
  defaultCluster,
  IDS,
  manyNamespaces,
} from "./layout/architectureFixtures";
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
    expect(chip.getAttribute("aria-label")).toBe("Show 90 more");
    expect(screen.getByTestId("map-canvas").textContent).toContain("+90");
    fireEvent.click(chip);
    expect(squares()).toHaveLength(120);
    expect(screen.getByTestId("map-pod-fold").getAttribute("aria-label")).toBe(
      "Show fewer",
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

  it("offers the namespace actions on each header", async () => {
    const choose = vi.fn();
    drawArch(defaultCluster(), {
      namespaceMenu: {
        lists: { platform: [], application: ["shop"] },
        act: choose,
      },
    });
    const menu = (n: string) =>
      screen
        .getAllByTestId("map-namespace-menu")
        .find((b) => b.getAttribute("data-namespace") === n) as HTMLElement;
    expect(menu("shop").getAttribute("aria-label")).toBe("Namespace actions");
    fireEvent.keyDown(menu("shop"), { key: "Enter" });
    await screen.findByTestId("menu-item-treat-platform");
    expect(screen.getAllByRole("menuitem").map((i) => i.textContent)).toEqual([
      "Treat as platform",
      "Treat as application",
      "Use the default rule",
    ]);
    fireEvent.click(screen.getByTestId("menu-item-treat-platform"));
    expect(choose).toHaveBeenCalledWith("shop", "platform");
    // A namespace no list holds has no default rule to return to.
    fireEvent.keyDown(menu("ingress-nginx"), { key: "Enter" });
    await screen.findByTestId("menu-item-treat-application");
    expect(screen.queryByTestId("menu-item-default-rule")).toBeNull();
  });

  it("draws no namespace menu without its actions", () => {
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

  it("puts the namespace menu on a band's header and on each platform namespace's first label", () => {
    const f = defaultCluster();
    drawLanes(f, {
      namespaceMenu: {
        lists: { platform: [], application: [] },
        act: vi.fn(),
      },
    });
    expect(
      screen
        .getAllByTestId("map-namespace-menu")
        .map((b) => b.getAttribute("data-namespace")),
    ).toEqual(["shop", "ingress-nginx", "argocd"]);
  });
});
