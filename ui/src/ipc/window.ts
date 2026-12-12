import { transport } from "./transport";

/** The first window; closing it quits the app (spec P32, P34). */
export { MAIN_WINDOW } from "./transport";

/**
 * This window's label: `main` or `window-<n>` (P32). Outside Tauri, as in tests that
 * mock no window, it is `main`; a page of the web edition is always `main`.
 */
export function windowLabel(): string {
  return transport.windowLabel();
}
