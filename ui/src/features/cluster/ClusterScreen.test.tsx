import type { Channel } from "@tauri-apps/api/core";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { beforeEach, expect, test } from "vitest";
import { TabView } from "../../app/tabs/TabView";
import type { CloudRunEvent } from "../../ipc/generated/CloudRunEvent";
import type { ConnectionLogEntry } from "../../ipc/generated/ConnectionLogEntry";
import type { ConnectionState } from "../../ipc/generated/ConnectionState";
import type { SignInPrompt } from "../../ipc/generated/SignInPrompt";
import { resetCatalogForTest, useCatalog } from "../../stores/catalog";
import {
  resetExecConsentForTest,
  useExecConsent,
} from "../../stores/execConsent";
import { resetMetricsForTest } from "../../stores/metrics";
import { resetTopologyForTest } from "../../stores/topology";
import {
  resetWindowLayoutForTest,
  useWindowLayout,
} from "../../stores/windowLayout";
import { clusterEntry, emitEvent, mockBackend } from "../../test/ipc";
import { noProvider } from "../../test/metrics";
import { ClusterOverview } from "./ClusterHome";
import { ClusterScreen } from "./ClusterScreen";

const INFO = {
  version: "v1.31.0",
  distribution: "kind",
  nodeCount: 1,
  namespaces: ["default", "kube-system"],
  namespacesRestricted: false,
  isAdmin: true,
};

async function show(
  state: ConnectionState,
  over: Record<string, (args: never) => unknown> = {},
  id = "id-x",
) {
  const ipc = mockBackend({
    catalog_list: () => [clusterEntry({ id: "id-x", name: "x", state })],
    catalog_warnings: () => [],
    hotbar_get: () => [],
    cluster_log: () => [],
    cluster_connect: () => ({ status: "connecting" }),
    cluster_disconnect: () => null,
    resources_discover: () => [],
    metrics_provider: () => noProvider("setting"),
    node_topology_subscribe: () => "t1",
    node_topology_unsubscribe: () => null,
    ui_state_get: () => null,
    ui_state_set: () => null,
    ...over,
  });
  await useCatalog.getState().init();
  render(
    <MemoryRouter initialEntries={[`/cluster/${id}`]}>
      <Routes>
        <Route path="/cluster/:id" element={<ClusterScreen />}>
          <Route index element={<ClusterOverview />} />
        </Route>
        <Route path="/cluster/:id/settings" element={<p>settings page</p>} />
        <Route path="/catalog" element={<p>catalog page</p>} />
        <Route path="/preferences" element={<p>preferences page</p>} />
      </Routes>
    </MemoryRouter>,
  );
  return ipc;
}

/** Shows `path` in a tab of the window, after a Catalog tab. */
async function showInTab(path: string, pinned = false) {
  const ipc = mockBackend({
    catalog_list: () => [clusterEntry({ id: "id-x", name: "x" })],
    catalog_warnings: () => [],
    hotbar_get: () => [],
    cluster_connect: () => ({ status: "connecting" }),
  });
  await useCatalog.getState().init();
  resetWindowLayoutForTest({
    label: "main",
    bounds: null,
    panes: [
      {
        id: "p1",
        width: 1,
        selected: "t1",
        tabs: [
          { id: "t1", pinned, history: [path], index: 0 },
          { id: "t0", pinned: false, history: ["/catalog"], index: 0 },
        ],
      },
    ],
    focusedPane: 0,
  });
  const tab = useWindowLayout.getState().layout.panes[0].tabs[0];
  render(<TabView tab={tab} />);
  return ipc;
}

/** What `kubelogin` prints for a device code sign-in. */
const PROMPT: SignInPrompt = {
  lines: [
    "To sign in, use a web browser to open the page https://microsoft.com/devicelogin and enter the code ABCD1234 to authenticate.",
  ],
  url: "https://microsoft.com/devicelogin",
  code: "ABCD1234",
};

function setState(state: ConnectionState) {
  return emitEvent("cluster://state", { id: "id-x", state });
}

beforeEach(() => {
  resetExecConsentForTest();
  resetCatalogForTest();
  resetTopologyForTest();
  resetMetricsForTest();
});

test("opening a disconnected cluster connects automatically", async () => {
  const ipc = await show({ status: "disconnected" });
  await waitFor(() => expect(ipc.callsTo("cluster_connect")).toHaveLength(1));
  expect(ipc.callsTo("cluster_connect")[0]).toEqual({ id: "id-x" });
});

test("shows live log lines while connecting", async () => {
  const entries: ConnectionLogEntry[] = [
    { tsMs: 1, level: "info", message: "loading kubeconfig" },
  ];
  await show({ status: "connecting" }, { cluster_log: () => [...entries] });
  const log = await screen.findByTestId("connection-log");
  await waitFor(() => expect(log.textContent).toContain("loading kubeconfig"));

  entries.push({ tsMs: 2, level: "warn", message: "dialing server" });
  await waitFor(() => expect(log.textContent).toContain("dialing server"));
});

test("failed state shows the reason, the log and Reconnect", async () => {
  const ipc = await show(
    { status: "failed", kind: "unauthorized", message: "token expired" },
    {
      cluster_log: () => [
        { tsMs: 1, level: "error", message: "401 from server" },
      ],
    },
  );
  expect(await screen.findByText("Not authorized")).toBeTruthy();
  expect(screen.getByText("token expired")).toBeTruthy();
  await waitFor(() =>
    expect(screen.getByTestId("connection-log").textContent).toContain(
      "401 from server",
    ),
  );
  expect(ipc.callsTo("cluster_connect")).toHaveLength(0);
  fireEvent.click(screen.getByTestId("cluster-reconnect"));
  await waitFor(() => expect(ipc.callsTo("cluster_connect")).toHaveLength(1));
});

test("connected state renders cluster home", async () => {
  await show({ status: "connected", info: INFO });
  expect((await screen.findByTestId("cluster-info-version")).textContent).toBe(
    "v1.31.0",
  );
  expect(screen.getByTestId("cluster-info-distribution").textContent).toBe(
    "kind",
  );
});

test("a tab whose cluster left the catalog says so, and Close closes it even pinned (P10)", async () => {
  const ipc = await showInTab("/cluster/nope", true);
  expect(
    await screen.findByText("This cluster is no longer in the catalog."),
  ).toBeTruthy();
  expect(ipc.callsTo("cluster_connect")).toEqual([]);
  fireEvent.click(screen.getByTestId("cluster-missing-close"));
  const tabs = useWindowLayout.getState().layout.panes[0].tabs;
  expect(tabs.map((t) => t.id)).toEqual(["t0"]);
});

test("a disconnect from outside the screen shows Reconnect and does not connect again", async () => {
  // The cluster was connected when the screen opened (from the hotbar), so the
  // screen made no automatic connect; the header's Disconnect is outside it.
  const ipc = await show({ status: "connected", info: INFO });
  await screen.findByTestId("cluster-info-version");

  await setState({ status: "disconnected" });

  await screen.findByTestId("cluster-reconnect");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  expect(ipc.callsTo("cluster_connect")).toHaveLength(0);
});

test("live state events update the screen", async () => {
  await show({ status: "connecting" });
  await setState({ status: "connected", info: INFO });
  expect(await screen.findByTestId("cluster-info-version")).toBeTruthy();
});

test("a connected cluster says when it cannot list namespaces", async () => {
  await show({
    status: "connected",
    info: { ...INFO, namespaces: ["team-a"], namespacesRestricted: true },
  });
  const warning = await screen.findByTestId("cluster-namespaces-warning");
  expect(warning.textContent).toContain("team-a");
  expect(screen.getByTestId("cluster-info-namespaces").textContent).toBe(
    "Restricted",
  );
});

test("the namespace warning offers the cluster settings, and its text is unchanged", async () => {
  await show({
    status: "connected",
    info: { ...INFO, namespaces: ["team-a"], namespacesRestricted: true },
  });
  const warning = await screen.findByTestId("cluster-namespaces-warning");
  expect(warning.textContent).toBe(
    "You may not list this cluster's namespaces, so only these are used: team-a.",
  );
  fireEvent.click(screen.getByTestId("cluster-namespaces-settings"));
  expect(await screen.findByText("settings page")).toBeTruthy();
});

test("the connected Overview shows the Metrics section below the facts", async () => {
  const ipc = await show({ status: "connected", info: INFO });
  const section = await screen.findByTestId("overview-metrics");
  expect(section.querySelector("h2")?.textContent).toBe("Metrics");
  await waitFor(() =>
    expect(screen.getByTestId("metrics-note").textContent).toContain(
      "Metrics are off: the metrics provider is None in the cluster settings.",
    ),
  );
  expect(ipc.callsTo("metrics_provider")).toEqual([
    { clusterId: "id-x", refresh: false },
  ]);
  expect(screen.queryByTestId("overview-gauges")).toBeNull();
});

test("no namespace warning when namespaces can be listed", async () => {
  await show({ status: "connected", info: INFO });
  await screen.findByTestId("cluster-info-namespaces");
  expect(screen.queryByTestId("cluster-namespaces-warning")).toBeNull();
});

test("a connect that waits for permission offers to review it", async () => {
  const notAllowed = {
    status: "failed",
    kind: "execNotAllowed",
    message:
      'This kubeconfig runs "aws" to get credentials, and you have not allowed that yet.',
  } as const;
  const ipc = await show(notAllowed, { cluster_connect: () => notAllowed });

  expect(await screen.findByText("Permission needed")).toBeTruthy();
  expect(screen.getByText(notAllowed.message)).toBeTruthy();
  expect(screen.queryByTestId("cluster-reconnect")).toBeNull();
  const review = screen.getByTestId("cluster-review-exec");
  expect(review.textContent).toBe("Review and allow");

  fireEvent.click(review);

  await waitFor(() => expect(ipc.callsTo("cluster_connect")).toHaveLength(1));
  await waitFor(() => expect(useExecConsent.getState().clusterId).toBe("id-x"));
});

test("an expired sign-in says to sign in again and reconnect", async () => {
  const expired = {
    status: "failed",
    kind: "signInRequired",
    message:
      'auth plugin "aws" failed with status 255: Error when retrieving token from sso: Token has expired and refresh failed',
  } as const;
  const ipc = await show(expired, { cluster_cloud_sign_in_target: () => null });

  expect(await screen.findByText("Sign-in needed")).toBeTruthy();
  expect(screen.getByText(expired.message)).toBeTruthy();
  expect((await screen.findByTestId("cluster-sign-in-hint")).textContent).toBe(
    "The credential plugin failed, which usually means its sign-in expired. It does not run again until you reconnect. Sign in again with the tool that set up this kubeconfig, then reconnect.",
  );
  // Nothing runs the plugin again on its own.
  expect(ipc.callsTo("cluster_connect")).toHaveLength(0);
  fireEvent.click(screen.getByTestId("cluster-reconnect"));
  await waitFor(() => expect(ipc.callsTo("cluster_connect")).toHaveLength(1));
});

test("a connect the tunnel failed offers the tunnel settings", async () => {
  const failed = {
    status: "failed",
    kind: "tunnel",
    message:
      'Tunnel "corp": the proxy answered 407 Proxy Authentication Required',
  } as const;
  await show(failed);

  expect(await screen.findByText("Cannot open the tunnel")).toBeTruthy();
  expect(screen.getByText(failed.message)).toBeTruthy();
  expect(screen.getByTestId("cluster-reconnect")).toBeTruthy();
  fireEvent.click(screen.getByTestId("cluster-tunnel-settings"));
  expect(await screen.findByText("preferences page")).toBeTruthy();
});

test("other failures offer no tunnel settings", async () => {
  await show({
    status: "failed",
    kind: "unreachable",
    message: "connection refused",
  });
  await screen.findByText("Cannot reach the cluster");
  expect(screen.queryByTestId("cluster-tunnel-settings")).toBeNull();
});

test("while connecting, the plugin's sign-in page opens in the browser and its code can be copied", async () => {
  const ipc = await show(
    { status: "connecting" },
    { cluster_sign_in: () => PROMPT, open_external: () => null },
  );

  const prompt = await screen.findByTestId("cluster-sign-in-prompt");
  expect(prompt.textContent).toContain("enter the code ABCD1234");
  expect(screen.getByTestId("cluster-sign-in-code").textContent).toBe(
    "ABCD1234",
  );
  expect(screen.getByRole("button", { name: "Copy code" })).toBeTruthy();
  expect(ipc.callsTo("cluster_sign_in")[0]).toEqual({ id: "id-x" });
  fireEvent.click(screen.getByTestId("cluster-sign-in-open"));
  await waitFor(() =>
    expect(ipc.callsTo("open_external")).toEqual([
      { url: "https://microsoft.com/devicelogin" },
    ]),
  );
});

test("the sign-in prompt follows the plugin's events and goes when it ends", async () => {
  const ipc = await show(
    { status: "connecting" },
    { cluster_sign_in: () => null },
  );
  await waitFor(() => expect(ipc.callsTo("cluster_sign_in")).toHaveLength(1));
  expect(screen.queryByTestId("cluster-sign-in-prompt")).toBeNull();

  await emitEvent("cluster://sign-in", { id: "id-x", prompt: PROMPT });
  expect(await screen.findByTestId("cluster-sign-in-prompt")).toBeTruthy();
  await emitEvent("cluster://sign-in", { id: "id-other", prompt: null });
  expect(screen.getByTestId("cluster-sign-in-prompt")).toBeTruthy();

  await emitEvent("cluster://sign-in", { id: "id-x", prompt: null });
  await waitFor(() =>
    expect(screen.queryByTestId("cluster-sign-in-prompt")).toBeNull(),
  );
});

test("a prompt without a page the app may open shows its lines only", async () => {
  await show(
    { status: "connecting" },
    {
      cluster_sign_in: () => ({
        lines: ["Open http://login.example.com/device to sign in"],
        url: null,
        code: null,
      }),
    },
  );

  const prompt = await screen.findByTestId("cluster-sign-in-prompt");
  expect(prompt.textContent).toContain("http://login.example.com/device");
  expect(screen.queryByTestId("cluster-sign-in-open")).toBeNull();
  expect(screen.queryByTestId("cluster-sign-in-code")).toBeNull();
});

const EXPIRED = {
  status: "failed",
  kind: "signInRequired",
  message:
    'auth plugin "aws" failed with status 255: Error when retrieving token from sso: Token has expired and refresh failed',
} as const;

const AWS_SIGN_IN = {
  tool: "aws",
  display: "aws sso login --profile prod-admin",
  account: null,
  toolFound: true,
  installUrl:
    "https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html",
} as const;

test("a recognised plugin offers Sign in again and streams the run", async () => {
  let channel: Channel<CloudRunEvent> | undefined;
  const ipc = await show(EXPIRED, {
    cluster_cloud_sign_in_target: () => AWS_SIGN_IN,
    cluster_cloud_sign_in: (args: { onEvent: Channel<CloudRunEvent> }) => {
      channel = args.onEvent;
      return "run-1";
    },
  });
  expect(
    (await screen.findByTestId("cluster-cloud-sign-in-command")).textContent,
  ).toBe("aws sso login --profile prod-admin");
  expect(screen.queryByTestId("cluster-cloud-sign-in-account")).toBeNull();
  expect(screen.queryByTestId("cluster-sign-in-hint")).toBeNull();
  expect(ipc.callsTo("cluster_cloud_sign_in_target")[0]).toEqual({
    id: "id-x",
  });
  fireEvent.click(screen.getByTestId("cluster-cloud-sign-in"));
  await waitFor(() => expect(channel).toBeDefined());
  expect(ipc.callsTo("cluster_cloud_sign_in")[0]?.id).toBe("id-x");
  expect(screen.getByTestId("cluster-cloud-sign-in-lines").textContent).toBe(
    "Running aws sso login --profile prod-admin",
  );
  await act(async () => channel?.onmessage({ type: "prompt", prompt: PROMPT }));
  expect(screen.getByTestId("cluster-sign-in-prompt")).toBeTruthy();
  expect(screen.getByTestId("cluster-cloud-sign-in-cancel")).toBeTruthy();
  await act(async () =>
    channel?.onmessage({
      type: "finished",
      ok: false,
      message: "Error: the token was refused",
    }),
  );
  expect(screen.getByText("Error: the token was refused")).toBeTruthy();
  expect(screen.getByTestId("cluster-cloud-sign-in")).toBeTruthy();
  // Nothing reconnects on a failed sign-in.
  expect(ipc.callsTo("cluster_connect")).toHaveLength(0);
});

test("Cancel sign-in stops the cluster's run", async () => {
  const ipc = await show(EXPIRED, {
    cluster_cloud_sign_in_target: () => AWS_SIGN_IN,
    cluster_cloud_sign_in: () => "run-1",
    cloud_run_cancel: () => null,
  });
  fireEvent.click(await screen.findByTestId("cluster-cloud-sign-in"));
  fireEvent.click(await screen.findByTestId("cluster-cloud-sign-in-cancel"));
  await waitFor(() =>
    expect(ipc.callsTo("cloud_run_cancel")[0]).toEqual({ runId: "run-1" }),
  );
});

test("a recognised plugin whose tool is missing names it and links the install guide", async () => {
  const ipc = await show(EXPIRED, {
    cluster_cloud_sign_in_target: () => ({
      tool: "az",
      display: "az login",
      toolFound: false,
      installUrl: "https://learn.microsoft.com/cli/azure/install-azure-cli",
    }),
    open_external: () => null,
  });
  expect(
    (await screen.findByTestId("cluster-cloud-tool-missing")).textContent,
  ).toBe("az was not found on the PATH.");
  expect(screen.queryByTestId("cluster-cloud-sign-in")).toBeNull();
  expect(screen.queryByTestId("cluster-sign-in-hint")).toBeNull();
  fireEvent.click(screen.getByTestId("cluster-cloud-install"));
  await waitFor(() =>
    expect(ipc.callsTo("open_external")[0]).toEqual({
      url: "https://learn.microsoft.com/cli/azure/install-azure-cli",
    }),
  );
});

test("a failed target call keeps the plain hint", async () => {
  await show(EXPIRED, {
    cluster_cloud_sign_in_target: () => {
      throw new Error("no such cluster");
    },
  });
  expect(await screen.findByTestId("cluster-sign-in-hint")).toBeTruthy();
  expect(screen.queryByTestId("cluster-cloud-sign-in")).toBeNull();
});

test("Sign in again for a GKE cluster names the account it signs in as", async () => {
  await show(
    {
      ...EXPIRED,
      message:
        "print credential failed with error: failed to retrieve access token: failure while executing gcloud, with args [config config-helper --format=json --account=dev@example.com]: exit status 1",
    },
    {
      cluster_cloud_sign_in_target: () => ({
        tool: "gcloud",
        display: "gcloud auth login --force dev@example.com",
        account: "dev@example.com",
        toolFound: true,
        installUrl: "https://cloud.google.com/sdk/docs/install",
      }),
    },
  );
  expect(
    (await screen.findByTestId("cluster-cloud-sign-in-account")).textContent,
  ).toBe(
    "This cluster signs in as dev@example.com. Sign in with that account.",
  );
  // The exact command core runs (plan deviation 38).
  expect(screen.getByTestId("cluster-cloud-sign-in-command").textContent).toBe(
    "gcloud auth login --force dev@example.com",
  );
});
