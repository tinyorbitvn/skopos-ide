import { failureMessage, IpcFailure } from "../ipc/client";
import { type LinkState, transport, type Unlisten } from "../ipc/transport";
import { type SessionInfo, signInUrl, webApi } from "../ipc/webApi";
import {
  linkChanged,
  sessionFailed,
  sessionSignedOut,
  sessionStarted,
  useSession,
} from "../stores/session";
import type { Platform } from "./types";

/** The parts of `window.location` the web platform uses. */
export interface PageLocation {
  readonly pathname: string;
  readonly search: string;
  assign(url: string): void;
}

/** What the web platform needs from the browser and the server; tests pass their own. */
export interface WebPlatformDeps {
  page(): PageLocation;
  session(): Promise<SessionInfo>;
  onLinkState(listener: (state: LinkState) => void): Unlisten;
  /** The browser's clipboard, or null where it gives the page none (a page not on https). */
  clipboard(): Pick<Clipboard, "readText" | "writeText"> | null;
}

const NO_CLIPBOARD = "This browser gives the page no clipboard";

function unsupported(message: string): Promise<never> {
  return Promise.reject(new IpcFailure("Unsupported", message));
}

/** The web edition: the session decides whether the page draws (spec 5.15). */
export function createWebPlatform(deps: WebPlatformDeps): Platform {
  return {
    kind: "web",
    start(render) {
      deps.onLinkState(linkChanged);
      void deps.session().then(
        (info) => {
          sessionStarted(info);
          render();
        },
        (error: unknown) => {
          if (error instanceof IpcFailure && error.code === "Unauthorized") {
            const page = deps.page();
            const authError = new URLSearchParams(page.search).get("authError");
            sessionSignedOut(authError);
            // A failed sign-in came back with `authError`: going to the provider again could loop.
            if (authError === null) page.assign(signInUrl(page));
            return;
          }
          sessionFailed(failureMessage(error));
          render();
        },
      );
    },
    appVersion() {
      const info = useSession.getState().info;
      if (info === null) return unsupported("The version is not known yet");
      return Promise.resolve(info.version);
    },
    copyText(text) {
      const clipboard = deps.clipboard();
      if (clipboard === null) return unsupported(NO_CLIPBOARD);
      return clipboard.writeText(text);
    },
    readClipboardText() {
      const clipboard = deps.clipboard();
      if (clipboard === null) return unsupported(NO_CLIPBOARD);
      return clipboard.readText();
    },
    canPickPaths: () => false,
    pickPath: () => unsupported("The web edition has no file picker"),
  };
}

/** The web build's platform. */
export const webPlatform: Platform = createWebPlatform({
  page: () => ({
    pathname: window.location.pathname,
    search: window.location.search,
    assign: (url: string) => window.location.assign(url),
  }),
  session: () => webApi.session(),
  onLinkState: (listener) => transport.onLinkState(listener),
  clipboard: () => ("clipboard" in navigator ? navigator.clipboard : null),
});
