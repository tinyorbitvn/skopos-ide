import { Channel, invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import {
  type ListenOptions,
  MAIN_WINDOW,
  type Transport,
  TransportFailure,
  type Unlisten,
} from "./types";

/**
 * This window's label: `main` or `window-<n>` (P32). Outside Tauri, as in tests that
 * mock no window, it is `main`.
 */
function windowLabel(): string {
  try {
    return getCurrentWebviewWindow().label;
  } catch {
    return MAIN_WINDOW;
  }
}

/** The desktop transport: Tauri's `invoke`, `Channel` and `listen`, called as the app always has. */
export const tauriTransport: Transport = {
  kind: "tauri",
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
    return tauriInvoke<T>(command, args);
  },
  channel<T>(onMessage: (message: T) => void): object {
    return new Channel<T>(onMessage);
  },
  listen<T>(
    event: string,
    handler: (payload: T) => void,
    options?: ListenOptions,
  ): Promise<Unlisten> {
    if (options?.ownWindow) {
      return tauriListen<T>(event, (message) => handler(message.payload), {
        target: { kind: "WebviewWindow", label: windowLabel() },
      });
    }
    return tauriListen<T>(event, (message) => handler(message.payload));
  },
  windowLabel,
  request<T>(): Promise<T> {
    return Promise.reject(
      new TransportFailure("Unsupported", "The desktop app has no web session"),
    );
  },
  linkState: () => "open",
  onLinkState: () => () => {},
};
