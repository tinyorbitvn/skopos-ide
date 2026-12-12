import { getVersion } from "@tauri-apps/api/app";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import { open } from "@tauri-apps/plugin-dialog";
import type { Platform } from "./types";

/** The desktop: Tauri's version, the clipboard plugin and the system dialog. */
export const tauriPlatform: Platform = {
  kind: "tauri",
  start: (render) => render(),
  appVersion: () => getVersion(),
  copyText: (text) => writeText(text),
  readClipboardText: () => readText(),
  canPickPaths: () => true,
  pickPath: async ({ directory }) => {
    const picked = await open({ directory, multiple: false });
    return typeof picked === "string" ? picked : null;
  },
};
