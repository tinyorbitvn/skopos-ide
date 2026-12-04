import type { TerminalEnvVar } from "../../ipc/generated/TerminalEnvVar";

/** A variable row of the draft; `key` only keeps React rows stable and is never saved. */
export type EnvRow = TerminalEnvVar & { key: string };

let nextKey = 0;

export function newRow(): EnvRow {
  nextKey += 1;
  return { key: `env-new-${nextKey}`, name: "", value: "", secret: false };
}

export function rowsFrom(vars: TerminalEnvVar[]): EnvRow[] {
  return vars.map((v, i) => ({ ...v, key: `env-${i}` }));
}

export function varsFrom(rows: EnvRow[]): TerminalEnvVar[] {
  return rows.map(({ name, value, secret }) => ({
    name: name.trim(),
    value: secret ? "" : value,
    secret,
  }));
}

export const NAME_ERROR =
  "Use letters, digits and _, not starting with a digit";
const MAX_PLAIN_BYTES = 32 * 1024;
const MAX_SECRET_BYTES = 1024;
const bytes = (s: string) => new TextEncoder().encode(s).length;

function nameError(name: string): string | null {
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) return NAME_ERROR;
  if (name.length > 128) return "A name can be at most 128 characters";
  const upper = name.toUpperCase();
  if (upper === "PATH") return "PATH is set by the app";
  if (upper === "KUBECONFIG") return "KUBECONFIG is set by the app";
  if (upper.startsWith("SKOPOS_")) return "SKOPOS_ names are reserved";
  return null;
}

/** Whether `name` has a saved value; the keychain account ignores case, so this does too. */
export function isSaved(saved: string[], name: string): boolean {
  const upper = name.trim().toUpperCase();
  return saved.some((s) => s.toUpperCase() === upper);
}

export function envErrors(
  rows: EnvRow[],
  typed: Record<string, string>,
  saved: string[],
): Record<string, { name?: string; value?: string }> {
  const errors: Record<string, { name?: string; value?: string }> = {};
  const seen = new Set<string>();
  for (const row of rows) {
    const name = row.name.trim();
    const problem: { name?: string; value?: string } = {};
    const bad = nameError(name);
    if (bad !== null) problem.name = bad;
    else if (seen.has(name.toUpperCase()))
      problem.name = "Another variable has this name";
    seen.add(name.toUpperCase());
    const value = row.secret ? (typed[row.key] ?? "") : row.value;
    if (value.includes("\0"))
      problem.value = "A value cannot contain a NUL character";
    else if (row.secret && bytes(value) > MAX_SECRET_BYTES)
      problem.value = "A secret value can be at most 1024 bytes";
    else if (!row.secret && bytes(value) > MAX_PLAIN_BYTES)
      problem.value = "A value can be at most 32 KiB";
    else if (row.secret && value === "" && !isSaved(saved, name))
      problem.value = "Enter a value";
    if (problem.name || problem.value) errors[row.key] = problem;
  }
  return errors;
}

export function secretValuesToSave(
  rows: EnvRow[],
  typed: Record<string, string>,
): { name: string; value: string }[] {
  return rows
    .filter((row) => row.secret && (typed[row.key] ?? "") !== "")
    .map((row) => ({ name: row.name.trim(), value: typed[row.key] ?? "" }));
}
