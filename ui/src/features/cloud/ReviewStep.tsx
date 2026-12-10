import { useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { Button, ErrorNotice, Input, Spinner } from "../../design";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { ImportOutcome } from "../../ipc/generated/ImportOutcome";
import type { PreparedCluster } from "../../ipc/generated/PreparedCluster";
import { useCatalog } from "../../stores/catalog";
import { useCloudWizard } from "../../stores/cloudWizard";
import styles from "./CloudWizardDialog.module.css";
import { useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/** Core's context name rule (`cloud::validate::context_name`). */
const CONTEXT_NAME = /^[A-Za-z0-9][A-Za-z0-9._/@:-]{0,252}$/;

export function clusterCount(n: number): string {
  return n === 1 ? "1 cluster" : `${n} clusters`;
}

/** What is wrong with each row's context name, by row id. Rows with no problem are left out. */
export function nameProblems(
  rows: { id: string; name: string }[],
  taken: Set<string>,
): Map<string, string> {
  const counts = new Map<string, number>();
  for (const row of rows) counts.set(row.name, (counts.get(row.name) ?? 0) + 1);
  const problems = new Map<string, string>();
  for (const row of rows) {
    if (row.name === "") {
      problems.set(row.id, "Enter a context name.");
    } else if (!CONTEXT_NAME.test(row.name)) {
      problems.set(
        row.id,
        "Use letters, digits and . _ / @ : -, and start with a letter or digit.",
      );
    } else if (taken.has(row.name)) {
      problems.set(
        row.id,
        "A cluster in the catalog already has this context name.",
      );
    } else if ((counts.get(row.name) ?? 0) > 1) {
      problems.set(
        row.id,
        "Another cluster in this list has this context name.",
      );
    }
  }
  return problems;
}

/** The exec command and its variables exactly as staged, or what a certificate stands for. */
function credentialLines(cluster: PreparedCluster): string[] {
  const credential = cluster.credential;
  if (credential === null) return [];
  if (credential.kind === "certificate") return ["Certificate (local account)"];
  return [
    [credential.program, ...credential.args].join(" "),
    ...credential.env.map((v) => `${v.name}=${v.value}`),
  ];
}

/**
 * Step 5 (cloud wizard spec §8.3): core stages each cluster's kubeconfig on entry, the person
 * checks the commands and names, and Add puts them in the catalog. Back discards the staging.
 */
export function ReviewStep(props: { onCancel(): void }) {
  const selected = useCloudWizard((s) => s.selected);
  const provider = useCloudWizard((s) => s.provider);
  const goTo = useCloudWizard((s) => s.goTo);
  const close = useCloudWizard((s) => s.close);
  const catalog = useCatalog((s) => s.clusters);
  const taken = useMemo(
    () => new Set(catalog.map((c) => c.contextName)),
    [catalog],
  );
  const navigate = useNavigate();
  const { load: prepared, reload } = useLoad(
    () => api.cloudImportPrepare(selected),
    selected.map((c) => c.identity).join("\n"),
  );
  const [names, setNames] = useState<Record<string, string>>({});
  const [skipped, setSkipped] = useState<string[]>([]);
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [outcomes, setOutcomes] = useState<ImportOutcome[] | null>(null);

  const rows = prepared.state === "ready" ? prepared.value : [];
  const nameOf = (row: PreparedCluster) =>
    names[row.prepareId] ?? row.contextName;
  const addable = (row: PreparedCluster) =>
    row.failure === null && row.credential !== null;
  const chosen = rows.filter(
    (r) => addable(r) && !skipped.includes(r.prepareId),
  );
  const problems = nameProblems(
    chosen.map((r) => ({ id: r.prepareId, name: nameOf(r) })),
    taken,
  );

  function back(): void {
    api.cloudImportDiscard().catch(() => undefined);
    goTo(4);
  }

  async function add(): Promise<void> {
    setAdding(true);
    setError(null);
    try {
      setOutcomes(
        await api.cloudImportAdd(
          chosen.map((r) => ({
            prepareId: r.prepareId,
            contextName: nameOf(r),
          })),
        ),
      );
    } catch (failure) {
      setError(failureMessage(failure));
    } finally {
      setAdding(false);
    }
  }

  if (outcomes !== null) {
    return (
      <ImportResult
        outcomes={outcomes}
        onOpen={(id) => {
          close();
          void navigate(`/cluster/${id}`);
        }}
        onDone={close}
      />
    );
  }

  return (
    <>
      {prepared.state === "error" ? (
        <ErrorNotice
          title="Could not get the kubeconfigs"
          message={prepared.message}
          onRetry={reload}
        />
      ) : (
        <div className={styles.tableBox}>
          <table className={styles.table}>
            <thead>
              <tr>
                <th className={styles.checkCol} aria-label="Add" />
                <th>Context name</th>
                <th>{provider === "azure" ? "Location" : "Region"}</th>
                <th>Credential</th>
              </tr>
            </thead>
            <tbody>
              {prepared.state === "loading"
                ? selected.map((cluster) => (
                    <tr key={cluster.identity} data-testid="cloud-review-row">
                      <td />
                      <td>{cluster.contextName}</td>
                      <td>{cluster.location}</td>
                      <td>
                        <Spinner label="Getting the kubeconfig…" />
                      </td>
                    </tr>
                  ))
                : rows.map((row) => (
                    <tr key={row.prepareId} data-testid="cloud-review-row">
                      <td>
                        {addable(row) ? (
                          <input
                            type="checkbox"
                            aria-label={`Add ${row.name}`}
                            checked={!skipped.includes(row.prepareId)}
                            onChange={(e) =>
                              setSkipped(
                                e.target.checked
                                  ? skipped.filter((id) => id !== row.prepareId)
                                  : [...skipped, row.prepareId],
                              )
                            }
                          />
                        ) : null}
                      </td>
                      <td>
                        {addable(row) ? (
                          <Input
                            aria-label={`Context name for ${row.name}`}
                            value={nameOf(row)}
                            error={problems.get(row.prepareId)}
                            onChange={(e) =>
                              setNames({
                                ...names,
                                [row.prepareId]: e.target.value.trim(),
                              })
                            }
                            data-testid={`cloud-context-${row.name}`}
                          />
                        ) : (
                          row.contextName
                        )}
                      </td>
                      <td>{row.location}</td>
                      <td>
                        {addable(row) ? (
                          credentialLines(row).map((line) => (
                            <code key={line} className={styles.command}>
                              {line}
                            </code>
                          ))
                        ) : (
                          <p role="alert" className={styles.error}>
                            {row.failure ?? "No credential was staged."}
                          </p>
                        )}
                      </td>
                    </tr>
                  ))}
            </tbody>
          </table>
        </div>
      )}
      <p className={styles.hint}>
        Adding these clusters allows SkoposIDE to run these commands for them.
      </p>
      {error !== null ? (
        <p role="alert" className={styles.error}>
          {error}
        </p>
      ) : null}
      <WizardFooter
        onBack={back}
        backDisabled={adding}
        onCancel={props.onCancel}
      >
        <Button
          variant="primary"
          loading={adding}
          disabled={
            prepared.state !== "ready" ||
            chosen.length === 0 ||
            problems.size > 0
          }
          onClick={() => void add()}
          data-testid="cloud-add"
        >
          Add {clusterCount(chosen.length)}
        </Button>
      </WizardFooter>
    </>
  );
}

function ImportResult(props: {
  outcomes: ImportOutcome[];
  onOpen(clusterId: string): void;
  onDone(): void;
}) {
  const added = props.outcomes.filter((o) => o.clusterId !== null);
  const failed = props.outcomes.filter((o) => o.clusterId === null);
  const first = added[0]?.clusterId ?? null;
  return (
    <>
      <div className={styles.result}>
        <p data-testid="cloud-result">Added {clusterCount(added.length)}</p>
        {failed.length > 0 ? (
          <ul className={styles.failures} aria-label="Not added">
            {failed.map((o) => (
              <li key={o.prepareId}>
                <strong>{o.contextName}</strong>: {o.message ?? "Not added."}
              </li>
            ))}
          </ul>
        ) : null}
      </div>
      <div className={styles.footer}>
        <span className={styles.spacer} />
        {first !== null ? (
          <Button onClick={() => props.onOpen(first)} data-testid="cloud-open">
            Open
          </Button>
        ) : null}
        <Button
          variant="primary"
          onClick={props.onDone}
          data-testid="cloud-done"
        >
          Done
        </Button>
      </div>
    </>
  );
}
