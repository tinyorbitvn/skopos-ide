import { Button, ErrorNotice } from "../../design";
import { api } from "../../ipc/api";
import { useCloudWizard } from "../../stores/cloudWizard";
import styles from "./CloudWizardDialog.module.css";
import { useCloudRun } from "./useCloudRun";

const COMMAND = "gcloud components install gke-gcloud-auth-plugin --quiet";

/** For a gcloud that apt or yum installed (plan deviation 44). The app never runs them. */
const PACKAGE_COMMANDS = [
  "sudo apt-get install google-cloud-cli-gke-gcloud-auth-plugin",
  "sudo yum install google-cloud-cli-gke-gcloud-auth-plugin",
];

/**
 * Installs gke-gcloud-auth-plugin with gcloud's component manager (cloud wizard spec §5.1, plan
 * deviation 44). The run is the wizard's, as a sign-in is: closing the wizard asks first, and
 * picking another cloud cancels it. A failure shows its message; when gcloud itself failed,
 * core's `installFailed` adds the package commands or the command to run in a terminal.
 */
export function PluginInstall(props: { onInstalled(): void }) {
  const setRunId = useCloudWizard((s) => s.setRunId);
  const run = useCloudRun({
    onRunId: setRunId,
    onFinished: (ok) => {
      if (ok) props.onInstalled();
    },
  });
  const { running, lines, result, installHelp } = run.view;

  function install(): void {
    void run.start((onEvent) =>
      api.cloudInstallPlugin("gkeGcloudAuthPlugin", onEvent),
    );
  }

  if (running) {
    return (
      <div className={styles.form} data-testid="cloud-plugin">
        <pre className={styles.lines} data-testid="cloud-install-lines">
          {lines.length > 0 ? lines.join("\n") : `Running ${COMMAND}`}
        </pre>
        <div>
          <Button onClick={run.cancel} data-testid="cloud-install-cancel">
            Cancel install
          </Button>
        </div>
      </div>
    );
  }
  return (
    <div className={styles.form} data-testid="cloud-plugin">
      {result !== null && !result.ok ? (
        <>
          <div data-testid="cloud-install-error">
            <ErrorNotice
              title="Install failed"
              message={result.message ?? "gcloud components install failed."}
            />
          </div>
          {installHelp === "packages" ? (
            <div data-testid="cloud-install-packages">
              <p className={styles.hint}>
                If apt or yum installed gcloud, install the plugin with its
                package instead:
              </p>
              {PACKAGE_COMMANDS.map((command) => (
                <code key={command} className={styles.command}>
                  {command}
                </code>
              ))}
            </div>
          ) : null}
          {installHelp === "terminal" ? (
            <p className={styles.hint} data-testid="cloud-install-terminal">
              Or run <code>{COMMAND}</code> in a terminal, then Check again.
            </p>
          ) : null}
        </>
      ) : null}
      <p className={styles.hint}>
        Runs <code>{COMMAND}</code>
      </p>
      <div>
        <Button onClick={install} data-testid="cloud-plugin-install">
          Install with gcloud
        </Button>
      </div>
    </div>
  );
}
