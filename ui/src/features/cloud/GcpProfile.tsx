import { type ReactNode, useState } from "react";
import { Button, EmptyState, ErrorNotice, Input, Spinner } from "../../design";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { GcpConfiguration } from "../../ipc/generated/GcpConfiguration";
import { useCloudWizard } from "../../stores/cloudWizard";
import styles from "./CloudWizardDialog.module.css";
import { useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/**
 * Step 2 for Google Cloud: a gcloud configuration, which scopes every gcloud run (cloud wizard
 * spec §8.3, plan deviation 52). A new one is created without activating it (deviation 40).
 */
export function GcpProfile(props: { onCancel(): void }) {
  const chosen = useCloudWizard((s) => s.gcpConfiguration);
  const choose = useCloudWizard((s) => s.setGcpConfiguration);
  const goTo = useCloudWizard((s) => s.goTo);
  const {
    load: list,
    reload,
    replace,
  } = useLoad(() => api.cloudGcpConfigurations(), "gcp");
  const [creating, setCreating] = useState(false);

  let body: ReactNode;
  if (list.state === "loading") {
    body = <Spinner label="Reading the gcloud configurations" />;
  } else if (list.state === "error") {
    body = (
      <ErrorNotice
        title="Could not read the gcloud configurations"
        message={list.message}
        onRetry={reload}
      />
    );
  } else if (creating) {
    body = (
      <NewConfigurationForm
        onCreated={(configurations, name) => {
          replace(configurations);
          choose(
            configurations.find((c) => c.name === name) ?? {
              name,
              isActive: false,
              account: null,
              project: null,
            },
          );
          setCreating(false);
        }}
        onDiscard={() => setCreating(false)}
      />
    );
  } else if (list.value.length === 0) {
    body = (
      <EmptyState
        title="No gcloud configurations"
        body="gcloud has no configuration yet. Create one to start."
        action={
          <Button
            variant="primary"
            onClick={() => setCreating(true)}
            data-testid="cloud-gcp-new-configuration"
          >
            New configuration…
          </Button>
        }
      />
    );
  } else {
    body = (
      <>
        <ul
          className={styles.choices}
          aria-label="gcloud configurations"
          data-testid="cloud-gcp-configurations"
        >
          {list.value.map((configuration) => (
            <li key={configuration.name}>
              <label className={styles.choice}>
                <input
                  type="radio"
                  name="cloud-gcp-configuration"
                  checked={chosen?.name === configuration.name}
                  onChange={() => choose(configuration)}
                  data-testid={`cloud-gcp-configuration-${configuration.name}`}
                />
                <span className={styles.choiceText}>
                  <strong>{configuration.name}</strong>
                  <span className={styles.choiceDetail}>
                    {detail(configuration)}
                  </span>
                </span>
              </label>
            </li>
          ))}
        </ul>
        <div>
          <Button
            onClick={() => setCreating(true)}
            data-testid="cloud-gcp-new-configuration"
          >
            New configuration…
          </Button>
        </div>
      </>
    );
  }

  return (
    <>
      {body}
      <WizardFooter onBack={() => goTo(1)} onCancel={props.onCancel}>
        <Button
          variant="primary"
          disabled={chosen === null || creating}
          onClick={() => goTo(3)}
          data-testid="cloud-next"
        >
          Next
        </Button>
      </WizardFooter>
    </>
  );
}

/** "Active · dev@example.com · my-proj", with "No account" or "No project" for a gap. */
function detail(configuration: GcpConfiguration): string {
  const parts = [
    configuration.account ?? "No account",
    configuration.project ?? "No project",
  ];
  if (configuration.isActive) parts.unshift("Active");
  return parts.join(" · ");
}

/** gcloud's configuration name rule, which core checks too (plan deviation 53). */
const CONFIGURATION_NAME = /^[a-z][a-z0-9-]{0,63}$/;

function NewConfigurationForm(props: {
  onCreated(configurations: GcpConfiguration[], name: string): void;
  onDiscard(): void;
}) {
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const trimmed = name.trim();
  const invalid = trimmed !== "" && !CONFIGURATION_NAME.test(trimmed);

  async function create(): Promise<void> {
    setBusy(true);
    setError(null);
    try {
      props.onCreated(await api.cloudGcpConfigurationCreate(trimmed), trimmed);
    } catch (failure) {
      setError(failureMessage(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className={styles.form} data-testid="cloud-gcp-configuration-form">
      <Input
        label="Configuration name"
        help="Lowercase letters, digits and hyphens, starting with a letter"
        error={
          invalid
            ? "Use lowercase letters, digits and hyphens, and start with a letter."
            : undefined
        }
        value={name}
        onChange={(e) => setName(e.target.value)}
        data-testid="cloud-gcp-configuration-name"
      />
      <p className={styles.hint}>
        Runs gcloud config configurations create{" "}
        {trimmed === "" ? "NAME" : trimmed} --no-activate
      </p>
      {error !== null ? (
        <p role="alert" className={styles.error}>
          {error}
        </p>
      ) : null}
      <div className={styles.footer}>
        <span className={styles.spacer} />
        <Button variant="ghost" onClick={props.onDiscard}>
          Discard
        </Button>
        <Button
          variant="primary"
          loading={busy}
          disabled={trimmed === "" || invalid}
          onClick={() => void create()}
          data-testid="cloud-gcp-configuration-create"
        >
          Create
        </Button>
      </div>
    </div>
  );
}
