import { act, renderHook } from "@testing-library/react";
import { beforeEach, expect, test } from "vitest";
import type { SessionInfo } from "../ipc/webApi";
import { WIRE } from "../test/wireFixtures";
import {
  capabilitiesOf,
  linkChanged,
  resetSessionForTest,
  sessionFailed,
  sessionSignedOut,
  sessionStarted,
  useCapability,
  useSession,
} from "./session";

const INFO = (WIRE.session.body as { ok: SessionInfo }).ok;

beforeEach(() => {
  resetSessionForTest();
});

test("the desktop has no web session and every flag but admin", () => {
  const state = useSession.getState();
  expect(state.status).toBe("desktop");
  expect(state.link).toBe("open");
  expect([...state.capabilities].sort()).toEqual([
    "nodeShell",
    "secretValues",
    "serviceAccountKubeconfig",
  ]);
});

test("the web edition starts loading with no flags, then holds the session and its known flags", () => {
  resetSessionForTest("web");
  expect(useSession.getState()).toMatchObject({
    status: "loading",
    info: null,
    link: "connecting",
  });
  expect(useSession.getState().capabilities.size).toBe(0);

  sessionStarted(INFO);
  const state = useSession.getState();
  expect(state.status).toBe("active");
  expect(state.info).toEqual(INFO);
  expect([...state.capabilities].sort()).toEqual(["nodeShell", "secretValues"]);
});

test("unknown capability flags are ignored", () => {
  expect([
    ...capabilitiesOf({
      ...INFO,
      capabilities: ["admin", "teleport", "serviceAccountKubeconfig"],
    }),
  ]).toEqual(["admin", "serviceAccountKubeconfig"]);
});

test("a lost socket keeps the session; a session that ends during work turns the store to ended for good", () => {
  resetSessionForTest("web");
  sessionStarted(INFO);
  linkChanged("open");
  linkChanged("reconnecting");
  expect(useSession.getState()).toMatchObject({
    status: "active",
    link: "reconnecting",
  });

  linkChanged("sessionEnded");
  expect(useSession.getState()).toMatchObject({
    status: "ended",
    link: "sessionEnded",
    info: INFO,
  });
  sessionStarted(INFO);
  expect(useSession.getState().status).toBe("ended");
});

test("a session that ends while the page still loads is left to the sign-in redirect", () => {
  resetSessionForTest("web");
  linkChanged("sessionEnded");
  expect(useSession.getState().status).toBe("loading");
  sessionSignedOut(null);
  expect(useSession.getState()).toMatchObject({
    status: "signedOut",
    authError: null,
  });
});

test("a failed sign-in keeps its reason; a failed session request keeps the message", () => {
  resetSessionForTest("web");
  sessionSignedOut("denied");
  expect(useSession.getState()).toMatchObject({
    status: "signedOut",
    authError: "denied",
  });

  resetSessionForTest("web");
  sessionFailed("The server could not be reached: Failed to fetch");
  expect(useSession.getState()).toMatchObject({
    status: "failed",
    error: "The server could not be reached: Failed to fetch",
  });
});

test("useCapability follows the session's flags", () => {
  resetSessionForTest("web");
  const { result } = renderHook(() => useCapability("secretValues"));
  expect(result.current).toBe(false);
  act(() => sessionStarted(INFO));
  expect(result.current).toBe(true);
  act(() => sessionStarted({ ...INFO, capabilities: [] }));
  expect(result.current).toBe(false);
});
