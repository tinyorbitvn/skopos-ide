import type { ErrorCode } from "./generated/ErrorCode";
import { type HttpMethod, transport } from "./transport";

export class IpcFailure extends Error {
  code: ErrorCode;
  details?: string;

  constructor(code: ErrorCode, message: string, details?: string) {
    super(message);
    this.name = "IpcFailure";
    this.code = code;
    this.details = details;
  }
}

function isIpcError(
  value: unknown,
): value is { code: ErrorCode; message: string; details?: string | null } {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    "message" in value
  );
}

function toFailure(error: unknown): IpcFailure {
  if (isIpcError(error)) {
    return new IpcFailure(
      error.code,
      error.message,
      error.details ?? undefined,
    );
  }
  return new IpcFailure(
    "Internal",
    error instanceof Error ? error.message : String(error),
  );
}

/** Calls a backend command. Every rejection is an `IpcFailure`. */
export async function call<T>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> {
  try {
    return await transport.invoke<T>(cmd, args);
  } catch (error) {
    throw toFailure(error);
  }
}

/**
 * Sends a request outside `/api/call/`, such as `GET /api/session`. Only the web edition
 * has these; the desktop rejects them as `Unsupported`. Every rejection is an `IpcFailure`.
 */
export async function request<T>(method: HttpMethod, path: string): Promise<T> {
  try {
    return await transport.request<T>(method, path);
  } catch (error) {
    throw toFailure(error);
  }
}

export function failureMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
