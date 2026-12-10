import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, test } from "vitest";
import type { AwsConfigView } from "../../ipc/generated/AwsConfigView";
import type { AwsProfile } from "../../ipc/generated/AwsProfile";
import type { AwsSsoSession } from "../../ipc/generated/AwsSsoSession";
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
