import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { beforeEach, expect, test, vi } from "vitest";
import type { ClusterTools } from "../../ipc/generated/ClusterTools";
import type { ManagedVersion } from "../../ipc/generated/ManagedVersion";
import type { ToolChoice } from "../../ipc/generated/ToolChoice";
import { resetHelmForTest, useHelm } from "../../stores/helm";
import { flush, mockBackend } from "../../test/ipc";
import { ClusterToolsSection } from "./ClusterToolsSection";

const version = (over: Partial<ManagedVersion>): ManagedVersion => ({
  tool: "kubectl",
  version: "v1.29.15",
  main: false,
  installed: false,
  downloading: false,
  kubeMin: 28,
  kubeMax: 30,
  ...over,
});

const VERSIONS = [
  version({
    version: "v1.37.2",
    main: true,
    installed: true,
    kubeMin: 36,
    kubeMax: 38,
  }),
  version({}),
];

const DEFAULTS: ClusterTools = {
  kubectl: { kind: "default" },
  helm: { kind: "default" },
};

beforeEach(() => {
  resetHelmForTest();
  vi.restoreAllMocks();
});

function backend() {
  return mockBackend({
    tools_status: () => [],
    tools_managed_versions: () => VERSIONS,
    tools_check_choice: (args: { tool: string; choice: ToolChoice }) =>
      args.choice.kind === "managed"
        ? {
            source: "managed",
            path: null,
            version: args.choice.version,
            problem: `${args.tool} ${args.choice.version} is not downloaded. Download it in this cluster's settings.`,
          }
        : { source: "managed", path: "/m", version: "v1.37.2", problem: null },
  });
}

function show(tools: ClusterTools, onChange = vi.fn()) {
  return {
    onChange,
    ...render(
      <ClusterToolsSection
        tools={tools}
        onChange={onChange}
        clusterVersion="v1.29.4"
        errors={{}}
      />,
    ),
  };
}

async function settle() {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 350));
    await flush();
  });
}

test("lists the managed versions and warns when the default does not fit the cluster", async () => {
  backend();
  show(DEFAULTS);
  await settle();
  expect(
    (await screen.findByTestId("settings-tool-kubectl-hint")).textContent,
  ).toBe(
    "kubectl v1.37.2 supports clusters v1.36 to v1.38. This cluster runs v1.29.4.",
  );
  fireEvent.keyDown(screen.getByTestId("settings-tool-kubectl"), {
    key: "Enter",
  });
  const options = await screen.findAllByRole("option");
  expect(options.map((o) => o.textContent)).toContain(
    "v1.29.15 · managed · matches the cluster",
  );
});

test("choosing a version reports it, and a version not downloaded offers the download", async () => {
  backend();
  const { onChange, rerender } = show(DEFAULTS);
  await settle();
  fireEvent.keyDown(screen.getByTestId("settings-tool-kubectl"), {
    key: "Enter",
  });
  fireEvent.click(
    await screen.findByRole("option", {
      name: "v1.29.15 · managed · matches the cluster",
    }),
  );
  expect(onChange).toHaveBeenCalledWith({
    kubectl: { kind: "managed", version: "v1.29.15" },
    helm: { kind: "default" },
  });
  const download = vi.fn(() => Promise.resolve());
  useHelm.setState({ downloadVersion: download });
  rerender(
    <ClusterToolsSection
      tools={{ ...DEFAULTS, kubectl: { kind: "managed", version: "v1.29.15" } }}
      onChange={onChange}
      clusterVersion="v1.29.4"
      errors={{}}
    />,
  );
  await settle();
  await waitFor(() =>
    expect(
      screen.getByTestId("settings-tool-kubectl-status").textContent,
    ).toContain("Not downloaded"),
  );
  fireEvent.click(screen.getByTestId("settings-tool-kubectl-download"));
  expect(download).toHaveBeenCalledWith("kubectl", "v1.29.15");
});

test("Custom path shows the path field", async () => {
  backend();
  const { onChange } = show(DEFAULTS);
  await settle();
  fireEvent.keyDown(screen.getByTestId("settings-tool-kubectl"), {
    key: "Enter",
  });
  fireEvent.click(await screen.findByRole("option", { name: "Custom path…" }));
  expect(onChange).toHaveBeenCalledWith({
    kubectl: { kind: "path", path: "" },
    helm: { kind: "default" },
  });
});

test("a failed download shows its message and keeps the Download button", async () => {
  backend();
  show({ ...DEFAULTS, kubectl: { kind: "managed", version: "v1.29.15" } });
  await settle();
  act(() => {
    useHelm.setState((s) => ({
      tools: {
        ...s.tools,
        versionProgress: {
          ...s.tools.versionProgress,
          "kubectl@v1.29.15": {
            tool: "kubectl",
            version: "v1.29.15",
            phase: "failed",
            receivedBytes: 0,
            totalBytes: null,
            error: {
              code: "Internal",
              message: "connection refused",
              details: null,
            },
          },
        },
      },
    }));
  });
  await waitFor(() =>
    expect(
      screen.getByTestId("settings-tool-kubectl-failure").textContent,
    ).toBe("Could not download kubectl: connection refused"),
  );
  expect(screen.getByTestId("settings-tool-kubectl-download")).toBeTruthy();
});
