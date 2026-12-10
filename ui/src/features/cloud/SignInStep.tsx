import type { ReactNode } from "react";
import { Button, ErrorNotice, Spinner } from "../../design";
import { api } from "../../ipc/api";
import type { SignInTarget } from "../../ipc/generated/SignInTarget";
import {
  signInTarget,
  targetKey,
  useCloudWizard,
  type WizardChoice,
} from "../../stores/cloudWizard";
import { SignInPromptCard } from "../cluster/SignInPromptCard";
import styles from "./CloudWizardDialog.module.css";
import { statusText } from "./signInText";
import { useCloudRun } from "./useCloudRun";
import { useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/** The command the sign-in runs, as the person would type it. */
export function signInCommand(choice: WizardChoice): string {
  return choice.kind === "session"
    ? `aws sso login --sso-session ${choice.session.name}`
    : `aws sso login --profile ${choice.profile.name}`;
}

export function SignInStep(props: { onCancel(): void }) {
  const provider = useCloudWizard((s) => s.provider);
  const choice = useCloudWizard((s) => s.choice);
  const configuration = useCloudWizard((s) => s.gcpConfiguration);
  switch (provider) {
    case "azure":
      return (
        <SignInPanel
          target={{ kind: "azure" }}
          command="az login"
          tool="az login"
          hint=" and shows what it asks you to do."
          onCancel={props.onCancel}
        />
      );
    case "gcp":
      // The Google Cloud Profile step's Next needs a configuration.
      if (configuration === null) return null;
      return (
        <SignInPanel
          target={{ kind: "gcp", configuration: configuration.name }}
          command="gcloud auth login"
          tool="gcloud auth login"
          hint={` for the configuration ${configuration.name}, which opens the sign-in page in the browser.`}
          terminal={`gcloud auth login --configuration ${configuration.name}`}
          onCancel={props.onCancel}
        />
      );
    case "aws":
      // The AWS Profile step's Next needs a choice, so step 3 always has one.
      if (choice === null) return null;
      return (
        <SignInPanel
          target={signInTarget(choice)}
          command={signInCommand(choice)}
          tool="aws sso login"
          hint=", which opens the sign-in page in the browser."
          onCancel={props.onCancel}
        />
      );
  }
}

function SignInPanel(props: {
  target: SignInTarget;
  /** The whole command line, as shown. */
  command: string;
  /** The tool's name in messages. */
  tool: string;
  /** What follows the command in the hint under the status. */
  hint: string;
  /**
   * The command to type in a terminal when the run cannot open a browser (plan deviation 42),
   * shown after a failure. Google Cloud only.
   */
  terminal?: string;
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

  function checkAgain(): void {
    run.clear();
    setFailed(false);
    reload();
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
      <>
        <ErrorNotice
          title="Sign-in failed"
          message={result.message ?? `${tool} failed.`}
          onRetry={signIn}
        />
        {props.terminal !== undefined ? (
          <>
            <p className={styles.hint} data-testid="cloud-sign-in-terminal">
              Without a browser on this computer, run{" "}
              <code>{props.terminal}</code> in a terminal, then check again.
            </p>
            <div>
              <Button onClick={checkAgain} data-testid="cloud-sign-in-recheck">
                Check again
              </Button>
            </div>
          </>
        ) : null}
      </>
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
          {props.hint}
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
