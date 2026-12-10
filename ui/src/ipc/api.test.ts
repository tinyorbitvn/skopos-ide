import { Channel } from "@tauri-apps/api/core";
import { expect, test } from "vitest";
import { mockBackend } from "../test/ipc";
import { api } from "./api";
import type { AzureSubscription } from "./generated/AzureSubscription";
import type { ChatEvent } from "./generated/ChatEvent";
import type { ChatScope } from "./generated/ChatScope";
import type { CloudRunEvent } from "./generated/CloudRunEvent";
import type { GcpConfiguration } from "./generated/GcpConfiguration";
import type { GraphEvent } from "./generated/GraphEvent";
import type { HelmInstallRequest } from "./generated/HelmInstallRequest";
import type { HelmReleasesEvent } from "./generated/HelmReleasesEvent";
import type { HelmRepoAdd } from "./generated/HelmRepoAdd";
import type { HelmUpgradeRequest } from "./generated/HelmUpgradeRequest";
import type { MetricsTarget } from "./generated/MetricsTarget";
import type { MoveOutcome } from "./generated/MoveOutcome";
import type { ObjectRef } from "./generated/ObjectRef";
import type { PortForwardSpec } from "./generated/PortForwardSpec";
import type { ReachEvent } from "./generated/ReachEvent";
import type { ResourceRef } from "./generated/ResourceRef";
import type { SessionEvent } from "./generated/SessionEvent";
import type { TopologyEvent } from "./generated/TopologyEvent";
import type { WatchEvent } from "./generated/WatchEvent";
import type { WindowLayout } from "./generated/WindowLayout";

const SIZE = { cols: 120, rows: 32 };
const noop = () => {};

test.each<[string, () => Promise<string>, Record<string, unknown>]>([
  [
    "terminal_start",
    () => api.terminalStart("c1", SIZE, noop, noop),
    { clusterId: "c1", size: SIZE },
  ],
  [
    "pod_exec_start",
    () => api.podExecStart("c1", "shop", "web-1", "app", SIZE, noop, noop),
    {
      clusterId: "c1",
      namespace: "shop",
      pod: "web-1",
      container: "app",
      size: SIZE,
    },
  ],
  [
    "pod_attach_start",
    () => api.podAttachStart("c1", "shop", "web-1", null, SIZE, noop, noop),
    {
      clusterId: "c1",
      namespace: "shop",
      pod: "web-1",
      container: null,
      size: SIZE,
    },
  ],
  [
    "node_shell_start",
    () => api.nodeShellStart("c1", "worker-1", SIZE, noop, noop),
    { clusterId: "c1", node: "worker-1", size: SIZE },
  ],
  [
    "chat_terminal_attach",
    () => api.chatTerminalAttach("a1b2c3d4", "c1", SIZE, noop, noop),
    { chatId: "a1b2c3d4", clusterId: "c1", size: SIZE },
  ],
])(
  "%s gets its target, the size and two channels, and gives the session id",
  async (cmd, start, args) => {
    const backend = mockBackend({ [cmd]: () => "s1" });
    await expect(start()).resolves.toBe("s1");
    const sent = backend.callsTo(cmd)[0];
    expect(sent).toMatchObject(args);
    expect(sent?.onData).toBeInstanceOf(Channel);
    expect(sent?.onEvent).toBeInstanceOf(Channel);
  },
);

test("the output channel hands each chunk to onData as it came", async () => {
  const chunks: ArrayBuffer[] = [];
  const backend = mockBackend({ terminal_start: () => "s1" });
  await api.terminalStart("c1", SIZE, (chunk) => chunks.push(chunk), noop);
  const onData = backend.callsTo("terminal_start")[0]
    ?.onData as Channel<ArrayBuffer>;
  onData.onmessage(new Uint8Array([104, 105]).buffer);
  expect(Array.from(new Uint8Array(chunks[0] as ArrayBuffer))).toEqual([
    104, 105,
  ]);
});

test("write, resize and stop name the session", async () => {
  const backend = mockBackend({
    session_write: () => null,
    session_resize: () => null,
    session_stop: () => null,
  });
  await api.sessionWrite("s1", [108, 115, 13]);
  await api.sessionResize("s1", SIZE);
  await api.sessionStop("s1");
  expect(backend.calls.map((c) => [c.cmd, c.args])).toEqual([
    ["session_write", { sessionId: "s1", data: [108, 115, 13] }],
    ["session_resize", { sessionId: "s1", size: SIZE }],
    ["session_stop", { sessionId: "s1" }],
  ]);
});

const SPEC: PortForwardSpec = {
  clusterId: "c1",
  target: { kind: "service", namespace: "shop", name: "web" },
  targetPort: 80,
  localPort: null,
};

test.each<[string, () => Promise<unknown>, Record<string, unknown>]>([
  ["resources_names", () => api.resourcesNames("c1"), { clusterId: "c1" }],
  [
    "api_schema",
    () => api.apiSchema("c1", "apps/v1", "Deployment"),
    { clusterId: "c1", apiVersion: "apps/v1", kind: "Deployment" },
  ],
  ["portforward_list", () => api.portforwardList(), {}],
  ["portforward_add", () => api.portforwardAdd(SPEC), { spec: SPEC }],
  ["portforward_start", () => api.portforwardStart("pf-1"), { id: "pf-1" }],
  ["portforward_stop", () => api.portforwardStop("pf-1"), { id: "pf-1" }],
  ["portforward_remove", () => api.portforwardRemove("pf-1"), { id: "pf-1" }],
  ["app_info", () => api.appInfo(), {}],
  [
    "open_external",
    () => api.openExternal("http://127.0.0.1:50123/"),
    { url: "http://127.0.0.1:50123/" },
  ],
])("%s gets exactly its arguments", async (cmd, run, args) => {
  const backend = mockBackend({ [cmd]: () => null });
  await run();
  expect(backend.calls).toEqual([{ cmd, args }]);
});

const INSTALL: HelmInstallRequest = {
  namespace: "shop",
  releaseName: "web",
  chart: { repo: "bitnami", chart: "nginx", version: "1.2.3" },
  values: "replicaCount: 2\n",
  createNamespace: true,
  wait: true,
};
const UPGRADE: HelmUpgradeRequest = {
  namespace: "shop",
  release: "web",
  chart: { repo: "bitnami", chart: "nginx", version: "1.2.4" },
  values: "",
  wait: true,
};

test.each<[string, () => Promise<string>, Record<string, unknown>]>([
  [
    "helm_install_start",
    () => api.helmInstallStart("c1", INSTALL, noop, noop),
    { clusterId: "c1", request: INSTALL },
  ],
  [
    "helm_upgrade_start",
    () => api.helmUpgradeStart("c1", UPGRADE, noop, noop),
    { clusterId: "c1", request: UPGRADE },
  ],
  [
    "helm_rollback_start",
    () => api.helmRollbackStart("c1", "shop", "web", 2, true, noop, noop),
    {
      clusterId: "c1",
      namespace: "shop",
      release: "web",
      revision: 2,
      wait: true,
    },
  ],
  [
    "helm_uninstall_start",
    () => api.helmUninstallStart("c1", "shop", "web", true, true, noop, noop),
    {
      clusterId: "c1",
      namespace: "shop",
      release: "web",
      wait: true,
      keepHistory: true,
    },
  ],
])(
  "%s gets its arguments and two channels, and gives the session id",
  async (cmd, start, args) => {
    const backend = mockBackend({ [cmd]: () => "s1" });
    await expect(start()).resolves.toBe("s1");
    const sent = backend.callsTo(cmd)[0] ?? {};
    const { onData, onEvent, ...rest } = sent;
    expect(rest).toEqual(args);
    expect(onData).toBeInstanceOf(Channel);
    expect(onEvent).toBeInstanceOf(Channel);
  },
);

test("a helm run's channels hand its output and its events over", async () => {
  const chunks: ArrayBuffer[] = [];
  const seen: SessionEvent[] = [];
  const backend = mockBackend({ helm_upgrade_start: () => "s1" });
  await api.helmUpgradeStart(
    "c1",
    UPGRADE,
    (chunk) => chunks.push(chunk),
    (event) => seen.push(event),
  );
  const sent = backend.callsTo("helm_upgrade_start")[0] ?? {};
  const onData = sent.onData as Channel<ArrayBuffer>;
  const onEvent = sent.onEvent as Channel<SessionEvent>;
  onData.onmessage(new Uint8Array([111, 107]).buffer);
  onEvent.onmessage({ type: "exited", code: 0 });
  expect(Array.from(new Uint8Array(chunks[0] as ArrayBuffer))).toEqual([
    111, 107,
  ]);
  expect(seen).toEqual([{ type: "exited", code: 0 }]);
});

test("a helm releases subscription hands its events over and ends by id", async () => {
  const seen: HelmReleasesEvent[] = [];
  const backend = mockBackend({
    helm_releases_subscribe: () => "helm-1",
    helm_releases_unsubscribe: () => null,
  });
  await expect(
    api.helmReleasesSubscribe("c1", (event) => seen.push(event)),
  ).resolves.toBe("helm-1");
  const sent = backend.callsTo("helm_releases_subscribe")[0] ?? {};
  expect(sent.clusterId).toBe("c1");
  const onEvent = sent.onEvent as Channel<HelmReleasesEvent>;
  onEvent.onmessage({ type: "changed" });
  onEvent.onmessage({ type: "forbidden", message: "no" });
  expect(seen).toEqual([
    { type: "changed" },
    { type: "forbidden", message: "no" },
  ]);
  await api.helmReleasesUnsubscribe("helm-1");
  expect(backend.callsTo("helm_releases_unsubscribe")[0]).toEqual({
    subscriptionId: "helm-1",
  });
});

const ADD: HelmRepoAdd = {
  name: "bitnami",
  url: "https://charts.example/stable",
  username: null,
  password: null,
};

test.each<[string, () => Promise<unknown>, Record<string, unknown>]>([
  ["tools_status", () => api.toolsStatus(), {}],
  ["tools_download", () => api.toolsDownload("kubectl"), { tool: "kubectl" }],
  [
    "tools_download_cancel",
    () => api.toolsDownloadCancel("helm"),
    { tool: "helm" },
  ],
  ["tools_managed_versions", () => api.toolsManagedVersions(), {}],
  [
    "tools_download_version",
    () => api.toolsDownloadVersion("kubectl", "v1.29.15"),
    { tool: "kubectl", version: "v1.29.15" },
  ],
  [
    "tools_download_version_cancel",
    () => api.toolsDownloadVersionCancel("kubectl", "v1.29.15"),
    { tool: "kubectl", version: "v1.29.15" },
  ],
  [
    "tools_check_choice",
    () =>
      api.toolsCheckChoice("kubectl", { kind: "path", path: "/opt/kubectl" }),
    { tool: "kubectl", choice: { kind: "path", path: "/opt/kubectl" } },
  ],
  ["helm_version", () => api.helmVersion(), {}],
  ["helm_repo_list", () => api.helmRepoList(), {}],
  ["helm_repo_add", () => api.helmRepoAdd(ADD), { repo: ADD }],
  [
    "helm_repo_remove",
    () => api.helmRepoRemove("bitnami"),
    { name: "bitnami" },
  ],
  [
    "helm_repo_update",
    () => api.helmRepoUpdate(["bitnami"]),
    { names: ["bitnami"] },
  ],
  ["helm_repo_update", () => api.helmRepoUpdate(null), { names: null }],
  [
    "helm_chart_search",
    () => api.helmChartSearch("", null),
    { query: "", limit: null },
  ],
  [
    "helm_chart_versions",
    () => api.helmChartVersions("bitnami", "nginx"),
    { repo: "bitnami", chart: "nginx" },
  ],
  [
    "helm_chart_readme",
    () => api.helmChartReadme("bitnami", "nginx", "1.2.3"),
    { repo: "bitnami", chart: "nginx", version: "1.2.3" },
  ],
  [
    "helm_chart_values",
    () => api.helmChartValues("bitnami", "nginx", "1.2.3"),
    { repo: "bitnami", chart: "nginx", version: "1.2.3" },
  ],
  [
    "helm_release_list",
    () => api.helmReleaseList("c1", ["shop", "team-a"]),
    { clusterId: "c1", namespaces: ["shop", "team-a"] },
  ],
  [
    "helm_release_list",
    () => api.helmReleaseList("c1", null),
    { clusterId: "c1", namespaces: null },
  ],
  [
    "helm_release_get",
    () => api.helmReleaseGet("c1", "shop", "web"),
    { clusterId: "c1", namespace: "shop", name: "web" },
  ],
  [
    "helm_release_values",
    () => api.helmReleaseValues("c1", "shop", "web", true),
    { clusterId: "c1", namespace: "shop", name: "web", all: true },
  ],
  [
    "helm_release_history",
    () => api.helmReleaseHistory("c1", "shop", "web"),
    { clusterId: "c1", namespace: "shop", name: "web" },
  ],
  [
    "helm_releases_unsubscribe",
    () => api.helmReleasesUnsubscribe("helm-1"),
    { subscriptionId: "helm-1" },
  ],
  [
    "helm_install_preview",
    () => api.helmInstallPreview("c1", INSTALL),
    { clusterId: "c1", request: INSTALL },
  ],
  [
    "helm_upgrade_preview",
    () => api.helmUpgradePreview("c1", UPGRADE),
    { clusterId: "c1", request: UPGRADE },
  ],
])("%s gets exactly its arguments", async (cmd, run, args) => {
  const backend = mockBackend({ [cmd]: () => null });
  await run();
  expect(backend.calls).toEqual([{ cmd, args }]);
});

const TARGET: MetricsTarget = {
  kind: "workload",
  namespace: "shop",
  name: "web",
  workloadKind: "Deployment",
};

test.each<[string, () => Promise<unknown>, Record<string, unknown>]>([
  [
    "metrics_provider",
    () => api.metricsProvider("c1", true),
    { clusterId: "c1", refresh: true },
  ],
  [
    "metrics_query",
    () => api.metricsQuery("c1", TARGET, "6h"),
    { clusterId: "c1", target: TARGET, range: "6h" },
  ],
  [
    "metrics_usage",
    () => api.metricsUsage("c1", "pods", null),
    { clusterId: "c1", of: "pods", namespace: null },
  ],
  ["cluster_control_plane", () => api.clusterControlPlane("c1"), { id: "c1" }],
  [
    "nodes_disk_usage",
    () => api.nodesDiskUsage("c1", ["n1", "n2"]),
    { id: "c1", names: ["n1", "n2"] },
  ],
  [
    "volumes_usage",
    () => api.volumesUsage("c1", ["n1", "n2"]),
    { id: "c1", nodes: ["n1", "n2"] },
  ],
  [
    "metrics_node_pods_usage",
    () => api.metricsNodePodsUsage("c1", "n1"),
    { id: "c1", node: "n1" },
  ],
  [
    "metrics_secret_set",
    () => api.metricsSecretSet("c1", "s3cret", { kind: "metricsServer" }),
    { clusterId: "c1", secret: "s3cret", provider: { kind: "metricsServer" } },
  ],
  [
    "metrics_secret_saved",
    () => api.metricsSecretSaved("c1"),
    { clusterId: "c1" },
  ],
  [
    "terminal_env_secrets_saved",
    () => api.terminalEnvSecretsSaved("c1"),
    { clusterId: "c1" },
  ],
  [
    "terminal_env_secrets_set",
    () =>
      api.terminalEnvSecretsSet(
        "c1",
        [{ name: "TOKEN", value: "", secret: true }],
        [{ name: "TOKEN", value: "x" }],
      ),
    {
      clusterId: "c1",
      env: [{ name: "TOKEN", value: "", secret: true }],
      values: [{ name: "TOKEN", value: "x" }],
    },
  ],
])("%s gets exactly its arguments", async (cmd, run, args) => {
  const backend = mockBackend({ [cmd]: () => null });
  await run();
  expect(backend.calls).toEqual([{ cmd, args }]);
});

test("resource_graph_subscribe gets the cluster, the namespaces and a channel, and gives the id", async () => {
  const events: GraphEvent[] = [];
  const backend = mockBackend({ resource_graph_subscribe: () => "g1" });
  await expect(
    api.resourceGraphSubscribe("c1", ["shop"], (event) => events.push(event)),
  ).resolves.toBe("g1");
  const sent = backend.callsTo("resource_graph_subscribe")[0];
  expect(sent).toMatchObject({ clusterId: "c1", namespaces: ["shop"] });
  const channel = sent?.onEvent as Channel<GraphEvent>;
  expect(channel).toBeInstanceOf(Channel);
  channel.onmessage({ type: "failure", message: "boom" });
  expect(events).toEqual([{ type: "failure", message: "boom" }]);
});

test("resource_graph_subscribe sends null for every namespace", async () => {
  const backend = mockBackend({ resource_graph_subscribe: () => "g1" });
  await api.resourceGraphSubscribe("c1", null, () => {});
  expect(backend.callsTo("resource_graph_subscribe")[0]?.namespaces).toBeNull();
});

test("resource_graph_unsubscribe names the subscription", async () => {
  const backend = mockBackend({ resource_graph_unsubscribe: () => null });
  await api.resourceGraphUnsubscribe("g1");
  expect(backend.calls).toEqual([
    { cmd: "resource_graph_unsubscribe", args: { subscriptionId: "g1" } },
  ]);
});

test("node_topology_subscribe gets the cluster and a channel, and gives the id", async () => {
  const events: TopologyEvent[] = [];
  const backend = mockBackend({ node_topology_subscribe: () => "t1" });
  await expect(
    api.nodeTopologySubscribe("c1", (event) => events.push(event)),
  ).resolves.toBe("t1");
  const sent = backend.callsTo("node_topology_subscribe")[0];
  expect(Object.keys(sent ?? {}).sort()).toEqual(["clusterId", "onEvent"]);
  expect(sent?.clusterId).toBe("c1");
  const channel = sent?.onEvent as Channel<TopologyEvent>;
  expect(channel).toBeInstanceOf(Channel);
  channel.onmessage({ type: "failure", message: "boom" });
  expect(events).toEqual([{ type: "failure", message: "boom" }]);
});

test("node_topology_unsubscribe names the subscription", async () => {
  const backend = mockBackend({ node_topology_unsubscribe: () => null });
  await api.nodeTopologyUnsubscribe("t1");
  expect(backend.calls).toEqual([
    { cmd: "node_topology_unsubscribe", args: { subscriptionId: "t1" } },
  ]);
});

test("network_reachability_subscribe gets the cluster, the namespace and a channel, and gives the id", async () => {
  const events: ReachEvent[] = [];
  const backend = mockBackend({ network_reachability_subscribe: () => "r1" });
  await expect(
    api.networkReachabilitySubscribe("c1", "payments", (event) =>
      events.push(event),
    ),
  ).resolves.toBe("r1");
  const sent = backend.callsTo("network_reachability_subscribe")[0];
  expect(Object.keys(sent ?? {}).sort()).toEqual([
    "clusterId",
    "namespace",
    "onEvent",
  ]);
  expect([sent?.clusterId, sent?.namespace]).toEqual(["c1", "payments"]);
  const channel = sent?.onEvent as Channel<ReachEvent>;
  expect(channel).toBeInstanceOf(Channel);
  channel.onmessage({ type: "failure", message: "boom" });
  expect(events).toEqual([{ type: "failure", message: "boom" }]);
});

test("network_reachability_unsubscribe names the subscription", async () => {
  const backend = mockBackend({ network_reachability_unsubscribe: () => null });
  await api.networkReachabilityUnsubscribe("r1");
  expect(backend.calls).toEqual([
    { cmd: "network_reachability_unsubscribe", args: { subscriptionId: "r1" } },
  ]);
});

const POD_REF: ResourceRef = {
  group: "",
  version: "v1",
  plural: "pods",
  kind: "Pod",
  namespaced: true,
};

test("resources_subscribe_object gets the object and a channel, and gives the id", async () => {
  const events: WatchEvent[] = [];
  const backend = mockBackend({ resources_subscribe_object: () => "watch-9" });
  await expect(
    api.resourcesSubscribeObject("c1", POD_REF, "shop", "web-1", (event) =>
      events.push(event),
    ),
  ).resolves.toBe("watch-9");
  const sent = backend.callsTo("resources_subscribe_object")[0];
  expect(sent).toMatchObject({
    clusterId: "c1",
    resource: POD_REF,
    namespace: "shop",
    name: "web-1",
  });
  const channel = sent?.onEvent as Channel<WatchEvent>;
  expect(channel).toBeInstanceOf(Channel);
  channel.onmessage({ type: "snapshot", items: [] });
  expect(events).toEqual([{ type: "snapshot", items: [] }]);
});

test("resources_subscribe_object sends null for a cluster-scoped object", async () => {
  const backend = mockBackend({ resources_subscribe_object: () => "watch-9" });
  await api.resourcesSubscribeObject(
    "c1",
    { ...POD_REF, plural: "nodes", kind: "Node", namespaced: false },
    null,
    "worker-1",
    () => {},
  );
  expect(
    backend.callsTo("resources_subscribe_object")[0]?.namespace,
  ).toBeNull();
});

test("resources_subscribe_node_pods gets the node and a channel, and gives the id", async () => {
  const events: WatchEvent[] = [];
  const backend = mockBackend({
    resources_subscribe_node_pods: () => "watch-3",
  });
  await expect(
    api.resourcesSubscribeNodePods("c1", "worker-1", (event) =>
      events.push(event),
    ),
  ).resolves.toBe("watch-3");
  const sent = backend.callsTo("resources_subscribe_node_pods")[0];
  expect(sent).toMatchObject({ clusterId: "c1", node: "worker-1" });
  const channel = sent?.onEvent as Channel<WatchEvent>;
  expect(channel).toBeInstanceOf(Channel);
  channel.onmessage({ type: "snapshot", items: [] });
  expect(events).toEqual([{ type: "snapshot", items: [] }]);
});

const LAYOUT: WindowLayout = {
  label: "window-2",
  bounds: null,
  panes: [
    {
      id: "pane-1",
      width: 1,
      selected: "tab-1",
      tabs: [{ id: "tab-1", pinned: false, history: ["/catalog"], index: 0 }],
    },
  ],
  focusedPane: 0,
};

test.each<[string, () => Promise<unknown>, Record<string, unknown>]>([
  ["catalog_folders", () => api.catalogFolders(), {}],
  [
    "catalog_folder_create",
    () => api.catalogFolderCreate("folder-1", "eu"),
    { parent: "folder-1", name: "eu" },
  ],
  [
    "catalog_folder_create",
    () => api.catalogFolderCreate(null, "prod"),
    { parent: null, name: "prod" },
  ],
  [
    "catalog_folder_rename",
    () => api.catalogFolderRename("folder-1", "staging"),
    { id: "folder-1", name: "staging" },
  ],
  [
    "catalog_folder_move",
    () => api.catalogFolderMove("folder-2", null),
    { id: "folder-2", parent: null },
  ],
  [
    "catalog_folder_delete",
    () => api.catalogFolderDelete("folder-2"),
    { id: "folder-2" },
  ],
  [
    "catalog_cluster_place",
    () => api.catalogClusterPlace("c1", "folder-1"),
    { cluster: "c1", folder: "folder-1" },
  ],
  ["window_layout_get", () => api.windowLayoutGet(), {}],
  ["window_layout_set", () => api.windowLayoutSet(LAYOUT), { layout: LAYOUT }],
  ["windows_list", () => api.windowsList(), {}],
  ["window_flushed", () => api.windowFlushed(), {}],
  [
    "window_tab_move",
    () => api.windowTabMove("tab-1", { kind: "window", label: "main" }),
    { tabId: "tab-1", target: { kind: "window", label: "main" } },
  ],
  [
    "window_tab_move",
    () => api.windowTabMove("tab-1", { kind: "newWindow", x: 40, y: -8 }),
    { tabId: "tab-1", target: { kind: "newWindow", x: 40, y: -8 } },
  ],
  [
    "window_tab_drop",
    () => api.windowTabDrop("tab-1", 1210.5, 88),
    { tabId: "tab-1", screenX: 1210.5, screenY: 88 },
  ],
])(
  "folders and windows: %s gets exactly its arguments",
  async (cmd, run, args) => {
    const backend = mockBackend({ [cmd]: () => null });
    await run();
    expect(backend.calls).toEqual([{ cmd, args }]);
  },
);

test("a move between windows gives the core's outcome", async () => {
  const outcome: MoveOutcome = {
    target: "window-2",
    created: true,
    sourceEmpty: false,
  };
  mockBackend({ window_tab_move: () => outcome });
  await expect(
    api.windowTabMove("tab-1", { kind: "newWindow", x: 0, y: 0 }),
  ).resolves.toEqual(outcome);
});

test("the exec consent calls name the cluster and the request", async () => {
  const ipc = mockBackend({
    cluster_exec_request: () => ({ requestId: 7 }),
    cluster_exec_request_details: () => ({ args: [], env: [] }),
    cluster_exec_allow: () => null,
    cluster_exec_forget: () => null,
  });

  await api.clusterExecRequest("c1");
  await api.clusterExecRequestDetails("c1", 7);
  await api.clusterExecAllow("c1", 7);
  await api.clusterExecForget("c1");

  expect(ipc.calls).toEqual([
    { cmd: "cluster_exec_request", args: { id: "c1" } },
    { cmd: "cluster_exec_request_details", args: { id: "c1", requestId: 7 } },
    { cmd: "cluster_exec_allow", args: { id: "c1", requestId: 7 } },
    { cmd: "cluster_exec_forget", args: { id: "c1" } },
  ]);
});

const SCOPE: ChatScope = { clusters: ["c1"], global: false };
const OBJECT: ObjectRef = {
  cluster: "c1",
  kind: "Deployment",
  namespace: "shop",
  name: "web",
};

test.each<[string, () => Promise<unknown>, Record<string, unknown>]>([
  ["agents_status", () => api.agentsStatus(), {}],
  ["agent_probe", () => api.agentProbe("claude"), { id: "claude" }],
  [
    "agent_custom_add",
    () => api.agentCustomAdd("Fake", "/opt/fake/agent --acp"),
    { name: "Fake", command: "/opt/fake/agent --acp" },
  ],
  [
    "agent_custom_remove",
    () => api.agentCustomRemove("custom-0a1b2c3d"),
    { id: "custom-0a1b2c3d" },
  ],
  ["agent_default_set", () => api.agentDefaultSet("codex"), { id: "codex" }],
  ["agent_prefs", () => api.agentPrefs(), {}],
  [
    "cluster_agent_changes_set",
    () => api.clusterAgentChangesSet("c1", "readOnly"),
    { id: "c1", changes: "readOnly" },
  ],
  [
    "cluster_agent_settings",
    () => api.clusterAgentSettings("c1"),
    { id: "c1" },
  ],
  [
    "chat_prompt",
    () => api.chatPrompt("a1b2c3d4", "Why is web restarting?", OBJECT),
    {
      chatId: "a1b2c3d4",
      text: "Why is web restarting?",
      object: OBJECT,
      tab: null,
    },
  ],
  [
    "chat_prompt",
    () => api.chatPrompt("a1b2c3d4", "And now?", null),
    { chatId: "a1b2c3d4", text: "And now?", object: null, tab: null },
  ],
  ["chat_stop", () => api.chatStop("a1b2c3d4"), { chatId: "a1b2c3d4" }],
  ["chat_close", () => api.chatClose("a1b2c3d4"), { chatId: "a1b2c3d4" }],
  [
    "chat_permission",
    () => api.chatPermission("a1b2c3d4", "p1", "allow_once"),
    { chatId: "a1b2c3d4", cardId: "p1", optionId: "allow_once" },
  ],
  [
    "chat_answer",
    () => api.chatAnswer("a1b2c3d4", "change-1", "approveForChat"),
    { chatId: "a1b2c3d4", cardId: "change-1", answer: "approveForChat" },
  ],
  [
    "chat_command_stop",
    () => api.chatCommandStop("a1b2c3d4", "change-1"),
    { chatId: "a1b2c3d4", cardId: "change-1" },
  ],
  [
    "chat_undo_standing",
    () => api.chatUndoStanding("a1b2c3d4", "c1"),
    { chatId: "a1b2c3d4", clusterId: "c1" },
  ],
  ["chat_list", () => api.chatList(SCOPE), { scope: SCOPE }],
  ["chat_get", () => api.chatGet("a1b2c3d4"), { id: "a1b2c3d4" }],
])(
  "agents and chats: %s gets exactly its arguments",
  async (cmd, run, args) => {
    const backend = mockBackend({ [cmd]: () => null });
    await run();
    expect(backend.calls).toEqual([{ cmd, args }]);
  },
);

test("chat_start gets the scope, the agent, the chat to continue and a channel, and gives the chat", async () => {
  const events: ChatEvent[] = [];
  const info = { chatId: "a1b2c3d4", agent: "claude", canLoad: true };
  const backend = mockBackend({ chat_start: () => info });
  await expect(
    api.chatStart(SCOPE, "claude", null, (event) => events.push(event)),
  ).resolves.toEqual(info);
  const { onEvent, ...rest } = backend.callsTo("chat_start")[0] ?? {};
  expect(rest).toEqual({ scope: SCOPE, agent: "claude", continueChat: null });
  const channel = onEvent as Channel<ChatEvent>;
  expect(channel).toBeInstanceOf(Channel);
  channel.onmessage({ type: "working", working: true });
  channel.onmessage({ type: "closed", reason: null });
  expect(events).toEqual([
    { type: "working", working: true },
    { type: "closed", reason: null },
  ]);
});

test("a cloud sign-in hands its events over and the wrappers send camelCase arguments", async () => {
  const seen: CloudRunEvent[] = [];
  const backend = mockBackend({
    cloud_sign_in: () => "cloud-run-1",
    cloud_aws_roles: () => ["ReadOnly"],
    cloud_import_add: () => [],
  });
  await expect(
    api.cloudSignIn({ kind: "awsSession", name: "corp" }, (event) =>
      seen.push(event),
    ),
  ).resolves.toBe("cloud-run-1");
  const sent = backend.callsTo("cloud_sign_in")[0] ?? {};
  expect(sent.target).toEqual({ kind: "awsSession", name: "corp" });
  const onEvent = sent.onEvent as Channel<CloudRunEvent>;
  onEvent.onmessage({ type: "line", text: "Then enter the code:" });
  onEvent.onmessage({ type: "finished", ok: true, message: null });
  expect(seen).toEqual([
    { type: "line", text: "Then enter the code:" },
    { type: "finished", ok: true, message: null },
  ]);
  await api.cloudAwsRoles("corp", "111122223333");
  expect(backend.callsTo("cloud_aws_roles")[0]).toEqual({
    session: "corp",
    accountId: "111122223333",
  });
  await api.cloudImportAdd([{ prepareId: "p1", contextName: "prod/web" }]);
  expect(backend.callsTo("cloud_import_add")[0]).toEqual({
    items: [{ prepareId: "p1", contextName: "prod/web" }],
  });
});

test("the Azure wrappers send what core reads", async () => {
  const subscription: AzureSubscription = {
    id: "0b1f6471-1bf0-4dda-aec3-111122223333",
    name: "Prod",
    tenantId: "00000000-0000-0000-0000-0000000000cc",
    isDefault: true,
  };
  const backend = mockBackend({
    cloud_azure_subscriptions: () => [subscription],
    cloud_sign_in_status: () => ({
      signedIn: true,
      expiresAt: null,
      account: "dev@example.com",
    }),
    cloud_discover: () => ({ clusters: [], failures: [] }),
  });
  await expect(api.cloudAzureSubscriptions()).resolves.toEqual([subscription]);
  expect(backend.callsTo("cloud_azure_subscriptions")).toHaveLength(1);
  await api.cloudSignInStatus({ kind: "azure" });
  expect(backend.callsTo("cloud_sign_in_status")[0]).toEqual({
    target: { kind: "azure" },
  });
  const request = {
    provider: "azure" as const,
    subscriptions: [{ id: subscription.id, name: "Prod" }],
  };
  await api.cloudDiscover(request);
  expect(backend.callsTo("cloud_discover")[0]).toEqual({ request });
});

test("the Google Cloud wrappers send what core reads", async () => {
  const work: GcpConfiguration = {
    name: "work",
    isActive: false,
    account: "dev@example.com",
    project: "my-proj",
  };
  const backend = mockBackend({
    cloud_gcp_configurations: () => [work],
    cloud_gcp_configuration_create: () => [work],
    cloud_gcp_projects: () => [{ id: "my-proj", name: "My project" }],
    cloud_install_plugin: () => "cloud-run-2",
    cloud_discover: () => ({ clusters: [], failures: [] }),
  });
  await expect(api.cloudGcpConfigurations()).resolves.toEqual([work]);
  await api.cloudGcpConfigurationCreate("work");
  expect(backend.callsTo("cloud_gcp_configuration_create")[0]).toEqual({
    name: "work",
  });
  await expect(api.cloudGcpProjects("work")).resolves.toEqual([
    { id: "my-proj", name: "My project" },
  ]);
  expect(backend.callsTo("cloud_gcp_projects")[0]).toEqual({
    configuration: "work",
  });
  const seen: CloudRunEvent[] = [];
  await expect(
    api.cloudInstallPlugin("gkeGcloudAuthPlugin", (event) => seen.push(event)),
  ).resolves.toBe("cloud-run-2");
  const sent = backend.callsTo("cloud_install_plugin")[0] ?? {};
  expect(sent.tool).toBe("gkeGcloudAuthPlugin");
  (sent.onEvent as Channel<CloudRunEvent>).onmessage({
    type: "finished",
    ok: true,
    message: null,
  });
  expect(seen).toEqual([{ type: "finished", ok: true, message: null }]);
  const request = {
    provider: "gcp" as const,
    configuration: "work",
    projects: ["my-proj"],
  };
  await api.cloudDiscover(request);
  expect(backend.callsTo("cloud_discover")[0]).toEqual({ request });
});
