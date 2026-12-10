import type { Channel } from "@tauri-apps/api/core";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { beforeEach, expect, test } from "vitest";
import type { CloudRunEvent } from "../../ipc/generated/CloudRunEvent";
import {
  resetCloudWizardForTest,
  useCloudWizard,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { CloudWizardDialog } from "./CloudWizardDialog";

const AWS = {
  tool: "aws",
  binary: "aws",
  path: "/usr/local/bin/aws",
  version: "2.34.13",
  problem: null,
  installUrl:
    "https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html",
};

function renderWizard() {
  return render(
    <MemoryRouter>
      <CloudWizardDialog />
    </MemoryRouter>,
  );
}

beforeEach(() => {
  resetCloudWizardForTest();
  useCloudWizard.getState().openWizard();
});

test("the wizard opens on Cloud with the stepper, and done steps go back", async () => {
  mockBackend({
    cloud_tools: () => [AWS],
    cloud_aws_config: () => ({
      configPath: "/home/u/.aws/config",
      sessions: [],
      profiles: [],
      profileNames: [],
      note: null,
    }),
  });
  renderWizard();
  expect(await screen.findByTestId("cloud-wizard")).toBeTruthy();
  expect(screen.getByText("Add clusters from a cloud account")).toBeTruthy();
  expect(screen.getByTestId("cloud-step-1").getAttribute("aria-current")).toBe(
    "step",
  );
  fireEvent.click(await screen.findByTestId("cloud-next"));
  expect(await screen.findByText("No SSO sessions or profiles")).toBeTruthy();
  fireEvent.click(screen.getByTestId("cloud-step-1"));
  expect(useCloudWizard.getState().step).toBe(1);
});

test("closing during a sign-in asks first, then cancels the run", async () => {
  let channel: Channel<CloudRunEvent> | undefined;
  const ipc = mockBackend({
    cloud_sign_in_status: () => ({ signedIn: false, expiresAt: null }),
    cloud_sign_in: (args: { onEvent: Channel<CloudRunEvent> }) => {
      channel = args.onEvent;
      return "run-1";
    },
    cloud_run_cancel: () => null,
  });
  const wizard = useCloudWizard.getState();
  wizard.choose({
    kind: "session",
    session: {
      name: "corp",
      startUrl: "https://corp.awsapps.com/start",
      region: "us-east-1",
    },
  });
  wizard.goTo(3);
  renderWizard();
  fireEvent.click(await screen.findByTestId("cloud-sign-in"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  expect(channel).toBeDefined();
  fireEvent.click(screen.getByTestId("cloud-cancel"));
  expect(await screen.findByTestId("cloud-stop-confirm")).toBeTruthy();
  expect(screen.getByText("Stop the sign-in?")).toBeTruthy();
  expect(useCloudWizard.getState().open).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Stop and close" }));
  await waitFor(() =>
    expect(ipc.callsTo("cloud_run_cancel")[0]).toEqual({ runId: "run-1" }),
  );
  expect(useCloudWizard.getState().open).toBe(false);
});

test("closing during an install asks first, then cancels the run", async () => {
  const ipc = mockBackend({
    cloud_tools: () => [
      {
        tool: "gcloud",
        binary: "gcloud",
        path: "/usr/bin/gcloud",
        version: "589.0.0",
        problem: null,
        installUrl: "https://cloud.google.com/sdk/docs/install",
      },
      {
        tool: "gkeGcloudAuthPlugin",
        binary: "gke-gcloud-auth-plugin",
        path: null,
        version: null,
        problem: null,
        installUrl:
          "https://cloud.google.com/kubernetes-engine/docs/how-to/cluster-access-for-kubectl",
      },
    ],
    cloud_install_plugin: () => "run-1",
    cloud_run_cancel: () => null,
  });
  useCloudWizard.getState().setProvider("gcp");
  renderWizard();
  fireEvent.click(await screen.findByTestId("cloud-plugin-install"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  fireEvent.click(screen.getByTestId("cloud-cancel"));
  expect(await screen.findByText("Stop the install?")).toBeTruthy();
  expect(
    screen.getByText(
      "The install that is running stops, and the wizard closes.",
    ),
  ).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Stop and close" }));
  await waitFor(() =>
    expect(ipc.callsTo("cloud_run_cancel")[0]).toEqual({ runId: "run-1" }),
  );
  expect(useCloudWizard.getState().open).toBe(false);
});

test("closing on Review discards what it prepared", async () => {
  const ipc = mockBackend({
    cloud_import_prepare: () => [],
    cloud_import_discard: () => null,
  });
  useCloudWizard.getState().goTo(5);
  renderWizard();
  fireEvent.click(await screen.findByTestId("cloud-cancel"));
  await waitFor(() =>
    expect(ipc.callsTo("cloud_import_discard")).toHaveLength(1),
  );
  expect(useCloudWizard.getState().open).toBe(false);
});
