import { fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { describe, expect, it, vi } from "vitest";
import { resetWindowLayoutForTest } from "../../stores/windowLayout";
import {
  ARGO,
  DEMO,
  demoGraph,
  drawnHiding,
  gedge,
  gnode,
  POLICY,
  policyArgoGraph,
  RBAC,
  rbacGraph,
  servedResource,
} from "../../test/graph";
import { focusedPath, tabPaths } from "../../test/tabs";
import { MapDetails, type MapDetailsProps, placeLine } from "./MapDetails";
import { buildModel } from "./model";

function Where() {
  const location = useLocation();
  return <p data-testid="where">{`${location.pathname}${location.search}`}</p>;
}

function show(id: string, over: Partial<MapDetailsProps> = {}) {
  const { nodes, edges } = demoGraph();
  const props: MapDetailsProps = {
    model: buildModel(nodes, edges),
    id,
    clusterId: "c1",
    resources: [
      servedResource("Pod", "", "pods"),
      servedResource("Deployment", "apps", "deployments"),
    ],
    onSelect: vi.fn(),
    onClose: vi.fn(),
    onFocus: vi.fn(),
    ...over,
  };
  render(
    <MemoryRouter initialEntries={["/cluster/c1/map"]}>
      <Routes>
        <Route path="*" element={<MapDetails {...props} />} />
      </Routes>
      <Where />
    </MemoryRouter>,
  );
  return props;
}

function rbacModel() {
  const { nodes, edges } = rbacGraph();
  return buildModel(nodes, edges);
}

const facts = () =>
  screen
    .getAllByTestId("map-fact")
    .map((el) => [el.getAttribute("data-label"), el.textContent]);

const connections = () =>
  screen
    .queryAllByTestId("map-connection")
    .map(
      (el) =>
        `${el.getAttribute("data-dir")} ${el.getAttribute("data-rel")} ${el.getAttribute("data-id")}: ${el.textContent}`,
    );

describe("MapDetails", () => {
  it("shows the head, the facts and the age", () => {
    show(DEMO.podA);
    const pane = within(screen.getByTestId("map-details"));
    expect(pane.getByText("Pod in shop")).toBeTruthy();
    expect(pane.getByRole("heading", { level: 2 }).textContent).toBe(
      "web-7d9-a",
    );
    expect(pane.getByRole("img", { name: "Running" })).toBeTruthy();
    expect(facts().map(([label]) => label)).toEqual([
      "Ready",
      "Restarts",
      "Node",
      "Age",
    ]);
    expect(facts()[0]).toEqual(["Ready", "Ready1/1"]);
  });

  it("keeps rule rows that share a label", () => {
    const spy = vi.spyOn(console, "error").mockImplementation(() => {});
    const role = "Role/shop/dup-reader";
    show(role, {
      model: buildModel(
        [
          gnode(role, {
            status: "neutral",
            facts: [
              ["pods", "get"],
              ["pods", "list, watch"],
            ],
          }),
        ],
        [],
      ),
    });
    expect(facts()).toEqual([
      ["pods", "podsget"],
      ["pods", "podslist, watch"],
    ]);
    expect(spy).not.toHaveBeenCalled();
    spy.mockRestore();
  });

  it("falls back to the status word without a status text", () => {
    expect(placeLine(gnode("GatewayClass//shared"))).toBe(
      "GatewayClass · cluster scope",
    );
    expect(placeLine(gnode("LoadBalancer//10.0.0.5"))).toBe(
      "Outside the cluster",
    );
    show(DEMO.token);
    expect(screen.getByRole("img", { name: "No health status" })).toBeTruthy();
    expect(screen.queryByTestId("map-details")?.textContent).toContain(
      "No health status",
    );
  });

  it("labels the relations in both directions", () => {
    show(DEMO.podA);
    expect(connections()).toEqual([
      `out mounts ${DEMO.configMap}: Mounts ConfigMapweb-config`,
      `out env ${DEMO.secret}: Reads env from Secretweb-secret`,
      `out runsAs ${DEMO.account}: Runs as ServiceAccountweb`,
      `out claims ${DEMO.claim}: Claims PersistentVolumeClaimdata-web`,
      `in owns ${DEMO.replicaSet}: Owned by ReplicaSetweb-7d9`,
      `in selects ${DEMO.service}: Selected by Serviceweb`,
    ]);
  });

  it("reads routes, classes and identities from the other side", () => {
    show(DEMO.gateway);
    expect(connections()).toEqual([
      `out routes ${DEMO.route}: Routes to HTTPRouteweb`,
      `out class ${DEMO.gatewayClass}: Uses class GatewayClassshared`,
      `in routes ${DEMO.gatewayLb}: Routed from LoadBalancer203.0.113.24`,
    ]);
  });

  it("labels a binding's links Binds and Grants", () => {
    show(RBAC.clusterBinding, { model: rbacModel() });
    expect(connections()).toEqual([
      `out binds ${DEMO.account}: Binds ServiceAccountweb`,
      `out binds ${RBAC.nightly}: Binds ServiceAccountnightly`,
      `out grants ${RBAC.clusterRole}: Grants ClusterRoleview`,
    ]);
  });

  it("labels the links into a ServiceAccount Bound by", () => {
    show(DEMO.account, { model: rbacModel() });
    expect(connections()).toContain(
      `in binds ${RBAC.binding}: Bound by RoleBindingweb-config-reader`,
    );
  });

  it("labels the links into a role Granted by", () => {
    show(RBAC.role, { model: rbacModel() });
    expect(connections()).toEqual([
      `in grants ${RBAC.binding}: Granted by RoleBindingweb-config-reader`,
    ]);
  });

  it("collapses the Pods of one owner and expands them on click", () => {
    show(DEMO.configMap);
    expect(connections()).toEqual([]);
    const group = screen.getByTestId("map-connection-group");
    expect(group.textContent).toBe("Mounted by 2 Pods of web-7d9");
    expect(group.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(group);
    expect(connections()).toEqual([
      `in mounts ${DEMO.podA}: Mounted by Podweb-7d9-a`,
      `in mounts ${DEMO.podB}: Mounted by Podweb-7d9-b`,
    ]);
  });

  it("selects the node of a row", () => {
    const props = show(DEMO.account);
    fireEvent.click(screen.getByTestId("map-connection-group"));
    fireEvent.click(screen.getAllByTestId("map-connection")[1]);
    expect(props.onSelect).toHaveBeenCalledWith(DEMO.podB);
  });

  it("offers Show map for a focusable kind but not the current focus", () => {
    const props = show(DEMO.deployment);
    const focus = screen.getByTestId("map-details-focus");
    expect(focus.textContent).toBe("Show map for this Deployment");
    fireEvent.click(focus);
    expect(props.onFocus).toHaveBeenCalledWith(DEMO.deployment);
  });

  it("hides Show map for the focus and for config", () => {
    show(DEMO.deployment, { focusId: DEMO.deployment });
    expect(screen.queryByTestId("map-details-focus")).toBeNull();
  });

  it("hides Show map for a ConfigMap", () => {
    show(DEMO.configMap);
    expect(screen.queryByTestId("map-details-focus")).toBeNull();
  });

  it("opens the object in its list when discovery lists it", () => {
    show(DEMO.podA);
    const open = screen.getByTestId("map-details-open");
    expect(open.textContent).toBe("Open in Pods");
    fireEvent.click(open);
    expect(screen.getByTestId("where").textContent).toBe(
      "/cluster/c1/r/core/pods?object=shop%2Fweb-7d9-a",
    );
  });

  it("opens the object in a new tab, and stays on the map", () => {
    resetWindowLayoutForTest();
    const before = tabPaths();
    show(DEMO.podA);
    fireEvent.click(screen.getByRole("button", { name: "Open in new tab" }));
    const pod = "/cluster/c1/r/core/pods?object=shop%2Fweb-7d9-a";
    expect(tabPaths()).toEqual([...before, pod]);
    expect(focusedPath()).toBe(pod);
    expect(screen.getByTestId("where").textContent).toBe("/cluster/c1/map");
  });

  it("offers no list when discovery does not list the kind", () => {
    show(DEMO.configMap);
    expect(screen.queryByTestId("map-details-open")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Open in new tab" }),
    ).toBeNull();
  });

  it("closes", () => {
    const props = show(DEMO.podA);
    fireEvent.click(screen.getByTestId("map-details-close"));
    expect(props.onClose).toHaveBeenCalled();
  });

  it("lists bridged connections with the kinds they pass through, and none to hidden nodes", () => {
    show(DEMO.deployment, { model: drawnHiding(["ReplicaSet"]) });
    expect(connections()).toEqual([
      `out owns ${DEMO.podA}: Owns Pod, via ReplicaSetweb-7d9-a`,
      `out owns ${DEMO.podB}: Owns Pod, via ReplicaSetweb-7d9-b`,
    ]);
    expect(
      screen
        .getAllByTestId("map-connection")
        .map((el) => el.getAttribute("data-via")),
    ).toEqual(["ReplicaSet", "ReplicaSet"]);
  });

  it("a Pod's connections leave out its hidden owner and show the bridged one", () => {
    show(DEMO.podA, { model: drawnHiding(["ReplicaSet"]) });
    const rows = connections();
    expect(rows.some((r) => r.includes(DEMO.replicaSet))).toBe(false);
    expect(rows).toContain(
      `in owns ${DEMO.deployment}: Owned by Deployment, via ReplicaSetweb`,
    );
  });

  it("a collapsed Pods row names the kinds its bridged links pass through", () => {
    show(DEMO.ingress, { model: drawnHiding(["Service"]) });
    const group = screen.getByTestId("map-connection-group");
    expect(group.textContent).toBe("Selects 2 Pods of web-7d9, via Service");
    expect(group.getAttribute("data-via")).toBe("Service");
  });
});

function policyArgoModel() {
  const { nodes, edges } = policyArgoGraph();
  return buildModel(nodes, edges);
}

describe("MapDetails of policies and Argo CD", () => {
  it("labels an Application's links Manages and Project", () => {
    show(ARGO.app, { model: policyArgoModel() });
    expect(connections()).toEqual([
      `out manages ${DEMO.deployment}: Manages Deploymentweb`,
      `out manages ${DEMO.service}: Manages Serviceweb`,
      `out project ${ARGO.project}: Project AppProjectdefault`,
      `in owns ${ARGO.appSet}: Owned by ApplicationSetshops`,
    ]);
  });

  it("labels the links into an AppProject Applications", () => {
    show(ARGO.project, { model: policyArgoModel() });
    expect(connections()).toEqual([
      `in project ${ARGO.app}: Applications Applicationshop`,
      `in project ${ARGO.nightly}: Applications Applicationnightly`,
    ]);
  });

  it("labels a claim's volume Uses volume", () => {
    const claim = "PersistentVolumeClaim/a/data";
    const volume = "PersistentVolume//pv-1";
    show(claim, {
      model: buildModel(
        [gnode(claim), gnode(volume)],
        [gedge(claim, "volume", volume)],
      ),
    });
    expect(connections()).toEqual([
      `out volume ${volume}: Uses volume PersistentVolumepv-1`,
    ]);
  });

  it("labels the link into a managed object Managed by", () => {
    show(DEMO.deployment, { model: policyArgoModel() });
    expect(connections()).toContain(
      `in manages ${ARGO.app}: Managed by Applicationshop`,
    );
  });

  it.each([POLICY.netpol, POLICY.cilium])(
    "opens Reachability on the namespace of %s",
    (id) => {
      show(id, { model: policyArgoModel() });
      const open = screen.getByTestId("map-open-reachability");
      expect(open.textContent).toBe("Open in Reachability");
      fireEvent.click(open);
      expect(screen.getByTestId("where").textContent).toBe(
        "/cluster/c1/network/reachability?ns=shop",
      );
    },
  );

  it("opens Reachability for a cluster-wide policy on the namespace of its first Pod by id", () => {
    show(POLICY.scrape, { model: policyArgoModel() });
    fireEvent.click(screen.getByTestId("map-open-reachability"));
    // It selects Pod/shop/db-0 first, but Pod/jobs/nightly-1-x comes first by id.
    expect(screen.getByTestId("where").textContent).toBe(
      "/cluster/c1/network/reachability?ns=jobs",
    );
  });

  it.each([
    { what: "a host policy", id: POLICY.host, model: () => policyArgoModel() },
    {
      what: "a cluster-wide policy whose Pods are hidden",
      id: POLICY.scrape,
      model: () => drawnHiding(["Pod"], policyArgoGraph()),
    },
    { what: "a Service", id: DEMO.service, model: () => policyArgoModel() },
  ])("offers no Reachability for $what", ({ id, model }) => {
    show(id, { model: model() });
    expect(screen.queryByTestId("map-open-reachability")).toBeNull();
  });
});
