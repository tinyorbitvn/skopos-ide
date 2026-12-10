import type { Channel } from "@tauri-apps/api/core";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { beforeEach, expect, test } from "vitest";
import type { CloudRunEvent } from "../../ipc/generated/CloudRunEvent";
import type { CloudToolStatus } from "../../ipc/generated/CloudToolStatus";
import {
  resetCloudWizardForTest,
  useCloudWizard,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { CloudStep } from "./CloudStep";

const AWS: CloudToolStatus = {
  tool: "aws",
  binary: "aws",
  path: "/usr/local/bin/aws",
  version: "2.34.13",
  problem: null,
  installUrl:
    "https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html",
};

const next = () => screen.getByTestId("cloud-next") as HTMLButtonElement;

beforeEach(() => {
  resetCloudWizardForTest();
  useCloudWizard.getState().openWizard();
});

test("a found tool shows its version and the step goes on", async () => {
  const ipc = mockBackend({ cloud_tools: () => [AWS] });
  render(<CloudStep onCancel={() => undefined} />);
  expect(await screen.findByText("2.34.13")).toBeTruthy();
  expect(ipc.callsTo("cloud_tools")[0]).toEqual({ provider: "aws" });
  expect(screen.getByTestId("cloud-provider-aws")).toBeTruthy();
  fireEvent.click(next());
  expect(useCloudWizard.getState().step).toBe(2);
});

test("a missing or old tool blocks the step and links its install guide", async () => {
  let calls = 0;
  const ipc = mockBackend({
    cloud_tools: () => {
      calls += 1;
      return calls === 1
        ? [{ ...AWS, path: null, version: null }]
        : [
            {
              ...AWS,
              version: "1.29.0",
              problem: "The wizard needs AWS CLI version 2.",
            },
          ];
    },
    open_external: () => null,
  });
  render(<CloudStep onCancel={() => undefined} />);
  expect(await screen.findByText("Not found")).toBeTruthy();
  expect(next().disabled).toBe(true);
  fireEvent.click(screen.getByTestId("cloud-tool-aws-install"));
  await waitFor(() =>
    expect(ipc.callsTo("open_external")[0]).toEqual({ url: AWS.installUrl }),
  );
  fireEvent.click(screen.getByTestId("cloud-tools-recheck"));
  expect(
    await screen.findByText("The wizard needs AWS CLI version 2."),
  ).toBeTruthy();
  expect(next().disabled).toBe(true);
});

test("a failed check shows the message and retries", async () => {
  let calls = 0;
  mockBackend({
    cloud_tools: () => {
      calls += 1;
      if (calls === 1) throw new Error("could not run aws --version");
      return [AWS];
    },
  });
  render(<CloudStep onCancel={() => undefined} />);
  expect(await screen.findByText("could not run aws --version")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("2.34.13")).toBeTruthy();
});

test("Azure checks az and kubelogin", async () => {
  const az: CloudToolStatus = {
    tool: "az",
    binary: "az",
    path: "/usr/bin/az",
    version: "2.80.0",
    problem: null,
    installUrl: "https://learn.microsoft.com/en-us/cli/azure/install-azure-cli",
  };
  const kubelogin: CloudToolStatus = {
    tool: "kubelogin",
    binary: "kubelogin",
    path: null,
    version: null,
    problem: null,
    installUrl: "https://azure.github.io/kubelogin/install.html",
  };
  const ipc = mockBackend({
    cloud_tools: (args: { provider: string }) =>
      args.provider === "azure" ? [az, kubelogin] : [AWS],
  });
  render(<CloudStep onCancel={() => undefined} />);
  await screen.findByText("2.34.13");
  fireEvent.click(screen.getByRole("radio", { name: /^Azure/ }));
  expect(await screen.findByText("2.80.0")).toBeTruthy();
  const asked = ipc.callsTo("cloud_tools");
  expect(asked[asked.length - 1]).toEqual({ provider: "azure" });
  expect(useCloudWizard.getState().provider).toBe("azure");
  expect(screen.getByTestId("cloud-tool-kubelogin").textContent).toContain(
    "Not found",
  );
  expect(screen.getByTestId("cloud-tool-kubelogin-install")).toBeTruthy();
  expect(next().disabled).toBe(true);
});

const GCLOUD: CloudToolStatus = {
  tool: "gcloud",
  binary: "gcloud",
  path: "/usr/bin/gcloud",
  version: "589.0.0",
  problem: null,
  installUrl: "https://cloud.google.com/sdk/docs/install",
};

const PLUGIN: CloudToolStatus = {
  tool: "gkeGcloudAuthPlugin",
  binary: "gke-gcloud-auth-plugin",
  path: null,
  version: null,
  problem: null,
  installUrl:
    "https://cloud.google.com/kubernetes-engine/docs/how-to/cluster-access-for-kubectl",
};

/** gcloud found; the plugin missing until `installed()` is called. */
function gcpBackend() {
  let found = false;
  let channel: Channel<CloudRunEvent> | undefined;
  const ipc = mockBackend({
    cloud_tools: (args: { provider: string }) =>
      args.provider === "gcp"
        ? [
            GCLOUD,
            found
              ? {
                  ...PLUGIN,
                  path: "/usr/bin/gke-gcloud-auth-plugin",
                  version: "v0.5.10",
                }
              : PLUGIN,
          ]
        : [AWS],
    cloud_install_plugin: (args: { onEvent: Channel<CloudRunEvent> }) => {
      channel = args.onEvent;
      return "run-1";
    },
    cloud_run_cancel: () => null,
  });
  return {
    ipc,
    installed: () => {
      found = true;
    },
    send: (event: CloudRunEvent) =>
      act(() => {
        channel?.onmessage(event);
      }),
  };
}

test("Google Cloud offers to install the plugin with gcloud", async () => {
  const backend = gcpBackend();
  render(<CloudStep onCancel={() => undefined} />);
  await screen.findByText("2.34.13");
  fireEvent.click(screen.getByRole("radio", { name: /^Google Cloud/ }));
  expect(await screen.findByText("589.0.0")).toBeTruthy();
  expect(
    screen.getByText("gcloud configurations and GKE clusters"),
  ).toBeTruthy();
  expect(
    screen.getByTestId("cloud-tool-gkeGcloudAuthPlugin").textContent,
  ).toContain("Not found");
  expect(next().disabled).toBe(true);
  expect(screen.getByTestId("cloud-plugin").textContent).toContain(
    "gcloud components install gke-gcloud-auth-plugin --quiet",
  );

  fireEvent.click(screen.getByTestId("cloud-plugin-install"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  expect(backend.ipc.callsTo("cloud_install_plugin")[0]?.tool).toBe(
    "gkeGcloudAuthPlugin",
  );
  // A check now would drop the run, so it waits.
  expect(
    (screen.getByTestId("cloud-tools-recheck") as HTMLButtonElement).disabled,
  ).toBe(true);
  backend.send({
    type: "line",
    text: "Installing components from version: 589.0.0",
  });
  expect(screen.getByTestId("cloud-install-lines").textContent).toContain(
    "Installing components",
  );

  backend.installed();
  backend.send({ type: "finished", ok: true, message: null });
  expect(await screen.findByText("v0.5.10")).toBeTruthy();
  expect(useCloudWizard.getState().runId).toBeNull();
  expect(screen.queryByTestId("cloud-plugin")).toBeNull();
  expect(next().disabled).toBe(false);
});

test("a failed install shows gcloud's message and the package commands", async () => {
  const backend = gcpBackend();
  useCloudWizard.getState().setProvider("gcp");
  render(<CloudStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-plugin-install"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  // Core says a package manager owns gcloud (plan deviation 44); the UI reads no CLI text.
  backend.send({ type: "installFailed", packaged: true });
  backend.send({
    type: "finished",
    ok: false,
    message:
      "You cannot perform this action because the Google Cloud CLI component manager is disabled for this installation.",
  });
  expect(
    (await screen.findByTestId("cloud-install-error")).textContent,
  ).toContain("component manager is disabled");
  const packages = screen.getByTestId("cloud-install-packages").textContent;
  expect(packages).toContain(
    "sudo apt-get install google-cloud-cli-gke-gcloud-auth-plugin",
  );
  expect(packages).toContain(
    "sudo yum install google-cloud-cli-gke-gcloud-auth-plugin",
  );
  expect(screen.queryByTestId("cloud-install-terminal")).toBeNull();
  // No new check after a failure; the button is there to try again.
  expect(backend.ipc.callsTo("cloud_tools")).toHaveLength(1);
  expect(screen.getByTestId("cloud-plugin-install")).toBeTruthy();
  expect(useCloudWizard.getState().runId).toBeNull();
});

test("any other failed install offers the command for a terminal", async () => {
  const backend = gcpBackend();
  useCloudWizard.getState().setProvider("gcp");
  render(<CloudStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-plugin-install"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  backend.send({ type: "installFailed", packaged: false });
  backend.send({
    type: "finished",
    ok: false,
    message:
      "Cannot use bundled Python installation to update Google Cloud CLI in non-interactive mode.",
  });
  expect(
    (await screen.findByTestId("cloud-install-terminal")).textContent,
  ).toBe(
    "Or run gcloud components install gke-gcloud-auth-plugin --quiet in a terminal, then Check again.",
  );
  expect(screen.queryByTestId("cloud-install-packages")).toBeNull();
  // A new install starts clean.
  fireEvent.click(screen.getByTestId("cloud-plugin-install"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  expect(screen.queryByTestId("cloud-install-terminal")).toBeNull();
});

test("no help line after a cancel or a PATH message", async () => {
  const backend = gcpBackend();
  useCloudWizard.getState().setProvider("gcp");
  render(<CloudStep onCancel={() => undefined} />);
  // Core sends no `installFailed` for these (plan deviation 44): only the message shows.
  for (const message of [
    "The install was cancelled.",
    "gke-gcloud-auth-plugin is in /opt/google-cloud-sdk/bin, which is not on PATH. Add that folder to PATH. If you just installed it, restart SkoposIDE.",
    "gcloud components install finished, but gke-gcloud-auth-plugin is not on PATH or in /opt/google-cloud-sdk/bin. If you just installed it, restart SkoposIDE.",
  ]) {
    fireEvent.click(await screen.findByTestId("cloud-plugin-install"));
    await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
    backend.send({ type: "finished", ok: false, message });
    expect(
      (await screen.findByTestId("cloud-install-error")).textContent,
    ).toContain(message);
    expect(screen.queryByTestId("cloud-install-terminal")).toBeNull();
    expect(screen.queryByTestId("cloud-install-packages")).toBeNull();
  }
});

test("Cancel install or picking another cloud stops the install", async () => {
  const backend = gcpBackend();
  useCloudWizard.getState().setProvider("gcp");
  render(<CloudStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-plugin-install"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  fireEvent.click(screen.getByTestId("cloud-install-cancel"));
  await waitFor(() =>
    expect(backend.ipc.callsTo("cloud_run_cancel")[0]).toEqual({
      runId: "run-1",
    }),
  );
  // The run stays the wizard's until it ends; picking another cloud unmounts the panel, whose
  // run is cancelled again and released (useCloudRun's cleanup).
  fireEvent.click(screen.getByTestId("cloud-provider-aws"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBeNull());
  expect(backend.ipc.callsTo("cloud_run_cancel")).toHaveLength(2);
  expect(screen.queryByTestId("cloud-plugin")).toBeNull();
});

test("without gcloud the plugin is not offered for install", async () => {
  mockBackend({
    cloud_tools: () => [{ ...GCLOUD, path: null, version: null }, PLUGIN],
  });
  useCloudWizard.getState().setProvider("gcp");
  render(<CloudStep onCancel={() => undefined} />);
  expect(
    (await screen.findByTestId("cloud-tool-gcloud")).textContent,
  ).toContain("Not found");
  expect(screen.queryByTestId("cloud-plugin-install")).toBeNull();
  expect(
    screen.getByTestId("cloud-tool-gkeGcloudAuthPlugin-install"),
  ).toBeTruthy();
});
