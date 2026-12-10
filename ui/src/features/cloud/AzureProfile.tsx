import type { ReactNode } from "react";
import { Button, ErrorNotice, Spinner } from "../../design";
import { api } from "../../ipc/api";
import { useCloudWizard } from "../../stores/cloudWizard";
import styles from "./CloudWizardDialog.module.css";
import { statusText } from "./signInText";
import { useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/** Step 2 for Azure: the account the Azure CLI is signed in to (cloud wizard spec §8.3). */
export function AzureProfile(props: { onCancel(): void }) {
  const goTo = useCloudWizard((s) => s.goTo);
  const { load: status, reload } = useLoad(
    () => api.cloudSignInStatus({ kind: "azure" }),
    "azure",
  );

  let body: ReactNode;
  if (status.state === "loading") {
    body = <Spinner label="Checking the Azure CLI's sign-in" />;
  } else if (status.state === "error") {
    body = (
      <ErrorNotice
        title="Could not check the sign-in"
        message={status.message}
        onRetry={reload}
      />
    );
  } else {
    body = (
      <>
        <p data-testid="cloud-azure-account">{statusText(status.value)}</p>
        <p className={styles.hint}>
          The wizard uses the account the Azure CLI is signed in to.
        </p>
      </>
    );
  }

  return (
    <>
      {body}
      <WizardFooter onBack={() => goTo(1)} onCancel={props.onCancel}>
        <Button
          variant="primary"
          disabled={status.state !== "ready"}
          onClick={() => goTo(3)}
          data-testid="cloud-next"
        >
          Next
        </Button>
      </WizardFooter>
    </>
  );
}
