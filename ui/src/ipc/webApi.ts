import { call, request } from "./client";

/** The signed-in person and their session (web contracts 2.3). */
export interface SessionInfo {
  /** The provider's values, without prefixes. */
  user: { name: string; groups: string[] };
  admin: boolean;
  /** Capability flags; the page hides what needs a flag that is absent. */
  capabilities: string[];
  idleEndsAt: string;
  endsAt: string;
  serverTime: string;
  idleWarningSeconds: number;
  version: string;
  beta: boolean;
}

export interface LogoutAnswer {
  /** The provider's end-session page, or null when it has none. */
  endSessionUrl: string | null;
}

/**
 * The calls only the web edition has. They never go in `api.ts`, whose commands must all
 * be registered Tauri commands (web contracts, section 5).
 */
export const webApi = {
  /** `GET /api/session`: a 401 means there is no session. It does not count as activity. */
  session: () => request<SessionInfo>("GET", "/api/session"),
  /** The session again; it does not count as activity. */
  sessionInfo: () => call<SessionInfo>("session_info"),
  /** Counts as activity and moves `idleEndsAt`. */
  sessionTouch: () => call<SessionInfo>("session_touch"),
  /** Ends the session and clears its cookie. */
  logout: () => request<LogoutAnswer>("POST", "/auth/logout"),
};

/** The sign-in address that brings the person back to this path and query. */
export function signInUrl(page: { pathname: string; search: string }): string {
  return `/auth/login?returnTo=${encodeURIComponent(page.pathname + page.search)}`;
}
