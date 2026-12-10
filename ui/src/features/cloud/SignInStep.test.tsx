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
import {
  resetCloudWizardForTest,
  useCloudWizard,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { SignInStep } from "./SignInStep";

const NOT_SIGNED_IN = { signedIn: false, expiresAt: null };

beforeEach(() => {
  resetCloudWizardForTest();
  const wizard = useCloudWizard.getState();
  wizard.openWizard();
  wizard.choose({
    kind: "session",
    session: {
      name: "corp",
      startUrl: "https://corp.awsapps.com/start",
      region: "us-east-1",
    },
  });
  wizard.goTo(3);
});

test("a signed-in session says so and goes on", async () => {
  mockBackend({
    cloud_sign_in_status: () => ({
      signedIn: true,
      expiresAt: "2099-01-01T14:32:00Z",
    }),
  });
  render(<SignInStep onCancel={() => undefined} />);
  expect(
    (await screen.findByTestId("cloud-sign-in-status")).textContent,
  ).toMatch(/^Signed in until /);
  expect(screen.getByTestId("cloud-sign-in").textContent).toBe("Sign in again");
  fireEvent.click(screen.getByTestId("cloud-next"));
  expect(useCloudWizard.getState().step).toBe(4);
});

test("signing in streams the lines and the prompt, then moves on", async () => {
  let channel: Channel<CloudRunEvent> | undefined;
  const ipc = mockBackend({
    cloud_sign_in_status: () => NOT_SIGNED_IN,
    cloud_sign_in: (args: { onEvent: Channel<CloudRunEvent> }) => {
      channel = args.onEvent;
      return "run-1";
    },
  });
  render(<SignInStep onCancel={() => undefined} />);
  expect((await screen.findByTestId("cloud-sign-in-status")).textContent).toBe(
    "Not signed in",
  );
  expect(screen.getByText("aws sso login --sso-session corp")).toBeTruthy();
  fireEvent.click(screen.getByTestId("cloud-sign-in"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  expect(ipc.callsTo("cloud_sign_in")[0]?.target).toEqual({
    kind: "awsSession",
    name: "corp",
  });
  act(() =>
    channel?.onmessage({
      type: "line",
      text: "Attempting to open the SSO page",
    }),
  );
  expect(screen.getByTestId("cloud-sign-in-lines").textContent).toContain(
    "Attempting to open the SSO page",
  );
  act(() =>
    channel?.onmessage({
      type: "prompt",
      prompt: {
        lines: ["Then enter the code:", "ABCD-EFGH"],
        url: "https://device.sso.us-east-1.amazonaws.com/",
        code: "ABCD-EFGH",
      },
    }),
  );
  expect(screen.getByTestId("cluster-sign-in-code").textContent).toBe(
    "ABCD-EFGH",
  );
  expect(
    screen.getByText(
      "aws sso login waits until you sign in. Its instructions:",
    ),
  ).toBeTruthy();
  act(() => channel?.onmessage({ type: "finished", ok: true, message: null }));
  expect(useCloudWizard.getState().step).toBe(4);
  expect(useCloudWizard.getState().runId).toBeNull();
});

test("a failed sign-in shows the message, marks the step and retries", async () => {
  let runs = 0;
  let channel: Channel<CloudRunEvent> | undefined;
  mockBackend({
    cloud_sign_in_status: () => NOT_SIGNED_IN,
    cloud_sign_in: (args: { onEvent: Channel<CloudRunEvent> }) => {
      runs += 1;
      channel = args.onEvent;
      return `run-${runs}`;
    },
  });
  render(<SignInStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-sign-in"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  act(() =>
    channel?.onmessage({
      type: "finished",
      ok: false,
      message: "Error: the token was refused",
    }),
  );
  expect(screen.getByText("Error: the token was refused")).toBeTruthy();
  expect(screen.queryByTestId("cloud-sign-in-terminal")).toBeNull();
  expect(useCloudWizard.getState().failed).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await waitFor(() => expect(runs).toBe(2));
  expect(useCloudWizard.getState().failed).toBe(false);
});

test("Cancel sign-in stops the run, even before its id came back", async () => {
  let resolveStart: ((id: string) => void) | undefined;
  const ipc = mockBackend({
    cloud_sign_in_status: () => NOT_SIGNED_IN,
    cloud_sign_in: () =>
      new Promise<string>((resolve) => {
        resolveStart = resolve;
      }),
    cloud_run_cancel: () => null,
  });
  render(<SignInStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-sign-in"));
  fireEvent.click(await screen.findByTestId("cloud-sign-in-cancel"));
  expect(ipc.callsTo("cloud_run_cancel")).toHaveLength(0);
  await act(async () => resolveStart?.("run-1"));
  await waitFor(() =>
    expect(ipc.callsTo("cloud_run_cancel")[0]).toEqual({ runId: "run-1" }),
  );
});

test("leaving the step during a run cancels it", async () => {
  const ipc = mockBackend({
    cloud_sign_in_status: () => NOT_SIGNED_IN,
    cloud_sign_in: () => "run-1",
    cloud_run_cancel: () => null,
  });
  const view = render(<SignInStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-sign-in"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  view.unmount();
  await waitFor(() =>
    expect(ipc.callsTo("cloud_run_cancel")[0]).toEqual({ runId: "run-1" }),
  );
  // A done step of the stepper unmounts this one: closing later must not ask about a dead run.
  expect(useCloudWizard.getState().runId).toBeNull();
});

test("Azure runs az login, streams its prompt and shows its failure", async () => {
  useCloudWizard.getState().setProvider("azure");
  useCloudWizard.getState().goTo(3);
  let channel: Channel<CloudRunEvent> | undefined;
  const ipc = mockBackend({
    cloud_sign_in_status: () => ({
      signedIn: false,
      expiresAt: null,
      account: null,
    }),
    cloud_sign_in: (args: { onEvent: Channel<CloudRunEvent> }) => {
      channel = args.onEvent;
      return "run-1";
    },
  });
  render(<SignInStep onCancel={() => undefined} />);
  expect((await screen.findByTestId("cloud-sign-in-status")).textContent).toBe(
    "Not signed in",
  );
  expect(ipc.callsTo("cloud_sign_in_status")[0]).toEqual({
    target: { kind: "azure" },
  });
  expect(screen.getByText("az login")).toBeTruthy();
  fireEvent.click(screen.getByTestId("cloud-sign-in"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  expect(ipc.callsTo("cloud_sign_in")[0]?.target).toEqual({ kind: "azure" });
  act(() =>
    channel?.onmessage({
      type: "prompt",
      prompt: {
        lines: ["Open the page and enter the code ABCD1234."],
        url: "https://login.example/device",
        code: "ABCD1234",
      },
    }),
  );
  expect(
    screen.getByText("az login waits until you sign in. Its instructions:"),
  ).toBeTruthy();
  act(() => channel?.onmessage({ type: "finished", ok: false, message: null }));
  expect(screen.getByText("az login failed.")).toBeTruthy();
  expect(useCloudWizard.getState().failed).toBe(true);
});

const WORK = {
  name: "work",
  isActive: false,
  account: null,
  project: "my-proj",
};

test("Google Cloud signs in the configuration with gcloud auth login", async () => {
  useCloudWizard.getState().setProvider("gcp");
  useCloudWizard.getState().setGcpConfiguration(WORK);
  useCloudWizard.getState().goTo(3);
  let channel: Channel<CloudRunEvent> | undefined;
  const ipc = mockBackend({
    cloud_sign_in_status: () => ({
      signedIn: false,
      expiresAt: null,
      account: null,
    }),
    cloud_sign_in: (args: { onEvent: Channel<CloudRunEvent> }) => {
      channel = args.onEvent;
      return "run-1";
    },
  });
  render(<SignInStep onCancel={() => undefined} />);
  expect((await screen.findByTestId("cloud-sign-in-status")).textContent).toBe(
    "Not signed in",
  );
  expect(ipc.callsTo("cloud_sign_in_status")[0]).toEqual({
    target: { kind: "gcp", configuration: "work" },
  });
  expect(
    screen.getByText(
      /for the configuration work, which opens the sign-in page in the browser\.$/,
    ),
  ).toBeTruthy();
  fireEvent.click(screen.getByTestId("cloud-sign-in"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  expect(ipc.callsTo("cloud_sign_in")[0]?.target).toEqual({
    kind: "gcp",
    configuration: "work",
  });
  act(() => channel?.onmessage({ type: "finished", ok: true, message: null }));
  expect(useCloudWizard.getState().step).toBe(4);
});

test("a failed gcloud sign-in offers the terminal and checks again", async () => {
  useCloudWizard.getState().setProvider("gcp");
  useCloudWizard.getState().setGcpConfiguration(WORK);
  useCloudWizard.getState().goTo(3);
  let checks = 0;
  let channel: Channel<CloudRunEvent> | undefined;
  mockBackend({
    cloud_sign_in_status: () => {
      checks += 1;
      return {
        signedIn: checks > 1,
        expiresAt: null,
        account: checks > 1 ? "dev@example.com" : null,
      };
    },
    cloud_sign_in: (args: { onEvent: Channel<CloudRunEvent> }) => {
      channel = args.onEvent;
      return "run-1";
    },
  });
  render(<SignInStep onCancel={() => undefined} />);
  fireEvent.click(await screen.findByTestId("cloud-sign-in"));
  await waitFor(() => expect(useCloudWizard.getState().runId).toBe("run-1"));
  act(() =>
    channel?.onmessage({
      type: "finished",
      ok: false,
      message: "EOFError: EOF when reading a line",
    }),
  );
  expect(screen.getByText("EOFError: EOF when reading a line")).toBeTruthy();
  expect(screen.getByTestId("cloud-sign-in-terminal").textContent).toBe(
    "Without a browser on this computer, run gcloud auth login --configuration work in a terminal, then check again.",
  );
  fireEvent.click(screen.getByTestId("cloud-sign-in-recheck"));
  expect((await screen.findByTestId("cloud-sign-in-status")).textContent).toBe(
    "Signed in as dev@example.com",
  );
  expect(useCloudWizard.getState().failed).toBe(false);
  expect((screen.getByTestId("cloud-next") as HTMLButtonElement).disabled).toBe(
    false,
  );
});
