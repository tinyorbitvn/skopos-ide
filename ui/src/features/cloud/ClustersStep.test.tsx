import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { beforeEach, expect, test } from "vitest";
import type { AwsProfile } from "../../ipc/generated/AwsProfile";
import type { CloudCluster } from "../../ipc/generated/CloudCluster";
import {
  resetCloudWizardForTest,
  useCloudWizard,
  type WizardChoice,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { ClustersStep, suggestProfileName } from "./ClustersStep";

const CORP = {
  name: "corp",
  startUrl: "https://corp.awsapps.com/start",
  region: "us-east-1",
};
const SAVED: AwsProfile = {
  name: "Prod-ReadOnly",
  ssoSession: "corp",
  startUrl: CORP.startUrl,
  ssoRegion: "us-east-1",
  accountId: "111122223333",
  roleName: "ReadOnly",
  region: "us-east-1",
};
const WEB: CloudCluster = {
  provider: "aws",
  identity: "arn:aws:eks:us-east-1:111122223333:cluster/web",
  name: "web",
  location: "us-east-1",
  profile: "Prod-ReadOnly",
  resourceGroup: null,
  project: null,
  contextName: "Prod-ReadOnly/web",
  alreadyAdded: false,
};
const API: CloudCluster = {
  ...WEB,
  identity: "arn:aws:eks:us-east-1:111122223333:cluster/api",
  name: "api",
  contextName: "Prod-ReadOnly/api",
  alreadyAdded: true,
};

function startAtClusters(choice: WizardChoice): void {
  const wizard = useCloudWizard.getState();
  wizard.openWizard();
  wizard.choose(choice);
  wizard.goTo(4);
}

const value = (id: string) =>
  (screen.getByTestId(id) as HTMLInputElement).value;

beforeEach(() => resetCloudWizardForTest());

test("profile names come from the account and the role, within the name rule", () => {
  expect(suggestProfileName("Prod EU", "Admin/Access")).toBe(
    "Prod-EU-Admin-Access",
  );
  expect(suggestProfileName("--x", "r")).toBe("x-r");
  expect(suggestProfileName("a".repeat(70), "r")).toHaveLength(64);
});

test("a session picks an account and a role, saves a profile and lists its clusters", async () => {
  startAtClusters({ kind: "session", session: CORP });
  const ipc = mockBackend({
    cloud_aws_accounts: () => [
      { id: "111122223333", name: "Prod", email: null },
    ],
    cloud_aws_roles: () => ["ReadOnly", "AdministratorAccess"],
    cloud_aws_profile_save: () => SAVED,
    cloud_aws_regions: () => ["eu-west-1", "us-east-1"],
    cloud_discover: () => ({
      clusters: [WEB, API],
      failures: [
        {
          location: "eu-west-1",
          message: "AccessDeniedException: not authorized",
        },
      ],
    }),
  });
  render(<ClustersStep onCancel={() => undefined} />);
  await waitFor(() =>
    expect(value("cloud-profile-name")).toBe("Prod-ReadOnly"),
  );
  expect(ipc.callsTo("cloud_aws_roles")[0]).toEqual({
    session: "corp",
    accountId: "111122223333",
  });
  fireEvent.click(screen.getByTestId("cloud-profile-save"));
  await waitFor(() => expect(useCloudWizard.getState().profile).toEqual(SAVED));
  expect(ipc.callsTo("cloud_aws_profile_save")[0]).toEqual({
    profile: {
      name: "Prod-ReadOnly",
      session: "corp",
      accountId: "111122223333",
      roleName: "ReadOnly",
      region: "us-east-1",
    },
  });
  const home = (await screen.findByTestId(
    "cloud-region-us-east-1",
  )) as HTMLInputElement;
  expect(home.checked).toBe(true);
  fireEvent.click(screen.getByTestId("cloud-region-eu-west-1"));
  fireEvent.click(screen.getByTestId("cloud-list-clusters"));
  expect(
    await screen.findByText("AccessDeniedException: not authorized"),
  ).toBeTruthy();
  expect(ipc.callsTo("cloud_discover")[0]).toEqual({
    request: {
      provider: "aws",
      profile: "Prod-ReadOnly",
      regions: ["us-east-1", "eu-west-1"],
    },
  });
  expect((screen.getByLabelText("Add api") as HTMLInputElement).disabled).toBe(
    true,
  );
  expect(screen.getByText("Already added")).toBeTruthy();
  expect(screen.getAllByTestId("cloud-cluster-row")).toHaveLength(2);
  expect((screen.getByTestId("cloud-next") as HTMLButtonElement).disabled).toBe(
    true,
  );
  fireEvent.click(screen.getByLabelText("Add web"));
  fireEvent.click(screen.getByTestId("cloud-next"));
  expect(useCloudWizard.getState()).toMatchObject({ step: 5, selected: [WEB] });
});

test("a new account blocks Save until its own roles arrive", async () => {
  startAtClusters({ kind: "session", session: CORP });
  let releaseRoles: (roles: string[]) => void = () => undefined;
  const ipc = mockBackend({
    cloud_aws_accounts: () => [
      { id: "111122223333", name: "Prod", email: null },
      { id: "444455556666", name: "Dev", email: null },
    ],
    cloud_aws_roles: ({ accountId }: { accountId: string }) =>
      accountId === "111122223333"
        ? ["ReadOnly"]
        : new Promise<string[]>((resolve) => {
            releaseRoles = resolve;
          }),
  });
  render(<ClustersStep onCancel={() => undefined} />);
  await waitFor(() =>
    expect(value("cloud-profile-name")).toBe("Prod-ReadOnly"),
  );
  const saveDisabled = () =>
    (screen.getByTestId("cloud-profile-save") as HTMLButtonElement).disabled;
  expect(saveDisabled()).toBe(false);
  fireEvent.keyDown(screen.getByTestId("cloud-account"), { key: "Enter" });
  fireEvent.click(
    await screen.findByRole("option", { name: "Dev (444455556666)" }),
  );
  await waitFor(() => expect(saveDisabled()).toBe(true));
  await waitFor(() => expect(ipc.callsTo("cloud_aws_roles")).toHaveLength(2));
  await act(async () => releaseRoles(["Admin"]));
  await waitFor(() => expect(value("cloud-profile-name")).toBe("Dev-Admin"));
  expect(saveDisabled()).toBe(false);
});

test("a chosen profile opens at the regions with its own region ticked", async () => {
  startAtClusters({
    kind: "profile",
    profile: { ...SAVED, name: "prod-admin", region: "eu-west-1" },
  });
  const ipc = mockBackend({
    cloud_aws_regions: () => ["eu-west-1", "us-east-1"],
    cloud_discover: () => ({ clusters: [], failures: [] }),
  });
  render(<ClustersStep onCancel={() => undefined} />);
  const own = (await screen.findByTestId(
    "cloud-region-eu-west-1",
  )) as HTMLInputElement;
  expect(own.checked).toBe(true);
  expect(screen.queryByTestId("cloud-profile-save")).toBeNull();
  fireEvent.click(screen.getByTestId("cloud-list-clusters"));
  expect(
    await screen.findByText("No EKS clusters in these regions"),
  ).toBeTruthy();
  expect(ipc.callsTo("cloud_aws_accounts")).toHaveLength(0);
});

test("when the regions cannot be listed, typed regions are asked about", async () => {
  startAtClusters({
    kind: "profile",
    profile: { ...SAVED, name: "prod-admin", region: "eu-west-1" },
  });
  const ipc = mockBackend({
    cloud_aws_regions: () => {
      throw new Error("not authorized to perform ec2:DescribeRegions");
    },
    cloud_discover: () => ({ clusters: [], failures: [] }),
  });
  render(<ClustersStep onCancel={() => undefined} />);
  const text = (await screen.findByTestId(
    "cloud-regions-text",
  )) as HTMLInputElement;
  fireEvent.change(text, { target: { value: "eu-west-1, us-east-2" } });
  fireEvent.click(screen.getByTestId("cloud-list-clusters"));
  await waitFor(() => expect(ipc.callsTo("cloud_discover")).toHaveLength(1));
  expect(ipc.callsTo("cloud_discover")[0]).toMatchObject({
    request: { regions: ["eu-west-1", "us-east-2"] },
  });
});

test("when the portal refuses, the account and the role can be typed", async () => {
  startAtClusters({ kind: "session", session: CORP });
  const ipc = mockBackend({
    cloud_aws_accounts: () => {
      throw new Error("The sign-in has expired or was refused. Sign in again.");
    },
    cloud_aws_profile_save: () => SAVED,
    cloud_aws_regions: () => ["us-east-1"],
  });
  render(<ClustersStep onCancel={() => undefined} />);
  expect(
    await screen.findByText(
      "The sign-in has expired or was refused. Sign in again.",
    ),
  ).toBeTruthy();
  fireEvent.click(screen.getByTestId("cloud-manual"));
  fireEvent.change(screen.getByTestId("cloud-account-id"), {
    target: { value: "111122223333" },
  });
  fireEvent.change(screen.getByTestId("cloud-role-name"), {
    target: { value: "ReadOnly" },
  });
  expect(value("cloud-profile-name")).toBe("111122223333-ReadOnly");
  fireEvent.click(screen.getByTestId("cloud-profile-save"));
  await waitFor(() =>
    expect(ipc.callsTo("cloud_aws_profile_save")[0]).toEqual({
      profile: {
        name: "111122223333-ReadOnly",
        session: "corp",
        accountId: "111122223333",
        roleName: "ReadOnly",
        region: "us-east-1",
      },
    }),
  );
});

test("a refused profile shows core's message", async () => {
  startAtClusters({ kind: "session", session: CORP });
  mockBackend({
    cloud_aws_accounts: () => [
      { id: "111122223333", name: "Prod", email: null },
    ],
    cloud_aws_roles: () => ["ReadOnly"],
    cloud_aws_profile_save: () => {
      throw new Error(
        "The AWS config already has a profile named Prod-ReadOnly.",
      );
    },
  });
  render(<ClustersStep onCancel={() => undefined} />);
  await waitFor(() =>
    expect(value("cloud-profile-name")).toBe("Prod-ReadOnly"),
  );
  fireEvent.click(screen.getByTestId("cloud-profile-save"));
  expect(
    await screen.findByText(
      "The AWS config already has a profile named Prod-ReadOnly.",
    ),
  ).toBeTruthy();
  expect(useCloudWizard.getState().profile).toBeNull();
});
