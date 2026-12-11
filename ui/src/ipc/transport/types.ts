import type { ErrorCode } from "../generated/ErrorCode";

/** The first window; closing it quits the app (spec P32, P34). A web page is always this one. */
export const MAIN_WINDOW = "main";

/** Ends a listener or a link-state subscription. */
export type Unlisten = () => void;

export type HttpMethod = "GET" | "POST";

export interface ListenOptions {
  /**
   * Only the events the backend sends to this window. Tauri hands a targeted event to every
   * listener that names no target, in every window, so these listeners name their own.
   */
  ownWindow?: boolean;
}

/**
 * The web edition's WebSocket: `connecting` until the first socket opens, `reconnecting`
 * while it waits to open another. `sessionEnded`, `refused` and `replaced` are final: the
 * page does not reconnect. The desktop transport is always `open`.
 */
export type LinkState =
  | "connecting"
  | "open"
  | "reconnecting"
  | "sessionEnded"
  | "refused"
  | "replaced";

export type FinalLinkState = "sessionEnded" | "refused" | "replaced";

export function isFinal(state: LinkState): state is FinalLinkState {
  return (
    state === "sessionEnded" || state === "refused" || state === "replaced"
  );
}

/** How the page reaches the backend: Tauri IPC on the desktop, HTTP and a WebSocket on the web. */
export interface Transport {
  readonly kind: "tauri" | "web";
  /** Runs a command. A rejection carries the backend's `code` and `message`. */
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  /** A channel argument of a stream command; `onMessage` receives each of its messages. */
  channel<T>(onMessage: (message: T) => void): object;
  listen<T>(
    event: string,
    handler: (payload: T) => void,
    options?: ListenOptions,
  ): Promise<Unlisten>;
  windowLabel(): string;
  /** A request outside `/api/call/`, such as `GET /api/session`; the desktop has none. */
  request<T>(method: HttpMethod, path: string): Promise<T>;
  linkState(): LinkState;
  onLinkState(listener: (state: LinkState) => void): Unlisten;
}

/** A failure the transport reports itself; `call()` turns it into an `IpcFailure`. */
export class TransportFailure extends Error {
  readonly code: ErrorCode;
  readonly details: string | null;
  /** The HTTP status of the answer, or 0 when there was none. */
  readonly status: number;

  constructor(
    code: ErrorCode,
    message: string,
    status = 0,
    details: string | null = null,
  ) {
    super(message);
    this.name = "TransportFailure";
    this.code = code;
    this.status = status;
    this.details = details;
  }
}
