import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, test } from "vitest";
import type { AwsConfigView } from "../../ipc/generated/AwsConfigView";
import type { AwsProfile } from "../../ipc/generated/AwsProfile";
import type { AwsSsoSession } from "../../ipc/generated/AwsSsoSession";
import type { GcpConfiguration } from "../../ipc/generated/GcpConfiguration";
import {
  resetCloudWizardForTest,
  useCloudWizard,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { ProfileStep } from "./ProfileStep";

const EMPTY: AwsConfigView = {
  configPath: "/Users/u/.aws/config",
  sessions: [],
  profiles: [],
  profileNames: [],
  note: null,
};
const CORP: AwsSsoSession = {
  name: "corp",
  startUrl: "https://corp.awsapps.com/start",
  region: "us-east-1",
};
const PROD: AwsProfile = {
  name: "prod-admin",
  ssoSession: "corp",
  startUrl: CORP.startUrl,
  ssoRegion: "us-east-1",
  accountId: "111122223333",
  roleName: "AdministratorAccess",
  region: "eu-west-1",
};

beforeEach(() => {
  resetCloudWizardForTest();
  useCloudWizard.getState().openWizard();
  useCloudWizard.getState().goTo(2);
});

function fill(id: string, value: string): void {
  fireEvent.change(screen.getByTestId(id), { target: { value } });
}

test("an empty config offers a new SSO session, which is saved and chosen", async () => {
  const ipc = mockBackend({
    cloud_aws_config: () => EMPTY,
    cloud_aws_session_save: () => ({ ...EMPTY, sessions: [CORP] }),
  });
  render(<ProfileStep onCancel={() => undefined} />);
  expect(await screen.findByText("No SSO sessions or profiles")).toBeTruthy();
  expect((screen.getByTestId("cloud-next") as HTMLButtonElement).disabled).toBe(
    true,
  );
  fireEvent.click(screen.getByTestId("cloud-new-session"));
  fill("cloud-session-name", "corp");
  fill("cloud-session-url", " https://corp.awsapps.com/start ");
  expect(
    screen.getByText("Saves [sso-session corp] in /Users/u/.aws/config"),
  ).toBeTruthy();
  fireEvent.click(screen.getByTestId("cloud-session-create"));
  await waitFor(() =>
    expect(useCloudWizard.getState().choice).toEqual({
      kind: "session",
      session: CORP,
    }),
  );
  expect(ipc.callsTo("cloud_aws_session_save")[0]).toEqual({
    session: {
      name: "corp",
      startUrl: "https://corp.awsapps.com/start",
      region: "us-east-1",
    },
  });
  expect(
    (screen.getByTestId("cloud-choice-session-corp") as HTMLInputElement)
      .checked,
  ).toBe(true);
  fireEvent.click(screen.getByTestId("cloud-next"));
  expect(useCloudWizard.getState().step).toBe(3);
});

test("sessions and profiles are listed with the config's note", async () => {
  mockBackend({
    cloud_aws_config: () => ({
      ...EMPTY,
      sessions: [CORP],
      profiles: [PROD],
      profileNames: ["prod-admin", "default"],
      note: "2 lines of the AWS config were skipped.",
    }),
  });
  render(<ProfileStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-choice-profile-prod-admin"));
  expect(useCloudWizard.getState().choice).toEqual({
    kind: "profile",
    profile: PROD,
  });
  expect(useCloudWizard.getState().profile).toEqual(PROD);
  expect(
    screen.getByText("2 lines of the AWS config were skipped."),
  ).toBeTruthy();
});

test("a refused session shows the message and chooses nothing", async () => {
  mockBackend({
    cloud_aws_config: () => EMPTY,
    cloud_aws_session_save: () => {
      throw new Error("The AWS config already has [sso-session corp].");
    },
  });
  render(<ProfileStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-new-session"));
  fill("cloud-session-name", "corp");
  fill("cloud-session-url", "https://corp.awsapps.com/start");
  fireEvent.click(screen.getByTestId("cloud-session-create"));
  expect(
    await screen.findByText("The AWS config already has [sso-session corp]."),
  ).toBeTruthy();
  expect(useCloudWizard.getState().choice).toBeNull();
});

test("a config that cannot be read shows the message and retries", async () => {
  let calls = 0;
  mockBackend({
    cloud_aws_config: () => {
      calls += 1;
      if (calls === 1) throw new Error("permission denied");
      return EMPTY;
    },
  });
  render(<ProfileStep onCancel={() => undefined} />);
  expect(await screen.findByText("permission denied")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("No SSO sessions or profiles")).toBeTruthy();
});

test("Azure shows the signed-in account and goes on to Sign in", async () => {
  useCloudWizard.getState().setProvider("azure");
  const ipc = mockBackend({
    cloud_sign_in_status: () => ({
      signedIn: true,
      expiresAt: null,
      account: "dev@example.com",
    }),
  });
  render(<ProfileStep onCancel={() => undefined} />);
  expect((await screen.findByTestId("cloud-azure-account")).textContent).toBe(
    "Signed in as dev@example.com",
  );
  expect(ipc.callsTo("cloud_sign_in_status")[0]).toEqual({
    target: { kind: "azure" },
  });
  expect(ipc.callsTo("cloud_aws_config")).toHaveLength(0);
  fireEvent.click(screen.getByTestId("cloud-next"));
  expect(useCloudWizard.getState().step).toBe(3);
});

test("Azure says Not signed in, and a failed check can be retried", async () => {
  useCloudWizard.getState().setProvider("azure");
  let calls = 0;
  mockBackend({
    cloud_sign_in_status: () => {
      calls += 1;
      if (calls === 1) throw new Error("az was not found on PATH.");
      return { signedIn: false, expiresAt: null, account: null };
    },
  });
  render(<ProfileStep onCancel={() => undefined} />);
  expect(await screen.findByText("az was not found on PATH.")).toBeTruthy();
  expect((screen.getByTestId("cloud-next") as HTMLButtonElement).disabled).toBe(
    true,
  );
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect((await screen.findByTestId("cloud-azure-account")).textContent).toBe(
    "Not signed in",
  );
  expect((screen.getByTestId("cloud-next") as HTMLButtonElement).disabled).toBe(
    false,
  );
});

const DEFAULT: GcpConfiguration = {
  name: "default",
  isActive: true,
  account: null,
  project: null,
};

const WORK: GcpConfiguration = {
  name: "work",
  isActive: false,
  account: "dev@example.com",
  project: "my-proj",
};

test("Google Cloud lists the gcloud configurations and picks one", async () => {
  useCloudWizard.getState().setProvider("gcp");
  const ipc = mockBackend({ cloud_gcp_configurations: () => [DEFAULT, WORK] });
  render(<ProfileStep onCancel={() => undefined} />);
  const list = await screen.findByTestId("cloud-gcp-configurations");
  expect(list.textContent).toContain("Active");
  expect(list.textContent).toContain("dev@example.com · my-proj");
  expect(list.textContent).toContain("No account · No project");
  expect(ipc.callsTo("cloud_aws_config")).toHaveLength(0);
  const next = screen.getByTestId("cloud-next") as HTMLButtonElement;
  expect(next.disabled).toBe(true);
  fireEvent.click(screen.getByTestId("cloud-gcp-configuration-work"));
  expect(useCloudWizard.getState().gcpConfiguration).toEqual(WORK);
  expect(next.disabled).toBe(false);
  fireEvent.click(next);
  expect(useCloudWizard.getState().step).toBe(3);
});

test("a new gcloud configuration is created without activating it, and chosen", async () => {
  useCloudWizard.getState().setProvider("gcp");
  let created = false;
  const ipc = mockBackend({
    cloud_gcp_configurations: () => [DEFAULT],
    cloud_gcp_configuration_create: (args: { name: string }) => {
      if (args.name === "taken")
        throw new Error(
          "ERROR: (gcloud.config.configurations.create) Cannot create configuration [taken], it already exists.",
        );
      created = true;
      return [DEFAULT, { ...WORK, account: null, project: null }];
    },
  });
  render(<ProfileStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-gcp-new-configuration"));
  const form = screen.getByTestId("cloud-gcp-configuration-form");
  const create = () =>
    screen.getByTestId("cloud-gcp-configuration-create") as HTMLButtonElement;
  expect(form.textContent).toContain(
    "Runs gcloud config configurations create NAME --no-activate",
  );
  // The UI checks gcloud's rule first (spec §10.2, plan deviation 53).
  fireEvent.change(screen.getByTestId("cloud-gcp-configuration-name"), {
    target: { value: "Work" },
  });
  expect(
    screen.getByText(
      "Use lowercase letters, digits and hyphens, and start with a letter.",
    ),
  ).toBeTruthy();
  expect(create().disabled).toBe(true);
  // gcloud's own refusal shows as it is.
  fireEvent.change(screen.getByTestId("cloud-gcp-configuration-name"), {
    target: { value: "taken" },
  });
  fireEvent.click(create());
  expect(
    await screen.findByText(
      "ERROR: (gcloud.config.configurations.create) Cannot create configuration [taken], it already exists.",
    ),
  ).toBeTruthy();
  fireEvent.change(screen.getByTestId("cloud-gcp-configuration-name"), {
    target: { value: "work" },
  });
  expect(form.textContent).toContain(
    "Runs gcloud config configurations create work --no-activate",
  );
  fireEvent.click(screen.getByTestId("cloud-gcp-configuration-create"));
  await waitFor(() => expect(created).toBe(true));
  expect(ipc.callsTo("cloud_gcp_configuration_create")[1]).toEqual({
    name: "work",
  });
  expect(
    await screen.findByTestId("cloud-gcp-configuration-work"),
  ).toBeTruthy();
  expect(useCloudWizard.getState().gcpConfiguration?.name).toBe("work");
  expect((screen.getByTestId("cloud-next") as HTMLButtonElement).disabled).toBe(
    false,
  );
});

test("gcloud configurations that cannot be listed show the message and retry", async () => {
  useCloudWizard.getState().setProvider("gcp");
  let calls = 0;
  mockBackend({
    cloud_gcp_configurations: () => {
      calls += 1;
      if (calls === 1) throw new Error("gcloud was not found on PATH.");
      return [];
    },
  });
  render(<ProfileStep onCancel={() => undefined} />);
  expect(await screen.findByText("gcloud was not found on PATH.")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("No gcloud configurations")).toBeTruthy();
  expect(screen.getByTestId("cloud-gcp-new-configuration")).toBeTruthy();
});
