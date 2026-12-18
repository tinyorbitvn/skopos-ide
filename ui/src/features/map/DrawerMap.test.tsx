import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter, useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetAgentChatForTest, useAgentChat } from "../../stores/agentChat";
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
import { mockElementSize } from "../../test/size";
import { focusedPath, tabPaths } from "../../test/tabs";
import { DrawerMap, hasDrawerMap } from "./DrawerMap";
import { resetMovedForTest } from "./MapCanvas";

function Where() {
  const location = useLocation();
  return <p data-testid="where">{`${location.pathname}${location.search}`}</p>;
}

let g: GraphBackend;

async function show(
  kind: string,
  namespace: string,
  name: string,
  extra: Parameters<typeof graphBackend>[0] = {},
) {
  g = graphBackend(extra);
  render(
    <MemoryRouter initialEntries={["/cluster/c1/deployments"]}>
      <DrawerMap
        clusterId="c1"
        kind={kind}
        namespace={namespace}
        name={name}
        resources={[servedResource("Pod", "", "pods")]}
      />
      <Where />
    </MemoryRouter>,
  );
  await act(flush);
}

const node = (id: string) =>
  document.querySelector(
    `[data-testid="map-node"][data-id="${id}"]`,
  ) as Element;

beforeEach(() => {
  mockElementSize(360, 600);
  resetGraphForTest();
  resetMovedForTest();
  resetWindowLayoutForTest();
});

afterEach(() => {
  vi.restoreAllMocks();
  resetAgentChatForTest();
});

const POD_RESOURCE = servedResource("Pod", "", "pods").resource;

/** A Pod of the demo graph, as `resource_get` answers it. */
function podObject(name: string) {
  return {
    apiVersion: "v1",
    kind: "Pod",
    metadata: {
      name,
      namespace: "shop",
      uid: `uid-${name}`,
      resourceVersion: "7",
    },
    spec: { containers: [{ name: "web", image: "web:1" }] },
    status: { phase: "Running" },
  };
}

const readsPods = {
  resource_get: (a: { name: string }) => podObject(a.name),
};

describe("DrawerMap", () => {
  it("draws the object's 2-hop neighbourhood, compact, with a link to the object map", async () => {
    await show("Deployment", "shop", "web");
    expect(
      g.backend.callsTo("resource_graph_subscribe").map((a) => a.namespaces),
    ).toEqual([["shop"]]);
    expect(screen.getByTestId("map-loading")).toBeTruthy();
    await g.send(demoSnapshot());
    const tab = screen.getByTestId("drawer-map");
    expect(tab.querySelector("p")?.textContent).toBe(
      "Owner references, selectors and mounts, 2 hops out.",
    );
    const open = screen.getByTestId("drawer-map-open");
    expect(open.getAttribute("aria-label")).toBe(
      "Open the full map for this deployment",
    );
    expect(open.getAttribute("href")).toBe(
      "/cluster/c1/map?focus=Deployment%2Fshop%2Fweb",
    );
    expect(screen.getAllByTestId("map-node").length).toBeGreaterThan(0);
    expect(node(DEMO.statefulSet)).toBeNull();
    expect(screen.queryByTestId("map-zoom-in")).toBeNull();
    expect(screen.queryByTestId("map-legend-toggle")).toBeNull();
    expect(screen.queryByTestId("drawer-map-details")).toBeNull();
    fireEvent.click(open);
    expect(screen.getByTestId("where").textContent).toBe(
      "/cluster/c1/map?focus=Deployment%2Fshop%2Fweb",
    );
  });

  it("shows the selected node's kind, name, status and connections; a row selects its node", async () => {
    await show("Deployment", "shop", "web");
    await g.send(demoSnapshot());
    fireEvent.click(node(DEMO.podA));
    const details = screen.getByTestId("drawer-map-details");
    expect(details.textContent).toContain("Pod");
    expect(details.textContent).toContain("web-7d9-a");
    expect(details.textContent).toContain("Connections");
    const service = screen
      .getAllByTestId("map-connection")
      .find((row) => row.getAttribute("data-id") === DEMO.service);
    expect(service?.getAttribute("data-rel")).toBe("selects");
    expect(service?.getAttribute("data-dir")).toBe("in");
    fireEvent.click(service as HTMLElement);
    expect(
      screen.getByTestId("drawer-map-details").getAttribute("aria-label"),
    ).toBe("Service web");
    expect(node(DEMO.service).getAttribute("aria-selected")).toBe("true");
  });

  it("opens an object in a new tab from a double-click, or from its button", async () => {
    await show("Deployment", "shop", "web");
    await g.send(demoSnapshot());
    const before = tabPaths();
    const pod = "/cluster/c1/r/core/pods?object=shop%2Fweb-7d9-a";
    doubleClickAt(node(DEMO.podA));
    expect(tabPaths()).toEqual([...before, pod]);
    expect(focusedPath()).toBe(pod);
    fireEvent.click(screen.getByRole("button", { name: "Open in new tab" }));
    expect(tabPaths()).toEqual([...before, pod, pod]);
    // A Service is not served here, so it has nowhere to open.
    fireEvent.click(node(DEMO.service));
    expect(
      screen.queryByRole("button", { name: "Open in new tab" }),
    ).toBeNull();
  });

  it("shows the selected object's actions at the top of its card, before Open in new tab", async () => {
    await show("Deployment", "shop", "web", readsPods);
    await g.send(demoSnapshot());
    fireEvent.click(node(DEMO.podA));
    await act(flush);
    expect(g.backend.callsTo("resource_get")).toEqual([
      {
        clusterId: "c1",
        resource: POD_RESOURCE,
        namespace: "shop",
        name: "web-7d9-a",
      },
    ]);
    const details = screen.getByTestId("drawer-map-details");
    const head = details.firstElementChild as HTMLElement;
    const bar = within(head).getByTestId("map-card-actions");
    expect(within(bar).getByRole("button", { name: "Edit YAML" })).toBeTruthy();
    expect(within(bar).getByRole("button", { name: "Delete" })).toBeTruthy();
    expect(within(bar).getByTestId("map-card-more-actions")).toBeTruthy();
    const open = within(head).getByTestId("map-open-new-tab");
    expect(
      bar.compareDocumentPosition(open) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(screen.queryByTestId("detail-actions")).toBeNull();
  });

  it("reads the object again when its status changes, and keeps the bar meanwhile", async () => {
    await show("Deployment", "shop", "web", readsPods);
    const snapshot = demoSnapshot();
    await g.send(snapshot);
    fireEvent.click(node(DEMO.podA));
    await act(flush);
    await g.send({
      ...snapshot,
      nodes: snapshot.nodes.map((n) =>
        n.id === DEMO.podA
          ? { ...n, status: "warning", statusText: "CrashLoopBackOff" }
          : n,
      ),
    });
    expect(screen.getByTestId("map-card-actions")).toBeTruthy();
    await act(flush);
    expect(g.backend.callsTo("resource_get")).toHaveLength(2);
    expect(screen.getByTestId("map-card-actions")).toBeTruthy();
  });

  it("offers no actions for an object it cannot read or a kind it does not list", async () => {
    await show("Deployment", "shop", "web", {
      resource_get: () => {
        throw new Error("pods is forbidden");
      },
    });
    await g.send(demoSnapshot());
    fireEvent.click(node(DEMO.podA));
    await act(flush);
    expect(g.backend.callsTo("resource_get")).toHaveLength(1);
    expect(screen.queryByTestId("map-card-actions")).toBeNull();
    // A Service is not served here and a load balancer is no object: nothing is read.
    fireEvent.click(node(DEMO.service));
    await act(flush);
    expect(screen.queryByTestId("map-card-actions")).toBeNull();
    fireEvent.click(node(DEMO.ingressLb));
    await act(flush);
    expect(screen.queryByTestId("map-card-actions")).toBeNull();
    expect(g.backend.callsTo("resource_get")).toHaveLength(1);
  });

  it("leaves the drawer's own object to the agent", async () => {
    const drawers = {
      cluster: "c1",
      kind: "Deployment",
      namespace: "shop",
      name: "web",
    };
    useAgentChat.getState().setDrawerObject(drawers);
    await show("Deployment", "shop", "web", readsPods);
    await g.send(demoSnapshot());
    fireEvent.click(node(DEMO.podA));
    await act(flush);
    expect(screen.getByTestId("map-card-actions")).toBeTruthy();
    expect(useAgentChat.getState().drawerObject).toEqual(drawers);
  });

  it("draws Grouped with the snapshot's namespace roles", async () => {
    await show("Deployment", "shop", "web");
    const snapshot = demoSnapshot();
    await g.send({
      ...snapshot,
      namespaces: snapshot.namespaces.map((n) =>
        n.namespace === "shop"
          ? { ...n, role: "platform", platformBy: "builtIn" }
          : n,
      ),
    });
    expect(screen.getByTestId("map-platform")).toBeTruthy();
    const shop = document.querySelector(
      '[data-testid="map-namespace"][data-namespace="shop"]',
    );
    expect(shop?.getAttribute("data-role")).toBe("platform");
  });

  it("says when the object is gone", async () => {
    await show("Deployment", "shop", "gone");
    await g.send(demoSnapshot());
    expect(screen.getByTestId("map-empty").textContent).toContain(
      "Deployment gone no longer exists.",
    );
    fireEvent.click(screen.getByTestId("map-to-cluster"));
    expect(screen.getByTestId("where").textContent).toBe("/cluster/c1/map");
  });

  it("draws nothing over the cap and says how far it reaches", async () => {
    const pods = Array.from({ length: 1600 }, (_, i) =>
      gnode(`Pod/shop/web-1-${i}`),
    );
    const owner = gnode("Deployment/shop/web");
    const rs = gnode("ReplicaSet/shop/web-1");
    await show("Deployment", "shop", "web");
    await g.send(
      snapshotOf(
        [owner, rs, ...pods],
        [
          gedge(owner.id, "owns", rs.id),
          ...pods.map((p) => gedge(rs.id, "owns", p.id)),
        ],
      ),
    );
    expect(screen.queryByTestId("map-canvas")).toBeNull();
    expect(screen.getByTestId("map-too-many").textContent).toBe(
      "Too many resources to draw1,602 resources within 2 hops of this Deployment. The map draws up to 1,500 at once.",
    );
    expect(screen.getByTestId("drawer-map-open")).toBeTruthy();
  });

  it("shows a failure with Retry", async () => {
    await show("Pod", "shop", "web-7d9-a");
    await g.send({ type: "failure", message: "watch ended" });
    expect(screen.getByTestId("map-error").textContent).toContain(
      "The map could not be built: watch ended",
    );
    fireEvent.click(screen.getByTestId("map-retry"));
    await act(flush);
    expect(g.backend.callsTo("resource_graph_subscribe")).toHaveLength(2);
  });
});

describe("hasDrawerMap", () => {
  it("is offered for the spec's kinds in their own API groups only", () => {
    for (const [kind, group] of [
      ["Pod", ""],
      ["Deployment", "apps"],
      ["ReplicaSet", "apps"],
      ["StatefulSet", "apps"],
      ["DaemonSet", "apps"],
      ["Job", "batch"],
      ["CronJob", "batch"],
      ["Service", ""],
      ["Ingress", "networking.k8s.io"],
      ["Gateway", "gateway.networking.k8s.io"],
      ["HTTPRoute", "gateway.networking.k8s.io"],
    ]) {
      expect([kind, hasDrawerMap({ kind, group })]).toEqual([kind, true]);
    }
    expect(hasDrawerMap({ kind: "ConfigMap", group: "" })).toBe(false);
    expect(
      hasDrawerMap({
        kind: "GatewayClass",
        group: "gateway.networking.k8s.io",
      }),
    ).toBe(false);
    expect(
      hasDrawerMap({ kind: "Gateway", group: "gateway.networking.x-k8s.io" }),
    ).toBe(false);
    expect(hasDrawerMap({ kind: "toString", group: "" })).toBe(false);
  });
});
