import { useState } from "react";
import { ConfirmDialog, Dialog, Stepper } from "../../design";
import { api } from "../../ipc/api";
import {
  useCloudWizard,
  WIZARD_STEPS,
  type WizardStep,
} from "../../stores/cloudWizard";
import { CloudStep } from "./CloudStep";
import styles from "./CloudWizardDialog.module.css";
import { ClustersStep } from "./ClustersStep";
import { ProfileStep } from "./ProfileStep";
import { ReviewStep } from "./ReviewStep";
import { SignInStep } from "./SignInStep";

/**
 * Adds clusters from a cloud account (cloud wizard spec §8.3). Closing it while a sign-in or an
 * install runs asks first and cancels the run. Closing or going back from Review discards what core staged.
 */
export function CloudWizardDialog() {
  const open = useCloudWizard((s) => s.open);
  const step = useCloudWizard((s) => s.step);
  const failed = useCloudWizard((s) => s.failed);
  const goTo = useCloudWizard((s) => s.goTo);
  const [confirmStop, setConfirmStop] = useState(false);

  function finish(): void {
    const wizard = useCloudWizard.getState();
    if (wizard.runId !== null)
      api.cloudRunCancel(wizard.runId).catch(() => undefined);
    if (wizard.step === 5) api.cloudImportDiscard().catch(() => undefined);
    setConfirmStop(false);
    wizard.close();
  }

  function requestClose(): void {
    if (useCloudWizard.getState().runId !== null) setConfirmStop(true);
    else finish();
  }

  function backTo(index: number): void {
    if (step === 5) api.cloudImportDiscard().catch(() => undefined);
    goTo((index + 1) as WizardStep);
  }

  return (
    <>
      <Dialog
        open={open}
        onOpenChange={(o) => {
          if (!o) requestClose();
        }}
        title="Add clusters from a cloud account"
        testId="cloud-wizard"
        wide
      >
        <div className={styles.panel}>
          <Stepper
            label="Steps"
            steps={WIZARD_STEPS}
            current={step - 1}
            failed={failed}
            onSelect={backTo}
            testId="cloud-step"
          />
          {step === 1 ? <CloudStep onCancel={requestClose} /> : null}
          {step === 2 ? <ProfileStep onCancel={requestClose} /> : null}
          {step === 3 ? <SignInStep onCancel={requestClose} /> : null}
          {step === 4 ? <ClustersStep onCancel={requestClose} /> : null}
          {step === 5 ? <ReviewStep onCancel={requestClose} /> : null}
        </div>
      </Dialog>
      <ConfirmDialog
        open={confirmStop}
        title={step === 1 ? "Stop the install?" : "Stop the sign-in?"}
        body={
          step === 1
            ? "The install that is running stops, and the wizard closes."
            : "The sign-in that is running stops, and the wizard closes."
        }
        confirmLabel="Stop and close"
        testId="cloud-stop-confirm"
        onConfirm={finish}
        onCancel={() => setConfirmStop(false)}
      />
    </>
  );
}
