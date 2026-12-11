import { afterEach, expect, test, vi } from "vitest";
import { mockBackend } from "../test/ipc";
import { WIRE } from "../test/wireFixtures";
import { IpcFailure } from "./client";
import { transport } from "./transport";
import { type SessionInfo, signInUrl, webApi } from "./webApi";

const INFO = (WIRE.session.body as { ok: SessionInfo }).ok;

afterEach(() => {
  vi.restoreAllMocks();
});

test("session_info and session_touch are commands that answer the session", async () => {
  const backend = mockBackend({
    session_info: () => INFO,
    session_touch: () => ({ ...INFO, idleEndsAt: "2026-12-11T10:45:00Z" }),
  });
  await expect(webApi.sessionInfo()).resolves.toEqual(INFO);
  await expect(webApi.sessionTouch()).resolves.toMatchObject({
    idleEndsAt: "2026-12-11T10:45:00Z",
  });
  expect(backend.calls.map((sent) => sent.cmd)).toEqual([
    "session_info",
    "session_touch",
  ]);
});

test("session and logout are requests outside /api/call/", async () => {
  const request = vi
    .spyOn(transport, "request")
    .mockResolvedValueOnce(INFO)
    .mockResolvedValueOnce({ endSessionUrl: null });
  await expect(webApi.session()).resolves.toEqual(INFO);
  await expect(webApi.logout()).resolves.toEqual({ endSessionUrl: null });
  expect(request.mock.calls).toEqual([
    ["GET", "/api/session"],
    ["POST", "/auth/logout"],
  ]);
});

test("the desktop has no web session: session() fails as an Unsupported IpcFailure", async () => {
  const failure = await webApi.session().catch((error: unknown) => error);
  expect(failure).toBeInstanceOf(IpcFailure);
  expect(failure).toMatchObject({ code: "Unsupported" });
});

test("signInUrl sends the person back to the path and query they were on", () => {
  expect(
    signInUrl({ pathname: "/clusters/c1/pods", search: "?ns=default&q=a b" }),
  ).toBe(
    "/auth/login?returnTo=%2Fclusters%2Fc1%2Fpods%3Fns%3Ddefault%26q%3Da%20b",
  );
  expect(signInUrl({ pathname: "/", search: "" })).toBe(
    "/auth/login?returnTo=%2F",
  );
});
