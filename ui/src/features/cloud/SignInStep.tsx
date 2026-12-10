import type { ReactNode } from "react";
import { Button, ErrorNotice, Spinner } from "../../design";
import { api } from "../../ipc/api";
import type { SignInStatus } from "../../ipc/generated/SignInStatus";
import type { SignInTarget } from "../../ipc/generated/SignInTarget";
import {
  signInTarget,
  targetKey,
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

/**
 * The account when the CLI names one (Azure), else the expiry (AWS). A truthiness check, so
 * test mocks written before `account` existed still read as AWS.
 */
export function statusText(status: SignInStatus): string {
  if (!status.signedIn) return "Not signed in";
  if (status.account) return `Signed in as ${status.account}`;
  return signedInText(status.expiresAt);
}

/** The command the sign-in runs, as the person would type it. */
export function signInCommand(choice: WizardChoice): string {
  return choice.kind === "session"
    ? `aws sso login --sso-session ${choice.session.name}`
    : `aws sso login --profile ${choice.profile.name}`;
}

export function SignInStep(props: { onCancel(): void }) {
  const provider = useCloudWizard((s) => s.provider);
  const choice = useCloudWizard((s) => s.choice);
  if (provider === "azure") {
    return (
      <SignInPanel
        target={{ kind: "azure" }}
        command="az login"
        tool="az login"
        onCancel={props.onCancel}
      />
    );
  }
  // The AWS Profile step's Next needs a choice, so step 3 always has one.
  if (choice === null) return null;
  return (
    <SignInPanel
      target={signInTarget(choice)}
      command={signInCommand(choice)}
      tool="aws sso login"
      onCancel={props.onCancel}
    />
  );
}

function SignInPanel(props: {
  target: SignInTarget;
  /** The whole command line, as shown. */
  command: string;
  /** The tool's name in messages. */
  tool: string;
  onCancel(): void;
}) {
  const { target, command, tool } = props;
  const goTo = useCloudWizard((s) => s.goTo);
  const setRunId = useCloudWizard((s) => s.setRunId);
  const setFailed = useCloudWizard((s) => s.setFailed);
  const { load: status, reload } = useLoad(
    () => api.cloudSignInStatus(target),
    targetKey(target),
  );
  const run = useCloudRun({
    onRunId: setRunId,
    onFinished: (ok) => {
      if (ok) goTo(4);
      else setFailed(true);
    },
  });
  const { running, lines, prompt, result } = run.view;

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
            hint={`${tool} waits until you sign in. Its instructions:`}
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
        message={result.message ?? `${tool} failed.`}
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
        <p data-testid="cloud-sign-in-status">{statusText(status.value)}</p>
        <p className={styles.hint}>
          Runs <code>{command}</code>
          {target.kind === "azure"
            ? " and shows what it asks you to do."
            : ", which opens the sign-in page in the browser."}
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
