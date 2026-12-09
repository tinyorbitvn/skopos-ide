import type { ReactNode } from "react";
import { Button } from "../../design";
import styles from "./CloudWizardDialog.module.css";

/** Back, Cancel and the step's own buttons, at the foot of every step. */
export function WizardFooter(props: {
  onBack?(): void;
  backDisabled?: boolean;
  onCancel(): void;
  children?: ReactNode;
}) {
  return (
    <div className={styles.footer}>
      {props.onBack ? (
        <Button
          variant="ghost"
          disabled={props.backDisabled}
          onClick={props.onBack}
          data-testid="cloud-back"
        >
          Back
        </Button>
      ) : null}
      <span className={styles.spacer} />
      <Button
        variant="ghost"
        onClick={props.onCancel}
        data-testid="cloud-cancel"
      >
        Cancel
      </Button>
      {props.children}
    </div>
  );
}
