import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, test } from "vitest";
import type { CloudCluster } from "../../ipc/generated/CloudCluster";
import type { GcpProject } from "../../ipc/generated/GcpProject";
import {
  resetCloudWizardForTest,
  useCloudWizard,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { ClustersStep } from "./ClustersStep";

const MINE: GcpProject = { id: "my-proj", name: "My project" };
const WEB: GcpProject = { id: "web-prod", name: "web-prod" };
const GKE_WEB: CloudCluster = {
  provider: "gcp",
  identity: "projects/my-proj/locations/us-central1/clusters/gke-web",
  name: "gke-web",
  location: "us-central1",
  profile: "work",
  resourceGroup: null,
  project: "my-proj",
  contextName: "work/gke-web",
  alreadyAdded: false,
};

beforeEach(() => {
  resetCloudWizardForTest();
  const wizard = useCloudWizard.getState();
  wizard.openWizard();
  wizard.setProvider("gcp");
  wizard.setGcpConfiguration({
    name: "work",
    isActive: false,
    account: "dev@example.com",
    project: "my-proj",
  });
  wizard.goTo(4);
});

const checkbox = (id: string) => screen.getByTestId(id) as HTMLInputElement;

test("the configuration's project starts ticked, and the list names projects", async () => {
  const ipc = mockBackend({
    cloud_gcp_projects: () => [MINE, WEB],
    cloud_discover: () => ({
      clusters: [GKE_WEB],
      failures: [
        {
          location: WEB.id,
          message:
            "ERROR: (gcloud.container.clusters.list) PERMISSION_DENIED: Kubernetes Engine API has not been used in project web-prod",
        },
      ],
    }),
  });
  render(<ClustersStep onCancel={() => undefined} />);
  await screen.findByTestId("cloud-project-my-proj");
  expect(ipc.callsTo("cloud_gcp_projects")[0]).toEqual({
    configuration: "work",
  });
  expect(checkbox("cloud-project-my-proj").checked).toBe(true);
  expect(checkbox("cloud-project-web-prod").checked).toBe(false);
  expect(screen.getByText("My project (my-proj)")).toBeTruthy();
  fireEvent.click(checkbox("cloud-project-web-prod"));
  fireEvent.click(screen.getByTestId("cloud-list-clusters"));
  expect(await screen.findAllByTestId("cloud-cluster-row")).toHaveLength(1);
  expect(ipc.callsTo("cloud_discover")[0]).toEqual({
    request: {
      provider: "gcp",
      configuration: "work",
      projects: ["my-proj", "web-prod"],
    },
  });
  expect(screen.getByRole("columnheader", { name: "Location" })).toBeTruthy();
  expect(screen.getByRole("columnheader", { name: "Project" })).toBeTruthy();
  expect(screen.queryByRole("columnheader", { name: "Region" })).toBeNull();
  const row = screen.getByTestId("cloud-cluster-row");
  expect(row.textContent).toContain("us-central1");
  expect(row.textContent).toContain("My project");
  const failure = screen.getByTestId("cloud-location-failure");
  expect(failure.textContent).toContain("web-prod");
  expect(failure.textContent).toContain("PERMISSION_DENIED");
  fireEvent.click(checkbox(`cloud-cluster-check-${GKE_WEB.identity}`));
  expect(useCloudWizard.getState().selected).toEqual([GKE_WEB]);
  fireEvent.click(screen.getByTestId("cloud-next"));
  expect(useCloudWizard.getState().step).toBe(5);
});

test("a failed project list retries, and no project ticked lists nothing", async () => {
  let asked = 0;
  mockBackend({
    cloud_gcp_projects: () => {
      asked += 1;
      if (asked === 1)
        throw new Error(
          "gcloud has no configuration named work. Pick another one, or create it again.",
        );
      return [WEB];
    },
    cloud_discover: () => ({ clusters: [], failures: [] }),
  });
  render(<ClustersStep onCancel={() => undefined} />);
  expect(await screen.findByText("Could not list the projects")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await screen.findByTestId("cloud-project-web-prod");
  // The configuration's project is not in the list, so nothing starts ticked.
  expect(checkbox("cloud-project-web-prod").checked).toBe(false);
  expect(
    (screen.getByTestId("cloud-list-clusters") as HTMLButtonElement).disabled,
  ).toBe(true);
  fireEvent.click(checkbox("cloud-project-web-prod"));
  fireEvent.click(screen.getByTestId("cloud-list-clusters"));
  expect(
    await screen.findByText("No GKE clusters in these projects"),
  ).toBeTruthy();
});

test("an account with no active project says so", async () => {
  mockBackend({ cloud_gcp_projects: () => [] });
  render(<ClustersStep onCancel={() => undefined} />);
  expect(await screen.findByText("No active projects")).toBeTruthy();
});
