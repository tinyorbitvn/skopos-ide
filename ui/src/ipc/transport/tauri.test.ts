import { Channel } from "@tauri-apps/api/core";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { expect, test } from "vitest";
import { mockBackend } from "../../test/ipc";
import { IpcFailure, request } from "../client";
import { MAIN_WINDOW, transport } from "./index";
import { tauriTransport } from "./tauri";

test("Vitest runs the desktop edition: the Tauri transport, always open", () => {
  expect(transport).toBe(tauriTransport);
  expect(transport.kind).toBe("tauri");
  expect(transport.linkState()).toBe("open");
  const states: string[] = [];
  const unlisten = transport.onLinkState((state) => states.push(state));
  unlisten();
  expect(states).toEqual([]);
});

test("a channel argument is a Tauri Channel that reaches the command and hands over its messages", async () => {
  const backend = mockBackend({ resources_subscribe: () => "sub-1" });
  const seen: number[] = [];
  const id = await transport.invoke<string>("resources_subscribe", {
    clusterId: "c1",
    onEvent: transport.channel<number>((n) => seen.push(n)),
  });
  expect(id).toBe("sub-1");
  const channel = backend.callsTo("resources_subscribe")[0]?.onEvent;
  expect(channel).toBeInstanceOf(Channel);
  (channel as Channel<number>).onmessage(3);
  expect(seen).toEqual([3]);
});

test("a listener for this window names it as the target; any other names none", async () => {
  const listens: unknown[] = [];
  mockIPC((cmd, args) => {
    if (cmd === "plugin:event|listen") listens.push(args);
    return 1;
  });
  mockWindows("window-3");

  await transport.listen("menu://command", () => {}, { ownWindow: true });
  await transport.listen("catalog://changed", () => {});

  expect(listens).toEqual([
    expect.objectContaining({
      event: "menu://command",
      target: { kind: "WebviewWindow", label: "window-3" },
    }),
    expect.objectContaining({
      event: "catalog://changed",
      target: { kind: "Any" },
    }),
  ]);
  expect(transport.windowLabel()).toBe("window-3");
});

test("the window label is main when Tauri names no window", () => {
  expect(transport.windowLabel()).toBe(MAIN_WINDOW);
  expect(MAIN_WINDOW).toBe("main");
});

test("the desktop has no web session: request fails as Unsupported, as an IpcFailure", async () => {
  await expect(transport.request("GET", "/api/session")).rejects.toMatchObject({
    code: "Unsupported",
    message: "The desktop app has no web session",
  });
  const failure = await request("GET", "/api/session").catch(
    (error: unknown) => error,
  );
  expect(failure).toBeInstanceOf(IpcFailure);
  expect(failure).toMatchObject({ code: "Unsupported" });
});
