import type { ErrorCode } from "../generated/ErrorCode";
import type { IpcError } from "../generated/IpcError";
import { type FinalLinkState, TransportFailure } from "./types";

export const CSRF_HEADER = "X-Skopos-Csrf";
export const TAB_HEADER = "X-Skopos-Tab";

/** The server sends a heartbeat every 20 seconds; none for this long means the socket is lost. */
export const HEARTBEAT_TIMEOUT_MS = 45_000;

/** The waits before each new socket: 1, 2, 4, 8 and 15 seconds, then 15 seconds each time. */
export const BACKOFF_MS: readonly number[] = [1000, 2000, 4000, 8000, 15000];

/** The wait before a stream command is sent again after `409 Tab not connected`. */
export const CONFLICT_RETRY_MS = 250;

export const SESSION_ENDED: IpcError = {
  code: "Unauthorized",
  message: "Session ended",
  details: null,
};

export const CONNECTION_LOST: IpcError = {
  code: "Unreachable",
  message: "Connection lost",
  details: null,
};

const REFUSED: IpcError = {
  code: "Forbidden",
  message: "The server refused this page's connection",
  details: null,
};

const REPLACED: IpcError = {
  code: "Conflict",
  message: "Another browser tab took over this connection",
  details: null,
};

const ERROR_CODES: readonly ErrorCode[] = [
  "Unauthorized",
  "Forbidden",
  "NotFound",
  "Conflict",
  "Unreachable",
  "InvalidInput",
  "ToolMissing",
  "Cancelled",
  "Unsupported",
  "Internal",
];

/** The code of a failed answer whose body holds no readable error (contracts 2.2). */
const STATUS_CODES: Readonly<Record<number, ErrorCode>> = {
  400: "InvalidInput",
  401: "Unauthorized",
  403: "Forbidden",
  404: "NotFound",
  409: "Conflict",
  429: "Unsupported",
  503: "Unreachable",
};

export function backoffMs(attempt: number): number {
  return BACKOFF_MS[Math.min(attempt, BACKOFF_MS.length - 1)];
}

export type Frame =
  | { kind: "channel"; channel: number; payload: unknown }
  | { kind: "bytes"; channel: number; bytes: ArrayBuffer }
  | { kind: "event"; name: string; payload: unknown }
  | { kind: "heartbeat"; serverTime: number };

/** One frame from the server (contracts 2.5), or null for anything else. */
export function parseFrame(data: unknown): Frame | null {
  if (data instanceof ArrayBuffer) {
    if (data.byteLength < 4) return null;
    const channel = new DataView(data).getUint32(0, false);
    return { kind: "bytes", channel, bytes: data.slice(4) };
  }
  if (typeof data !== "string") return null;
  let value: unknown;
  try {
    value = JSON.parse(data);
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null) return null;
  const frame = value as Record<string, unknown>;
  if (typeof frame.c === "number") {
    return { kind: "channel", channel: frame.c, payload: frame.d ?? null };
  }
  if (typeof frame.e === "string") {
    return { kind: "event", name: frame.e, payload: frame.d ?? null };
  }
  if (typeof frame.h === "number") {
    return { kind: "heartbeat", serverTime: frame.h };
  }
  return null;
}

export type CloseOutcome = FinalLinkState | "lost";

/** What a close code means for the page (contracts 2.5). */
export function closeOutcome(code: number): CloseOutcome {
  if (code === 4401) return "sessionEnded";
  if (code === 4403) return "refused";
  if (code === 4409) return "replaced";
  return "lost";
}

/** Why streams and calls fail once the link reached a final state. */
export function finalError(state: FinalLinkState): IpcError {
  if (state === "sessionEnded") return SESSION_ENDED;
  if (state === "refused") return REFUSED;
  return REPLACED;
}

export function failureOf(error: IpcError, status = 0): TransportFailure {
  return new TransportFailure(error.code, error.message, status, error.details);
}

/** The error to hand a stream's caller for any rejection. */
export function errorOf(error: unknown): IpcError {
  if (error instanceof TransportFailure) {
    return { code: error.code, message: error.message, details: error.details };
  }
  const message = error instanceof Error ? error.message : String(error);
  return { code: "Internal", message, details: null };
}

function asIpcError(value: unknown): IpcError | null {
  if (typeof value !== "object" || value === null) return null;
  const error = value as Record<string, unknown>;
  const code = ERROR_CODES.find((known) => known === error.code);
  const message = error.message;
  if (code === undefined || typeof message !== "string") return null;
  const details = typeof error.details === "string" ? error.details : null;
  return { code, message, details };
}

/**
 * Reads the answer of `/api/call/…`, `/api/session` or `/auth/logout` (contracts 2.2): the
 * `ok` value of a 200, or a `TransportFailure` with the server's code and message, or with
 * the status's code when the body holds no readable error.
 */
export function readAnswer(status: number, body: unknown): unknown {
  const answer =
    typeof body === "object" && body !== null
      ? (body as Record<string, unknown>)
      : null;
  if (status === 200 && answer !== null && "ok" in answer) return answer.ok;
  const error = answer === null ? null : asIpcError(answer.error);
  if (error !== null) throw failureOf(error, status);
  if (status === 200) {
    throw new TransportFailure(
      "Internal",
      "The server's answer could not be read",
      status,
    );
  }
  throw new TransportFailure(
    STATUS_CODES[status] ?? "Internal",
    `The server answered HTTP ${status}`,
    status,
  );
}
