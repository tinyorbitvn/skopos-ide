import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { resetWindowLayoutForTest } from "../../stores/windowLayout";
import { DEMO, demoGraph, gnode, servedResource } from "../../test/graph";
import { focusedPath, tabPaths } from "../../test/tabs";
import { buildModel } from "./model";
import { nodePath, useOpenNode } from "./openNode";

const RESOURCES = [
  servedResource("Pod", "", "pods"),
  servedResource("Deployment", "apps", "deployments"),
  servedResource("PersistentVolume", "", "persistentvolumes", false),
];

describe("nodePath", () => {
  it("is the kind's list with the object in its drawer", () => {
    expect(nodePath("c1", gnode("Pod/shop/web-7d9-a"), RESOURCES)).toBe(
      "/cluster/c1/r/core/pods?object=shop%2Fweb-7d9-a",
    );
    expect(nodePath("c1", gnode("Deployment/shop/web"), RESOURCES)).toBe(
      "/cluster/c1/r/apps/deployments?object=shop%2Fweb",
    );
  });

  it("leaves the namespace out for a cluster-scoped kind", () => {
    const volume = gnode("PersistentVolume//pv-1", {
      plural: "persistentvolumes",
      group: "",
    });
    expect(nodePath("c1", volume, RESOURCES)).toBe(
      "/cluster/c1/r/core/persistentvolumes?object=%2Fpv-1",
    );
  });

  it("is null for what has no list: a load balancer, and a kind the cluster does not serve", () => {
    expect(
      nodePath("c1", gnode("LoadBalancer//203.0.113.24"), RESOURCES),
    ).toBeNull();
    expect(nodePath("c1", gnode("Pod/shop/web-7d9-a"), [])).toBeNull();
  });
});

describe("useOpenNode", () => {
  const { nodes, edges } = demoGraph();
  const model = buildModel(nodes, edges);

  /** What a map of the cluster calls with the node to open. */
  const opener = () =>
    renderHook(() => useOpenNode("c1", model, RESOURCES)).result.current;

  beforeEach(() => resetWindowLayoutForTest());

  it("opens the object in a new tab at the end, with the focus, each time", () => {
    const before = tabPaths();
    const open = opener();
    const pod = "/cluster/c1/r/core/pods?object=shop%2Fweb-7d9-a";
    act(() => open(DEMO.podA));
    expect(tabPaths()).toEqual([...before, pod]);
    expect(focusedPath()).toBe(pod);
    // The same object again: another tab, as Ctrl+click does.
    act(() => open(DEMO.podA));
    expect(tabPaths()).toEqual([...before, pod, pod]);
  });

  it("does nothing for an object with no list", () => {
    const before = tabPaths();
    const open = opener();
    act(() => open(DEMO.service));
    expect(tabPaths()).toEqual(before);
  });
});
