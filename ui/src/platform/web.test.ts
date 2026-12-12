import { beforeEach, expect, test, vi } from "vitest";
import { IpcFailure } from "../ipc/client";
import type { LinkState } from "../ipc/transport";
import type { SessionInfo } from "../ipc/webApi";
import { resetSessionForTest, useSession } from "../stores/session";
import { flush } from "../test/ipc";
import { WIRE } from "../test/wireFixtures";
import { createWebPlatform } from "./web";

const INFO = (WIRE.session.body as { ok: SessionInfo }).ok;

beforeEach(() => {
  resetSessionForTest("web");
});

function setup(options: {
  session: () => Promise<SessionInfo>;
  search?: string;
  clipboard?: boolean;
}) {
  const assigned: string[] = [];
  const written: string[] = [];
  let tell: (state: LinkState) => void = () => {};
  const platform = createWebPlatform({
    page: () => ({
      pathname: "/clusters",
      search: options.search ?? "",
      assign: (url) => {
        assigned.push(url);
      },
    }),
    session: options.session,
    onLinkState: (listener) => {
      tell = listener;
      return () => {};
    },
    clipboard: () =>
      options.clipboard === false
        ? null
        : {
            writeText: async (text: string) => {
              written.push(text);
            },
            readText: async () => "pasted",
          },
  });
  return {
    platform,
    assigned,
    written,
    tellLink: (state: LinkState) => tell(state),
  };
}

test("with a session the page draws, and the store holds the session", async () => {
  const { platform, assigned } = setup({ session: async () => INFO });
  const render = vi.fn();
  platform.start(render);
  expect(render).not.toHaveBeenCalled();
  await flush();

  expect(render).toHaveBeenCalledTimes(1);
  expect(assigned).toEqual([]);
  expect(useSession.getState()).toMatchObject({ status: "active", info: INFO });
  await expect(platform.appVersion()).resolves.toBe("0.21.0");
});

test("without a session the page goes to sign-in with its path and query, and draws nothing", async () => {
  const { platform, assigned } = setup({
    session: () =>
      Promise.reject(new IpcFailure("Unauthorized", "Session ended")),
    search: "?tab=2",
  });
  const render = vi.fn();
  platform.start(render);
  await flush();

  expect(assigned).toEqual(["/auth/login?returnTo=%2Fclusters%3Ftab%3D2"]);
  expect(render).not.toHaveBeenCalled();
  expect(useSession.getState()).toMatchObject({
    status: "signedOut",
    authError: null,
  });
});

test("after a failed sign-in the page does not go to sign-in again", async () => {
  const { platform, assigned } = setup({
    session: () =>
      Promise.reject(new IpcFailure("Unauthorized", "Session ended")),
    search: "?authError=denied",
  });
  const render = vi.fn();
  platform.start(render);
  await flush();

  expect(assigned).toEqual([]);
  expect(render).not.toHaveBeenCalled();
  expect(useSession.getState()).toMatchObject({
    status: "signedOut",
    authError: "denied",
  });
});

test("a session request that fails for another reason draws the page and keeps the message", async () => {
  const { platform, assigned } = setup({
    session: () =>
      Promise.reject(
        new IpcFailure(
          "Unreachable",
          "The server could not be reached: Failed to fetch",
        ),
      ),
  });
  const render = vi.fn();
  platform.start(render);
  await flush();

  expect(render).toHaveBeenCalledTimes(1);
  expect(assigned).toEqual([]);
  expect(useSession.getState()).toMatchObject({
    status: "failed",
    error: "The server could not be reached: Failed to fetch",
  });
  await expect(platform.appVersion()).rejects.toMatchObject({
    code: "Unsupported",
    message: "The version is not known yet",
  });
});

test("the link state reaches the session store", async () => {
  const { platform, tellLink } = setup({ session: async () => INFO });
  platform.start(() => {});
  await flush();

  tellLink("reconnecting");
  expect(useSession.getState()).toMatchObject({
    status: "active",
    link: "reconnecting",
  });
  tellLink("sessionEnded");
  expect(useSession.getState().status).toBe("ended");
});

test("the web edition has no file picker and uses the browser's clipboard", async () => {
  const { platform, written } = setup({ session: async () => INFO });
  expect(platform.kind).toBe("web");
  expect(platform.canPickPaths()).toBe(false);
  await expect(platform.pickPath({ directory: false })).rejects.toMatchObject({
    code: "Unsupported",
    message: "The web edition has no file picker",
  });
  await platform.copyText("u-1");
  expect(written).toEqual(["u-1"]);
  await expect(platform.readClipboardText()).resolves.toBe("pasted");
});

test("where the browser gives no clipboard, copy and paste fail with a message", async () => {
  const { platform } = setup({ session: async () => INFO, clipboard: false });
  const refused = {
    code: "Unsupported",
    message: "This browser gives the page no clipboard",
  };
  await expect(platform.copyText("u-1")).rejects.toMatchObject(refused);
  await expect(platform.readClipboardText()).rejects.toMatchObject(refused);
});
