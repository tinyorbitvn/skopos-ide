import type { SignInStatus } from "../../ipc/generated/SignInStatus";

/** "Signed in until 14:32", or without the time when the cache gives none. */
export function signedInText(expiresAt: string | null): string {
  if (expiresAt === null) return "Signed in";
  const at = new Date(expiresAt);
  if (Number.isNaN(at.getTime())) return "Signed in";
  return `Signed in until ${at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
}

/**
 * The account when the CLI names one (Azure, Google Cloud), else the expiry (AWS). A truthiness check, so
 * test mocks written before `account` existed still read as AWS.
 */
export function statusText(status: SignInStatus): string {
  if (!status.signedIn) return "Not signed in";
  if (status.account) return `Signed in as ${status.account}`;
  return signedInText(status.expiresAt);
}
