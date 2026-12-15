import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { MemoryRouter, Outlet, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { toast } from "../../design";
import type { MapFormat } from "../../ipc/generated/MapFormat";
import { resetGraphForTest } from "../../stores/graph";
import { resetWindowLayoutForTest } from "../../stores/windowLayout";
import { doubleClickAt } from "../../test/clicks";
import {
  DEMO,
  demoSnapshot,
  type GraphBackend,
  gedge,
  gnode,
  graphBackend,
  servedResource,
  snapshotOf,
} from "../../test/graph";
import { flush } from "../../test/ipc";
import { exportButton, MAP_IMAGE, pickExport } from "../../test/mapExport";
import { mockElementSize } from "../../test/size";
import { focusedPath, tabPaths } from "../../test/tabs";
import { renderMapPng } from "./exportMap";
import { resetMovedForTest } from "./MapCanvas";
import { MapRoute } from "./MapRoute";
import { trailOf } from "./ObjectMapScreen";
import { objectMapPath } from "./paths";

vi.mock("./exportMap", () => ({ renderMapPng: vi.fn() }));

function Where() {
  const location = useLocation();
  return <p data-testid="where">{`${location.pathname}${location.search}`}</p>;
}

let g: GraphBackend;
let store: Record<string, unknown>;

async function show(
  path: string,
  saved: Record<string, unknown> = {},
  handlers: Parameters<typeof graphBackend>[0] = {},
) {
  store = { ...saved };
  g = graphBackend({
    ...handlers,
    ui_state_get: (a: { key: string }) => store[a.key] ?? null,
    ui_state_set: (a: { key: string; value: unknown }) => {
      store[a.key] = a.value;
      return null;
    },
    cluster_settings_get: () => ({
      icon: null,
      defaultNamespace: null,
      accessibleNamespaces: [],
      terminalCwd: null,
      nodeShellImage: null,
    }),
  });
  const context = {
    clusterId: "c1",
    resources: [servedResource("Deployment", "apps", "deployments")],
    resourcesLoading: false,
    resourcesError: null,
  };
  render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route element={<Outlet context={context} />}>
          <Route path="cluster/:id/map" element={<MapRoute />} />
        </Route>
      </Routes>
      <Where />
    </MemoryRouter>,
  );
  await act(flush);
}

const subscribed = () =>
  g.backend.callsTo("resource_graph_subscribe").map((a) => a.namespaces);

const radio = (testId: string) =>
  screen.getByTestId(testId).querySelector("input") as HTMLInputElement;

const where = () => screen.getByTestId("where").textContent;

const summary = () => screen.getByTestId("map-summary").textContent;

beforeEach(() => {
  mockElementSize(1000, 600);
  resetGraphForTest();
  resetMovedForTest();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("ObjectMapScreen", () => {
  it("subscribes with the focus's namespace and draws its neighbourhood with the focus selected", async () => {
    await show(objectMapPath("c1", DEMO.deployment));
    expect(subscribed()).toEqual([["shop"]]);
    expect(screen.getByTestId("map-loading")).toBeTruthy();
    await g.send(demoSnapshot());
    const page = screen.getByTestId("map-page");
    expect(page.getAttribute("data-focus")).toBe(DEMO.deployment);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("web");
    expect(page.querySelector("header")?.textContent).toContain("Deployment");
    expect(radio("map-depth-2").checked).toBe(true);
    expect(
      ["map-depth-1", "map-depth-2", "map-depth-all"].map(
        (id) => screen.getByTestId(id).textContent,
      ),
    ).toEqual(["1 hop", "2 hops", "All"]);
    expect(radio("map-layout-grouped").checked).toBe(true);
    expect(
      [...document.querySelectorAll('[data-testid^="map-layout-"]')].map(
        (o) => o.textContent,
      ),
    ).toEqual(["Architecture", "Grouped", "Lanes", "Layered"]);
    expect(screen.queryByTestId("map-layout-force")).toBeNull();
    expect(summary()).toBe("15 resources");
    expect(screen.getByTestId("map-reset").textContent).toBe("Reset layout");
    expect(screen.queryByTestId("map-search")).toBeNull();
    expect(screen.queryByTestId("map-ns-shop")).toBeNull();
    expect(screen.queryByTestId("map-back")).toBeNull();
    const focus = document.querySelector(
      `[data-testid="map-node"][data-id="${DEMO.deployment}"]`,
    );
    expect(focus?.getAttribute("aria-selected")).toBe("true");
    expect(screen.getByTestId("map-details").textContent).toContain(
      "Deployment in shop",
    );
    expect(screen.queryByTestId("map-details-focus")).toBeNull();
    // The StatefulSet in the same namespace is not part of the neighbourhood.
    expect(
      document.querySelector(`[data-id="${DEMO.statefulSet}"]`),
    ).toBeNull();
  });

  it("subscribes with every namespace for a load balancer", async () => {
    await show(objectMapPath("c1", DEMO.gatewayLb));
    expect(subscribed()).toEqual([null]);
    await g.send(demoSnapshot());
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe(
      "203.0.113.24",
    );
    expect(
      document.querySelector(
        `[data-testid="map-node"][data-id="${DEMO.route}"]`,
      ),
    ).toBeTruthy();
  });

  it("writes the depth to the query, and 1 hop draws less", async () => {
    await show(objectMapPath("c1", DEMO.deployment));
    await g.send(demoSnapshot());
    fireEvent.click(screen.getByTestId("map-depth-1"));
    expect(where()).toBe(
      "/cluster/c1/map?focus=Deployment%2Fshop%2Fweb&depth=1",
    );
    expect(radio("map-depth-1").checked).toBe(true);
    expect(summary()).toBe("9 resources");
    fireEvent.click(screen.getByTestId("map-depth-all"));
    expect(where()).toBe(
      "/cluster/c1/map?focus=Deployment%2Fshop%2Fweb&depth=all",
    );
    fireEvent.click(screen.getByTestId("map-depth-2"));
    expect(where()).toBe("/cluster/c1/map?focus=Deployment%2Fshop%2Fweb");
    expect(summary()).toBe("15 resources");
    // The depth is one subscription: the graph is cut, not read again.
    expect(subscribed()).toEqual([["shop"]]);
  });

  it("draws nothing over the cap, says how far it reaches and offers 1 hop", async () => {
    // The Service of the Deployment's Pod selects 1,600 other Pods: 2 hops out.
    const others = Array.from({ length: 1600 }, (_, i) =>
      gnode(`Pod/shop/other-${i}`),
    );
    const owner = gnode("Deployment/shop/web");
    const rs = gnode("ReplicaSet/shop/web-1");
    const pod = gnode("Pod/shop/web-1-a");
    const svc = gnode("Service/shop/wide");
    await show(objectMapPath("c1", owner.id));
    await g.send(
      snapshotOf(
        [owner, rs, pod, svc, ...others],
        [
          gedge(owner.id, "owns", rs.id),
          gedge(rs.id, "owns", pod.id),
          gedge(svc.id, "selects", pod.id),
          ...others.map((p) => gedge(svc.id, "selects", p.id)),
        ],
      ),
    );
    expect(screen.queryByTestId("map-canvas")).toBeNull();
    expect(screen.getByTestId("map-too-many").textContent).toBe(
      "Too many resources to draw1,604 resources within 2 hops of this Deployment. The map draws up to 1,500 at once.Show 1 hop",
    );
    fireEvent.click(screen.getByTestId("map-too-many-depth"));
    expect(where()).toBe(
      "/cluster/c1/map?focus=Deployment%2Fshop%2Fweb&depth=1",
    );
    expect(screen.getByTestId("map-canvas")).toBeTruthy();
    expect(summary()).toBe("4 resources");
  });

  it("offers the cluster map when 1 hop is over the cap too", async () => {
    const pods = Array.from({ length: 1600 }, (_, i) =>
      gnode(`Pod/shop/web-1-${i}`),
    );
    const owner = gnode("Deployment/shop/web");
    const rs = gnode("ReplicaSet/shop/web-1");
    await show(`${objectMapPath("c1", owner.id)}&depth=1`);
    await g.send(
      snapshotOf(
        [owner, rs, ...pods],
        [
          gedge(owner.id, "owns", rs.id),
          ...pods.map((p) => gedge(rs.id, "owns", p.id)),
        ],
      ),
    );
    expect(screen.getByTestId("map-too-many").textContent).toContain(
      "1,602 resources within 1 hop of this Deployment.",
    );
    expect(screen.queryByTestId("map-too-many-depth")).toBeNull();
    // Only the cluster map's filters draw less.
    fireEvent.click(screen.getByTestId("map-to-cluster"));
    expect(where()).toBe("/cluster/c1/map");
  });

  it("reads the depth from the query", async () => {
    await show(`${objectMapPath("c1", DEMO.deployment)}&depth=1`);
    await g.send(demoSnapshot());
    expect(radio("map-depth-1").checked).toBe(true);
    expect(summary()).toBe("9 resources");
  });

  it("keeps the layout under map.objectLayout", async () => {
    await show(objectMapPath("c1", DEMO.deployment), {
      "map.objectLayout": "layered",
    });
    await g.send(demoSnapshot());
    expect(radio("map-layout-layered").checked).toBe(true);
    fireEvent.click(screen.getByTestId("map-layout-grouped"));
    expect(radio("map-layout-grouped").checked).toBe(true);
    await waitFor(() => expect(store["map.objectLayout"]).toBe("grouped"));
  });

  it("draws the focus's neighbourhood in Architecture", async () => {
    await show(objectMapPath("c1", DEMO.deployment), {
      "map.objectLayout": "architecture",
    });
    await g.send(demoSnapshot());
    expect(radio("map-layout-architecture").checked).toBe(true);
    expect(
      screen
        .getAllByTestId("map-namespace")
        .map((c) => c.getAttribute("data-namespace")),
    ).toContain("shop");
    expect(
      screen
        .getAllByTestId("map-node")
        .some((n) => n.getAttribute("data-id") === DEMO.deployment),
    ).toBe(true);
  });

  it("draws the focus's neighbourhood in Lanes", async () => {
    await show(objectMapPath("c1", DEMO.deployment), {
      "map.objectLayout": "lanes",
    });
    await g.send(demoSnapshot());
    expect(radio("map-layout-lanes").checked).toBe(true);
    expect(
      screen.getAllByTestId("map-lane").map((l) => l.getAttribute("data-lane")),
    ).toEqual(["entry", "workloads", "config"]);
    expect(
      screen
        .getAllByTestId("map-namespace")
        .map((c) => c.getAttribute("data-namespace")),
    ).toContain("shop");
    expect(
      screen
        .getAllByTestId("map-node")
        .some((n) => n.getAttribute("data-id") === DEMO.deployment),
    ).toBe(true);
  });

  it("moves the focus from the details pane with a trail, and Back returns", async () => {
    await show(objectMapPath("c1", DEMO.deployment));
    await g.send(demoSnapshot());
    const owns = screen
      .getAllByTestId("map-connection")
      .find((row) => row.getAttribute("data-id") === DEMO.replicaSet);
    fireEvent.click(owns as HTMLElement);
    fireEvent.click(screen.getByTestId("map-details-focus"));
    expect(where()).toBe("/cluster/c1/map?focus=ReplicaSet%2Fshop%2Fweb-7d9");
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe(
      "web-7d9",
    );
    expect(screen.getByTestId("map-details").textContent).toContain(
      "ReplicaSet in shop",
    );
    expect(screen.getByTestId("map-back").textContent).toBe(
      "Back to Deployment web",
    );
    fireEvent.click(screen.getByTestId("map-back"));
    await act(flush);
    expect(where()).toBe("/cluster/c1/map?focus=Deployment%2Fshop%2Fweb");
    expect(screen.queryByTestId("map-back")).toBeNull();
    expect(subscribed()).toEqual([["shop"]]);
  });

  it("says when the focus no longer exists and goes back to the cluster map", async () => {
    await show(objectMapPath("c1", "Deployment/shop/gone"));
    await g.send(demoSnapshot());
    expect(screen.getByTestId("map-empty").textContent).toContain(
      "Deployment gone no longer exists.",
    );
    expect(screen.queryByTestId("map-summary")).toBeNull();
    const back = screen.getByTestId("map-to-cluster");
    expect(back.textContent).toBe("Back to the cluster map");
    fireEvent.click(back);
    expect(where()).toBe("/cluster/c1/map");
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe(
      "Resource map",
    );
  });

  it("shows a failure and subscribes again on Retry", async () => {
    await show(objectMapPath("c1", DEMO.deployment));
    await g.send({ type: "failure", message: "watch ended" });
    expect(screen.getByTestId("map-error").textContent).toContain(
      "The map could not be built: watch ended",
    );
    fireEvent.click(screen.getByTestId("map-retry"));
    await act(flush);
    expect(subscribed()).toEqual([["shop"], ["shop"]]);
  });
});

describe("ObjectMapScreen Export", () => {
  beforeEach(() => {
    vi.mocked(renderMapPng).mockReset().mockResolvedValue(MAP_IMAGE);
  });

  it("sits before Reset layout, disabled while the map loads and on error", async () => {
    await show(objectMapPath("c1", DEMO.deployment));
    expect(exportButton().nextElementSibling?.getAttribute("data-testid")).toBe(
      "map-reset",
    );
    expect(exportButton().disabled).toBe(true);
    await g.send(demoSnapshot());
    expect(exportButton().disabled).toBe(false);
    await g.send({ type: "failure", message: "watch ended" });
    expect(exportButton().disabled).toBe(true);
  });

  it("is disabled when the focus no longer exists", async () => {
    await show(objectMapPath("c1", "Deployment/shop/gone"));
    await g.send(demoSnapshot());
    expect(exportButton().disabled).toBe(true);
  });

  it.each<[MapFormat, string]>([
    ["png", "Map exported as PNG"],
    ["pdf", "Map exported as PDF"],
  ])(
    "%s suggests ‹kind›-‹name›-map in lower case and toasts the path written",
    async (format, done) => {
      const success = vi.spyOn(toast, "success");
      await show(
        objectMapPath("c1", DEMO.deployment),
        {},
        {
          map_export: () => `/home/me/chosen.${format}`,
        },
      );
      await g.send(demoSnapshot());
      await pickExport(format, "whole");
      expect(renderMapPng).toHaveBeenCalledWith(
        screen.getByTestId("map-canvas"),
        "whole",
      );
      expect(g.backend.callsTo("map_export")).toEqual([
        {
          suggestedName: `deployment-web-map.${format}`,
          format,
          png: MAP_IMAGE.png,
          scale: 2,
        },
      ]);
      expect(success).toHaveBeenCalledWith(done, `/home/me/chosen.${format}`);
    },
  );

  it("does nothing more, and says nothing, when the save dialog is cancelled", async () => {
    const success = vi.spyOn(toast, "success");
    const error = vi.spyOn(toast, "error");
    await show(
      objectMapPath("c1", DEMO.deployment),
      {},
      { map_export: () => null },
    );
    await g.send(demoSnapshot());
    await pickExport("pdf", "whole");
    expect(g.backend.callsTo("map_export")).toHaveLength(1);
    expect(success).not.toHaveBeenCalled();
    expect(error).not.toHaveBeenCalled();
  });

  it("is disabled while an export runs, and a second one does nothing", async () => {
    let finish: (path: string) => void = () => {};
    await show(
      objectMapPath("c1", DEMO.deployment),
      {},
      {
        map_export: () =>
          new Promise<string>((resolve) => {
            finish = resolve;
          }),
      },
    );
    await g.send(demoSnapshot());
    await pickExport("pdf", "whole");
    expect(exportButton().disabled).toBe(true);
    await pickExport("png", "view");
    expect(g.backend.callsTo("map_export")).toHaveLength(1);
    await act(async () => {
      finish("/home/me/web.pdf");
      await flush();
    });
    expect(exportButton().disabled).toBe(false);
  });

  it("shows the reason when map_export fails", async () => {
    const error = vi.spyOn(toast, "error");
    await show(
      objectMapPath("c1", DEMO.deployment),
      {},
      {
        map_export: () => {
          throw { code: "InvalidInput", message: "The map image is not valid" };
        },
      },
    );
    await g.send(demoSnapshot());
    await pickExport("png", "view");
    expect(error).toHaveBeenCalledWith(
      "Could not export the map",
      "The map image is not valid",
    );
  });
});

describe("trailOf", () => {
  it("reads a trail of ids and ignores anything else", () => {
    expect(trailOf({ trail: ["Pod/a/b"] })).toEqual(["Pod/a/b"]);
    expect(trailOf(null)).toEqual([]);
    expect(trailOf({ trail: [1] })).toEqual([]);
    expect(trailOf("x")).toEqual([]);
  });
});

it("a double-click on the object map opens that object in a new tab", async () => {
  resetWindowLayoutForTest();
  const map = objectMapPath("c1", DEMO.podA);
  await show(map);
  await g.send(demoSnapshot());
  const before = tabPaths();
  doubleClickAt(
    document.querySelector(
      `[data-testid="map-node"][data-id="${DEMO.deployment}"]`,
    ) as Element,
  );
  const deployment = "/cluster/c1/r/apps/deployments?object=shop%2Fweb";
  expect(tabPaths()).toEqual([...before, deployment]);
  expect(focusedPath()).toBe(deployment);
  // This tab keeps its focus: no new object map.
  expect(where()).toBe(map);
});
