import { create } from "zustand";
import { type LinkState, transport } from "../ipc/transport";
import type { SessionInfo } from "../ipc/webApi";

/** The capability flags of web contracts 2.3. Unknown flags are ignored. */
export const CAPABILITIES = [
  "nodeShell",
  "secretValues",
  "serviceAccountKubeconfig",
  "admin",
] as const;

export type Capability = (typeof CAPABILITIES)[number];

/** The desktop offers all of it; there is no admin page there. */
const DESKTOP_CAPABILITIES: ReadonlySet<Capability> = new Set<Capability>([
  "nodeShell",
  "secretValues",
  "serviceAccountKubeconfig",
]);

/**
 * `desktop`: no web session. `loading`: the web page asks `GET /api/session`. `active`: a
 * session. `signedOut`: none at start; the page went to sign-in, or a failed sign-in came
 * back with `authError`. `ended`: the session ended during work. `failed`: the session
 * request failed for another reason.
 */
export type SessionStatus =
  | "desktop"
  | "loading"
  | "active"
  | "signedOut"
  | "ended"
  | "failed";

export interface SessionState {
  status: SessionStatus;
  info: SessionInfo | null;
  capabilities: ReadonlySet<Capability>;
  /** The `authError` of `/?authError=…`: `denied`, `not_allowed`, `expired` or `failed`. */
  authError: string | null;
  /** Why `GET /api/session` failed, other than a 401. */
  error: string | null;
  link: LinkState;
}

function initialState(kind: "tauri" | "web"): SessionState {
  if (kind === "tauri") {
    return {
      status: "desktop",
      info: null,
      capabilities: DESKTOP_CAPABILITIES,
      authError: null,
      error: null,
      link: "open",
    };
  }
  return {
    status: "loading",
    info: null,
    capabilities: new Set(),
    authError: null,
    error: null,
    link: "connecting",
  };
}

export const useSession = create<SessionState>()(() =>
  initialState(transport.kind),
);

export function capabilitiesOf(info: SessionInfo): ReadonlySet<Capability> {
  const flags = new Set<Capability>();
  for (const flag of info.capabilities) {
    const known = CAPABILITIES.find((capability) => capability === flag);
    if (known !== undefined) flags.add(known);
  }
  return flags;
}

/** The session the server answered. Ignored once the session ended. */
export function sessionStarted(info: SessionInfo): void {
  if (useSession.getState().status === "ended") return;
  useSession.setState({
    status: "active",
    info,
    capabilities: capabilitiesOf(info),
    error: null,
  });
}

/** No session at start. */
export function sessionSignedOut(authError: string | null): void {
  useSession.setState({
    status: "signedOut",
    info: null,
    capabilities: new Set(),
    authError,
  });
}

export function sessionFailed(message: string): void {
  useSession.setState({ status: "failed", error: message });
}

/** The WebSocket's state; `sessionEnded` during work ends the session. */
export function linkChanged(link: LinkState): void {
  if (link === "sessionEnded" && useSession.getState().status === "active") {
    useSession.setState({ link, status: "ended" });
    return;
  }
  useSession.setState({ link });
}

/** Whether this person may use what needs `flag`. Always true on the desktop except `admin`. */
export function useCapability(flag: Capability): boolean {
  return useSession((state) => state.capabilities.has(flag));
}

export function resetSessionForTest(
  kind: "tauri" | "web" = transport.kind,
): void {
  useSession.setState(initialState(kind), true);
}
