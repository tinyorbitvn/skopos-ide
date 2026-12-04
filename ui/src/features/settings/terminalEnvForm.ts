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
