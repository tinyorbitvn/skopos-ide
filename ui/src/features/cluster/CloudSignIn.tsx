import { useEffect, useState } from "react";
import { Button } from "../../design";
import { api } from "../../ipc/api";
import type { CloudTool } from "../../ipc/generated/CloudTool";
import type { ClusterSignIn } from "../../ipc/generated/ClusterSignIn";
import { openInstallGuide } from "../cloud/CloudStep";
import { useCloudRun } from "../cloud/useCloudRun";
import styles from "./ClusterScreen.module.css";
import { SignInPromptCard } from "./SignInPromptCard";

const BINARIES: Record<CloudTool, string> = {
  aws: "aws",
  az: "az",
  gcloud: "gcloud",
  kubelogin: "kubelogin",
  gkeGcloudAuthPlugin: "gke-gcloud-auth-plugin",
};

/**
 * The CLI sign-in core can run for a cluster whose plugin failed (cloud wizard spec §9), asked
 * while `active`. `undefined` while it asks; null when core does not recognise the plugin, or
 * the call failed.
 */
export function useClusterSignIn(
  id: string,
  active: boolean,
): ClusterSignIn | null | undefined {
  const [answer, setAnswer] = useState<{
    id: string;
    value: ClusterSignIn | null;
  } | null>(null);
  useEffect(() => {
    if (!active) return;
    let live = true;
    api.clusterCloudSignInTarget(id).then(
      (value) => {
        if (live) setAnswer({ id, value });
      },
      () => {
        if (live) setAnswer({ id, value: null });
      },
    );
    return () => {
      live = false;
    };
  }, [id, active]);
  if (!active) return null;
  return answer !== null && answer.id === id ? answer.value : undefined;
}

/**
 * Sign in again (spec §9.3): the CLI's sign-in, then core reconnects the cluster. A GKE entry
 * pinned to an account names it and signs in with `gcloud auth login --force <account>` (plan
 * deviation 38): signing in as another account fails with gcloud's message.
 */
export function CloudSignIn(props: { id: string; target: ClusterSignIn }) {
  const { target } = props;
  const run = useCloudRun();
  const { running, lines, prompt, result } = run.view;

  if (!target.toolFound) {
    return (
      <div className={styles.cloudSignIn}>
        <p className={styles.message} data-testid="cluster-cloud-tool-missing">
          {BINARIES[target.tool]} was not found on the PATH.
        </p>
        <div>
          <Button
            size="sm"
            onClick={() => openInstallGuide(target.installUrl)}
            data-testid="cluster-cloud-install"
          >
            Install guide
          </Button>
        </div>
      </div>
    );
  }

  if (running) {
    return (
      <div className={styles.cloudSignIn}>
        {prompt !== null ? (
          <SignInPromptCard
            prompt={prompt}
            hint={`${target.display} waits until you sign in. Its instructions:`}
          />
        ) : (
          <pre
            className={styles.cloudLines}
            data-testid="cluster-cloud-sign-in-lines"
          >
            {lines.length > 0 ? lines.join("\n") : `Running ${target.display}`}
          </pre>
        )}
        <div>
          <Button
            size="sm"
            onClick={run.cancel}
            data-testid="cluster-cloud-sign-in-cancel"
          >
            Cancel sign-in
          </Button>
        </div>
      </div>
    );
  }

  return (
    <div className={styles.cloudSignIn}>
      {result !== null && !result.ok ? (
        <p role="alert" className={styles.message}>
          {result.message ?? `${target.display} failed.`}
        </p>
      ) : null}
      {target.account ? (
        <p
          className={styles.message}
          data-testid="cluster-cloud-sign-in-account"
        >
          This cluster signs in as {target.account}. Sign in with that account.
        </p>
      ) : null}
      <div>
        <Button
          variant="primary"
          onClick={() =>
            void run.start((onEvent) =>
              api.clusterCloudSignIn(props.id, onEvent),
            )
          }
          data-testid="cluster-cloud-sign-in"
        >
          Sign in again
        </Button>
      </div>
      <code
        className={styles.cloudCommand}
        data-testid="cluster-cloud-sign-in-command"
      >
        {target.display}
      </code>
    </div>
  );
}
