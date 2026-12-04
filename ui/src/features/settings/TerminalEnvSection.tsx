import { Button, IconButton, Input, Switch } from "../../design";
import { Plus, Trash2 } from "../../design/icons";
import styles from "./ClusterSettingsScreen.module.css";
import { type EnvRow, isSaved, newRow } from "./terminalEnvForm";

const MAX_ROWS = 64;

/** Cluster settings › Terminal environment (cluster tools spec §6.1). */
export function TerminalEnvSection(props: {
  rows: EnvRow[];
  onChange(rows: EnvRow[]): void;
  /** Secret values as typed, by row key; never in the draft. */
  typed: Record<string, string>;
  onTyped(key: string, value: string): void;
  /** Secret names with a value in the keychain. */
  saved: string[];
  errors: Record<string, { name?: string; value?: string }>;
}) {
  const { rows } = props;
  const patch = (key: string, change: Partial<EnvRow>) =>
    props.onChange(rows.map((r) => (r.key === key ? { ...r, ...change } : r)));
  return (
    <section className={styles.section} data-testid="settings-env">
      <h2 className={styles.heading}>Terminal environment</h2>
      <p className={styles.sub}>
        Set in this cluster's local terminal. Agent terminals and this cluster's
        agent chats get the variables not marked secret. Terminals opened before
        a change keep their variables
      </p>
      {rows.length === 0 ? (
        <p className={styles.sub} data-testid="settings-env-empty">
          No variables
        </p>
      ) : null}
      {rows.map((row, i) => {
        const savedSecret = row.secret && isSaved(props.saved, row.name);
        return (
          <div key={row.key} className={styles.envRow}>
            <Input
              label="Name"
              className={styles.mono}
              value={row.name}
              error={props.errors[row.key]?.name}
              onChange={(e) => patch(row.key, { name: e.target.value })}
              data-testid={`settings-env-${i}-name`}
            />
            <Input
              label="Value"
              className={styles.mono}
              type={row.secret ? "password" : "text"}
              autoComplete="off"
              placeholder={savedSecret ? "Saved" : undefined}
              value={row.secret ? (props.typed[row.key] ?? "") : row.value}
              error={props.errors[row.key]?.value}
              onChange={(e) =>
                row.secret
                  ? props.onTyped(row.key, e.target.value)
                  : patch(row.key, { value: e.target.value })
              }
              data-testid={`settings-env-${i}-value`}
            />
            <Switch
              label="Secret"
              checked={row.secret}
              onChange={(secret) => patch(row.key, { secret, value: "" })}
              testId={`settings-env-${i}-secret`}
            />
            <IconButton
              label={`Remove ${row.name.trim() || "variable"}`}
              icon={<Trash2 size={14} aria-hidden="true" />}
              onClick={() =>
                props.onChange(rows.filter((r) => r.key !== row.key))
              }
              data-testid={`settings-env-${i}-remove`}
            />
          </div>
        );
      })}
      <Button
        size="sm"
        disabled={rows.length >= MAX_ROWS}
        onClick={() => props.onChange([...rows, newRow()])}
        data-testid="settings-env-add"
      >
        <Plus size={14} aria-hidden="true" />
        Add variable
      </Button>
    </section>
  );
}
