/** The form of a tab id (web contracts, section 1). */
export const TAB_ID_PATTERN = /^[A-Za-z0-9-]{8,64}$/;

let current: string | null = null;

/**
 * This page load's tab id, made with `crypto.randomUUID()` on first use and kept in memory
 * only. It is never stored: a browser copies `sessionStorage` into a duplicated tab, and two
 * pages must never share an id (web contracts, section 1).
 */
export function pageTabId(): string {
  if (current === null) current = crypto.randomUUID();
  return current;
}
