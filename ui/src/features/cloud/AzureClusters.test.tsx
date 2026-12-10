import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, test } from "vitest";
import type { AzureSubscription } from "../../ipc/generated/AzureSubscription";
import type { CloudCluster } from "../../ipc/generated/CloudCluster";
import {
  resetCloudWizardForTest,
  useCloudWizard,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { ClustersStep } from "./ClustersStep";

const PROD: AzureSubscription = {
  id: "0b1f6471-1bf0-4dda-aec3-111122223333",
  name: "Prod",
  tenantId: "00000000-0000-0000-0000-0000000000cc",
  isDefault: true,
};
const DEV: AzureSubscription = {
  id: "aaaaaaaa-0000-0000-0000-000000000002",
  name: "Dev",
  tenantId: PROD.tenantId,
  isDefault: false,
};
const AKS_WEB: CloudCluster = {
  provider: "azure",
  identity: `/subscriptions/${PROD.id}/resourcegroups/rg-web/providers/microsoft.containerservice/managedclusters/aks-web`,
  name: "aks-web",
  location: "westeurope",
  profile: PROD.id,
  resourceGroup: "rg-web",
  project: null,
  contextName: "Prod/aks-web",
  alreadyAdded: false,
};
const AKS_OLD: CloudCluster = {
  ...AKS_WEB,
  identity: AKS_WEB.identity.replace("aks-web", "aks-old"),
  name: "aks-old",
  contextName: "Prod/aks-old",
  alreadyAdded: true,
};

beforeEach(() => {
  resetCloudWizardForTest();
  const wizard = useCloudWizard.getState();
  wizard.openWizard();
  wizard.setProvider("azure");
  wizard.goTo(4);
});

const checkbox = (id: string) => screen.getByTestId(id) as HTMLInputElement;

test("the default subscription starts ticked, and the list names subscriptions", async () => {
  const ipc = mockBackend({
    cloud_azure_subscriptions: () => [DEV, PROD],
    cloud_discover: () => ({
      clusters: [AKS_OLD, AKS_WEB],
      failures: [
        { location: DEV.id, message: "ERROR: (AuthorizationFailed) no access" },
      ],
    }),
  });
  render(<ClustersStep onCancel={() => undefined} />);
  await screen.findByTestId(`cloud-subscription-${PROD.id}`);
  expect(checkbox(`cloud-subscription-${PROD.id}`).checked).toBe(true);
  expect(checkbox(`cloud-subscription-${DEV.id}`).checked).toBe(false);
  fireEvent.click(checkbox(`cloud-subscription-${DEV.id}`));
  fireEvent.click(screen.getByTestId("cloud-list-clusters"));
  expect(await screen.findAllByTestId("cloud-cluster-row")).toHaveLength(2);
  expect(ipc.callsTo("cloud_discover")[0]).toEqual({
    request: {
      provider: "azure",
      subscriptions: [
        { id: DEV.id, name: "Dev" },
        { id: PROD.id, name: "Prod" },
      ],
    },
  });
  expect(screen.getByRole("columnheader", { name: "Location" })).toBeTruthy();
  expect(
    screen.getByRole("columnheader", { name: "Subscription" }),
  ).toBeTruthy();
  const failure = screen.getByTestId("cloud-location-failure");
  expect(failure.textContent).toContain("Dev");
  expect(failure.textContent).toContain("AuthorizationFailed");
  expect(checkbox(`cloud-cluster-check-${AKS_OLD.identity}`).disabled).toBe(
    true,
  );
  expect(screen.getByText("Already added")).toBeTruthy();
  fireEvent.click(checkbox(`cloud-cluster-check-${AKS_WEB.identity}`));
  expect(useCloudWizard.getState().selected).toEqual([AKS_WEB]);
  fireEvent.click(screen.getByTestId("cloud-next"));
  expect(useCloudWizard.getState().step).toBe(5);
});

test("a failed subscription list retries, and an empty listing says so", async () => {
  let asked = 0;
  mockBackend({
    cloud_azure_subscriptions: () => {
      asked += 1;
      if (asked === 1) throw new Error("az account list failed.");
      return [PROD];
    },
    cloud_discover: () => ({ clusters: [], failures: [] }),
  });
  render(<ClustersStep onCancel={() => undefined} />);
  expect(
    await screen.findByText("Could not list the subscriptions"),
  ).toBeTruthy();
  expect(screen.getByText("az account list failed.")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await screen.findByTestId(`cloud-subscription-${PROD.id}`);
  fireEvent.click(screen.getByTestId("cloud-list-clusters"));
  expect(
    await screen.findByText("No AKS clusters in these subscriptions"),
  ).toBeTruthy();
  expect((screen.getByTestId("cloud-next") as HTMLButtonElement).disabled).toBe(
    true,
  );
});

test("an account with no enabled subscription cannot list clusters", async () => {
  mockBackend({ cloud_azure_subscriptions: () => [] });
  render(<ClustersStep onCancel={() => undefined} />);
  expect(await screen.findByText("No enabled subscriptions")).toBeTruthy();
  expect(
    (screen.getByTestId("cloud-list-clusters") as HTMLButtonElement).disabled,
  ).toBe(true);
});
