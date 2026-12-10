import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, test } from "vitest";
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
