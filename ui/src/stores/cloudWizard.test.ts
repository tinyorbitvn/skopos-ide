import { beforeEach, expect, test } from "vitest";
import type { AwsProfile } from "../ipc/generated/AwsProfile";
import {
  resetCloudWizardForTest,
  signInTarget,
  targetKey,
  useCloudWizard,
} from "./cloudWizard";

const PROD: AwsProfile = {
  name: "prod-admin",
  ssoSession: "corp",
  startUrl: "https://corp.awsapps.com/start",
  ssoRegion: "us-east-1",
  accountId: "111122223333",
  roleName: "AdministratorAccess",
  region: "eu-west-1",
};

beforeEach(() => resetCloudWizardForTest());

test("opening starts over, and choosing a profile makes it the one to list with", () => {
  const wizard = useCloudWizard.getState();
  wizard.openWizard();
  wizard.goTo(3);
  wizard.setFailed(true);
  wizard.goTo(2);
  expect(useCloudWizard.getState().failed).toBe(false);
  wizard.choose({ kind: "profile", profile: PROD });
  expect(useCloudWizard.getState().profile).toEqual(PROD);
  wizard.choose({
    kind: "session",
    session: { name: "corp", startUrl: PROD.startUrl, region: "us-east-1" },
  });
  expect(useCloudWizard.getState().profile).toBeNull();
  wizard.close();
  wizard.openWizard();
  expect(useCloudWizard.getState()).toMatchObject({
    open: true,
    step: 1,
    choice: null,
  });
});

test("a choice signs in with its session or its profile", () => {
  expect(signInTarget({ kind: "profile", profile: PROD })).toEqual({
    kind: "awsProfile",
    name: "prod-admin",
  });
  expect(
    signInTarget({
      kind: "session",
      session: { name: "corp", startUrl: PROD.startUrl, region: "us-east-1" },
    }),
  ).toEqual({ kind: "awsSession", name: "corp" });
});

test("each sign-in target has its own key", () => {
  expect(targetKey({ kind: "awsSession", name: "corp" })).toBe(
    "awsSession:corp",
  );
  expect(targetKey({ kind: "azure" })).toBe("azure");
  expect(targetKey({ kind: "gcp", configuration: "work" })).toBe("gcp:work");
});

test("changing the cloud forgets what the other cloud chose", () => {
  const wizard = useCloudWizard.getState();
  wizard.openWizard();
  wizard.choose({ kind: "profile", profile: PROD });
  wizard.setFailed(true);
  wizard.setProvider("aws");
  expect(useCloudWizard.getState().profile).toEqual(PROD);
  wizard.setProvider("azure");
  const state = useCloudWizard.getState();
  expect(state.provider).toBe("azure");
  expect(state.choice).toBeNull();
  expect(state.profile).toBeNull();
  expect(state.selected).toEqual([]);
  expect(state.failed).toBe(false);
});

test("Google Cloud keeps its configuration until the cloud changes", () => {
  const work = {
    name: "work",
    isActive: false,
    account: "dev@example.com",
    project: "my-proj",
  };
  const wizard = useCloudWizard.getState();
  wizard.openWizard();
  wizard.setProvider("gcp");
  wizard.setGcpConfiguration(work);
  expect(useCloudWizard.getState().gcpConfiguration).toEqual(work);
  wizard.setProvider("aws");
  expect(useCloudWizard.getState().gcpConfiguration).toBeNull();
  wizard.setProvider("gcp");
  wizard.setGcpConfiguration(work);
  wizard.close();
  wizard.openWizard();
  expect(useCloudWizard.getState().gcpConfiguration).toBeNull();
});
