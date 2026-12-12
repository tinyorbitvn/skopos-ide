import { expect, test, vi } from "vitest";
import { mockBackend } from "../test/ipc";
import { platform } from "./index";
import { tauriPlatform } from "./tauri";

test("Vitest runs the desktop edition: the Tauri platform, with a file picker", () => {
  expect(platform).toBe(tauriPlatform);
  expect(platform.kind).toBe("tauri");
  expect(platform.canPickPaths()).toBe(true);
});

test("start draws the page at once", () => {
  const render = vi.fn();
  platform.start(render);
  expect(render).toHaveBeenCalledTimes(1);
});

test("appVersion is the version Tauri reports", async () => {
  mockBackend({});
  await expect(platform.appVersion()).resolves.toBe("0.1.0");
});

test("pickPath opens one file or one folder and answers its path, or null when cancelled", async () => {
  let answer: string | null = "/home/me/.kube/config";
  const backend = mockBackend({ "plugin:dialog|open": () => answer });
  await expect(platform.pickPath({ directory: false })).resolves.toBe(
    "/home/me/.kube/config",
  );
  answer = null;
  await expect(platform.pickPath({ directory: true })).resolves.toBeNull();
  expect(
    backend.callsTo("plugin:dialog|open").map((args) => args.options),
  ).toEqual([
    { directory: false, multiple: false },
    { directory: true, multiple: false },
  ]);
});

test("copyText and readClipboardText go through the clipboard plugin", async () => {
  const backend = mockBackend({
    "plugin:clipboard-manager|write_text": () => null,
    "plugin:clipboard-manager|read_text": () => "pasted",
  });
  await platform.copyText("u-1");
  await expect(platform.readClipboardText()).resolves.toBe("pasted");
  expect(
    backend.callsTo("plugin:clipboard-manager|write_text")[0],
  ).toMatchObject({ text: "u-1" });
});
