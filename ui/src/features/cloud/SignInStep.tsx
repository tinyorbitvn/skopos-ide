import type { ReactNode } from "react";
import { Button, ErrorNotice, Spinner } from "../../design";
import { api } from "../../ipc/api";
import {
  signInTarget,
  useCloudWizard,
  type WizardChoice,
} from "../../stores/cloudWizard";
import { SignInPromptCard } from "../cluster/SignInPromptCard";
import styles from "./CloudWizardDialog.module.css";
import { useCloudRun } from "./useCloudRun";
import { useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/** "Signed in until 14:32", or without the time when the cache gives none. */
export function signedInText(expiresAt: string | null): string {
  if (expiresAt === null) return "Signed in";
  const at = new Date(expiresAt);
  if (Number.isNaN(at.getTime())) return "Signed in";
  return `Signed in until ${at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
}

/** The command the sign-in runs, as the person would type it. */
export function signInCommand(choice: WizardChoice): string {
  return choice.kind === "session"
    ? `aws sso login --sso-session ${choice.session.name}`
    : `aws sso login --profile ${choice.profile.name}`;
}

export function SignInStep(props: { onCancel(): void }) {
  const choice = useCloudWizard((s) => s.choice);
  // The Profile step's Next needs a choice, so step 3 always has one.
  if (choice === null) return null;
  return <SignInPanel choice={choice} onCancel={props.onCancel} />;
}

function SignInPanel(props: { choice: WizardChoice; onCancel(): void }) {
  const goTo = useCloudWizard((s) => s.goTo);
  const setRunId = useCloudWizard((s) => s.setRunId);
  const setFailed = useCloudWizard((s) => s.setFailed);
  const target = signInTarget(props.choice);
  const { load: status, reload } = useLoad(
    () => api.cloudSignInStatus(target),
    `${target.kind}:${target.name}`,
  );
  const run = useCloudRun({
    onRunId: setRunId,
    onFinished: (ok) => {
      if (ok) goTo(4);
      else setFailed(true);
    },
  });
  const { running, lines, prompt, result } = run.view;
  const command = signInCommand(props.choice);

  function signIn(): void {
    setFailed(false);
    void run.start((onEvent) => api.cloudSignIn(target, onEvent));
  }

  let body: ReactNode;
  if (running) {
    body = (
      <>
        {prompt !== null ? (
          <SignInPromptCard
            prompt={prompt}
            hint="aws sso login waits until you sign in. Its instructions:"
          />
        ) : (
          <pre className={styles.lines} data-testid="cloud-sign-in-lines">
            {lines.length > 0 ? lines.join("\n") : `Running ${command}`}
          </pre>
        )}
        <div>
          <Button onClick={run.cancel} data-testid="cloud-sign-in-cancel">
            Cancel sign-in
          </Button>
        </div>
      </>
    );
  } else if (result !== null && !result.ok) {
    body = (
      <ErrorNotice
        title="Sign-in failed"
        message={result.message ?? "aws sso login failed."}
        onRetry={signIn}
      />
    );
  } else if (status.state === "loading") {
    body = <Spinner label="Checking the sign-in" />;
  } else if (status.state === "error") {
    body = (
      <ErrorNotice
        title="Could not check the sign-in"
        message={status.message}
        onRetry={reload}
      />
    );
  } else {
    const signedIn = status.value.signedIn;
    body = (
      <>
        <p data-testid="cloud-sign-in-status">
          {signedIn ? signedInText(status.value.expiresAt) : "Not signed in"}
        </p>
        <p className={styles.hint}>
          Runs <code>{command}</code>, which opens the sign-in page in the
          browser.
        </p>
        <div>
          <Button
            variant={signedIn ? "secondary" : "primary"}
            onClick={signIn}
            data-testid="cloud-sign-in"
          >
            {signedIn ? "Sign in again" : "Sign in…"}
          </Button>
        </div>
      </>
    );
  }

  const canGoOn = status.state === "ready" && status.value.signedIn && !running;
  return (
    <>
      {body}
      <WizardFooter
        onBack={() => goTo(2)}
        backDisabled={running}
        onCancel={props.onCancel}
      >
        <Button
          variant="primary"
          disabled={!canGoOn}
          onClick={() => goTo(4)}
          data-testid="cloud-next"
        >
          Next
        </Button>
      </WizardFooter>
    </>
  );
}
