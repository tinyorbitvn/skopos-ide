import { expect, test } from "vitest";
import { platform } from "../../platform";
import { transport } from "./index";

/** `vitest run` runs the desktop edition; `vitest run --mode web` the web one (vite.config.ts). */
const EDITION = import.meta.env.MODE === "web" ? "web" : "tauri";

test("the build mode picks the transport and the platform", () => {
  expect(transport.kind).toBe(EDITION);
  expect(platform.kind).toBe(EDITION);
});
