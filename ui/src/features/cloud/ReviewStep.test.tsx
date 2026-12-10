import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { beforeEach, expect, test } from "vitest";
import type { CloudCluster } from "../../ipc/generated/CloudCluster";
import type { PreparedCluster } from "../../ipc/generated/PreparedCluster";
import { resetCatalogForTest } from "../../stores/catalog";
import {
  resetCloudWizardForTest,
  useCloudWizard,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { nameProblems, ReviewStep } from "./ReviewStep";

const WEB: CloudCluster = {
  provider: "aws",
  identity: "arn:aws:eks:us-east-1:111122223333:cluster/web",
  name: "web",
  location: "us-east-1",
  profile: "prod-admin",
  resourceGroup: null,
  project: null,
  contextName: "prod-admin/web",
  alreadyAdded: false,
};
const API: CloudCluster = {
  ...WEB,
  identity: "arn:aws:eks:us-east-1:111122223333:cluster/api",
  name: "api",
  contextName: "prod-admin/api",
};
const PREPARED: PreparedCluster = {
  prepareId: "p1",
  identity: WEB.identity,
  name: "web",
  location: "us-east-1",
  contextName: "prod-admin/web",
  credential: {
    kind: "exec",
    program: "aws",
    args: [
      "--region",
      "us-east-1",
      "eks",
      "get-token",
      "--cluster-name",
      "web",
      "--output",
      "json",
    ],
    env: [{ name: "AWS_PROFILE", value: "prod-admin" }],
  },
  failure: null,
};
const API_PREPARED: PreparedCluster = {
  ...PREPARED,
  prepareId: "p2",
  identity: API.identity,
  name: "api",
  contextName: "prod-admin/api",
};
const BROKEN: PreparedCluster = {
  ...API_PREPARED,
  credential: null,
  failure: "The CLI wrote an unexpected credential command.",
};

function renderReview() {
  return render(
    <MemoryRouter initialEntries={["/catalog"]}>
      <Routes>
        <Route
          path="/catalog"
          element={<ReviewStep onCancel={() => undefined} />}
        />
        <Route path="/cluster/:id" element={<p>cluster page</p>} />
      </Routes>
    </MemoryRouter>,
  );
}

const addButton = () => screen.getByTestId("cloud-add") as HTMLButtonElement;

beforeEach(() => {
  resetCatalogForTest();
  resetCloudWizardForTest();
  const wizard = useCloudWizard.getState();
  wizard.openWizard();
  wizard.setSelected([WEB, API]);
  wizard.goTo(5);
});

test("context names that are empty, malformed, taken or twice in the list are flagged", () => {
  const problems = nameProblems(
    [
      { id: "a", name: "" },
      { id: "b", name: "-bad" },
      { id: "c", name: "kind-dev" },
      { id: "d", name: "p/web" },
      { id: "e", name: "p/web" },
      { id: "f", name: "p/api" },
    ],
    new Set(["kind-dev"]),
  );
  expect(Object.fromEntries(problems)).toEqual({
    a: "Enter a context name.",
    b: "Use letters, digits and . _ / @ : -, and start with a letter or digit.",
    c: "A cluster in the catalog already has this context name.",
    d: "Another cluster in this list has this context name.",
    e: "Another cluster in this list has this context name.",
  });
});

test("prepared rows show the staged command, and Add adds the ticked ones", async () => {
  const ipc = mockBackend({
    cloud_import_prepare: () => [PREPARED, BROKEN],
    cloud_import_add: () => [
      {
        prepareId: "p1",
        clusterId: "c-web",
        contextName: "prod-admin/web-x",
        message: null,
      },
    ],
  });
  renderReview();
  expect(screen.getAllByText("Getting the kubeconfig…")).toHaveLength(2);
  expect(
    await screen.findByText(
      "aws --region us-east-1 eks get-token --cluster-name web --output json",
    ),
  ).toBeTruthy();
  expect(ipc.callsTo("cloud_import_prepare")[0]).toEqual({
    clusters: [WEB, API],
  });
  expect(screen.getByText("AWS_PROFILE=prod-admin")).toBeTruthy();
  expect(
    screen.getByText("The CLI wrote an unexpected credential command."),
  ).toBeTruthy();
  expect(screen.queryByLabelText("Add api")).toBeNull();
  expect(
    screen.getByText(
      "Adding these clusters allows SkoposIDE to run these commands for them.",
    ),
  ).toBeTruthy();
  fireEvent.change(screen.getByTestId("cloud-context-web"), {
    target: { value: "prod-admin/web-x" },
  });
  expect(addButton().textContent).toBe("Add 1 cluster");
  fireEvent.click(addButton());
  expect((await screen.findByTestId("cloud-result")).textContent).toBe(
    "Added 1 cluster",
  );
  expect(ipc.callsTo("cloud_import_add")[0]).toEqual({
    items: [{ prepareId: "p1", contextName: "prod-admin/web-x" }],
  });
  fireEvent.click(screen.getByTestId("cloud-open"));
  expect(await screen.findByText("cluster page")).toBeTruthy();
  expect(useCloudWizard.getState().open).toBe(false);
});

test("two rows with one name block Add until one is unticked", async () => {
  mockBackend({ cloud_import_prepare: () => [PREPARED, API_PREPARED] });
  renderReview();
  fireEvent.change(await screen.findByTestId("cloud-context-api"), {
    target: { value: "prod-admin/web" },
  });
  expect(
    screen.getAllByText("Another cluster in this list has this context name."),
  ).toHaveLength(2);
  expect(addButton().disabled).toBe(true);
  fireEvent.click(screen.getByLabelText("Add api"));
  expect(addButton().disabled).toBe(false);
  expect(addButton().textContent).toBe("Add 1 cluster");
});

test("clusters core did not add are listed with its message", async () => {
  mockBackend({
    cloud_import_prepare: () => [PREPARED, API_PREPARED],
    cloud_import_add: () => [
      {
        prepareId: "p1",
        clusterId: "c-web",
        contextName: "prod-admin/web",
        message: null,
      },
      {
        prepareId: "p2",
        clusterId: null,
        contextName: "prod-admin/api",
        message:
          "A cluster in the catalog already has the context name prod-admin/api.",
      },
    ],
  });
  renderReview();
  await screen.findByTestId("cloud-context-api");
  fireEvent.click(addButton());
  expect((await screen.findByTestId("cloud-result")).textContent).toBe(
    "Added 1 cluster",
  );
  expect(
    screen.getByText(
      "A cluster in the catalog already has the context name prod-admin/api.",
      {
        exact: false,
      },
    ),
  ).toBeTruthy();
  fireEvent.click(screen.getByTestId("cloud-done"));
  expect(useCloudWizard.getState().open).toBe(false);
});

test("Back discards the prepared kubeconfigs, and a failed prepare retries", async () => {
  let calls = 0;
  const ipc = mockBackend({
    cloud_import_prepare: () => {
      calls += 1;
      if (calls === 1) throw new Error("could not create the staging folder");
      return [PREPARED];
    },
    cloud_import_discard: () => null,
  });
  renderReview();
  expect(
    await screen.findByText("could not create the staging folder"),
  ).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await screen.findByTestId("cloud-context-web");
  fireEvent.click(screen.getByTestId("cloud-back"));
  await waitFor(() =>
    expect(ipc.callsTo("cloud_import_discard")).toHaveLength(1),
  );
  expect(useCloudWizard.getState().step).toBe(4);
});

test("an Azure batch reads Location and shows a local account's certificate", async () => {
  const aks: CloudCluster = {
    provider: "azure",
    identity:
      "/subscriptions/0b1f6471-1bf0-4dda-aec3-111122223333/resourcegroups/rg-web/providers/microsoft.containerservice/managedclusters/aks-web",
    name: "aks-web",
    location: "westeurope",
    profile: "0b1f6471-1bf0-4dda-aec3-111122223333",
    resourceGroup: "rg-web",
    project: null,
    contextName: "Prod/aks-web",
    alreadyAdded: false,
  };
  useCloudWizard.setState({ provider: "azure", selected: [aks] });
  mockBackend({
    cloud_import_prepare: () => [
      {
        prepareId: "p1",
        identity: aks.identity,
        name: "aks-web",
        location: "westeurope",
        contextName: "Prod/aks-web",
        credential: { kind: "certificate" },
        failure: null,
      },
    ],
  });
  renderReview();
  expect(await screen.findByText("Certificate (local account)")).toBeTruthy();
  expect(screen.getByRole("columnheader", { name: "Location" })).toBeTruthy();
  expect(screen.queryByRole("columnheader", { name: "Region" })).toBeNull();
});

test("a GKE batch reads Location and shows the pinned plugin", async () => {
  const gke: CloudCluster = {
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
  useCloudWizard.setState({ provider: "gcp", selected: [gke] });
  mockBackend({
    cloud_import_prepare: () => [
      {
        prepareId: "p1",
        identity: gke.identity,
        name: "gke-web",
        location: "us-central1",
        contextName: "work/gke-web",
        credential: {
          kind: "exec",
          program: "gke-gcloud-auth-plugin",
          args: ["--account=dev@example.com"],
          env: [
            { name: "CLOUDSDK_ACTIVE_CONFIG_NAME", value: "work" },
            {
              name: "GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION",
              value: "true",
            },
          ],
        },
        failure: null,
      },
    ],
  });
  renderReview();
  expect(
    await screen.findByText("gke-gcloud-auth-plugin --account=dev@example.com"),
  ).toBeTruthy();
  expect(screen.getByText("CLOUDSDK_ACTIVE_CONFIG_NAME=work")).toBeTruthy();
  expect(screen.getByRole("columnheader", { name: "Location" })).toBeTruthy();
  expect(screen.queryByRole("columnheader", { name: "Region" })).toBeNull();
});
