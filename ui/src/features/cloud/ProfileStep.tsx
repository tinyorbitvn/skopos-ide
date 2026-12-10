import { type ReactNode, useId, useState } from "react";
import { Button, EmptyState, ErrorNotice, Input, Spinner } from "../../design";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { AwsConfigView } from "../../ipc/generated/AwsConfigView";
import type { AwsSsoSession } from "../../ipc/generated/AwsSsoSession";
import { useCloudWizard, type WizardChoice } from "../../stores/cloudWizard";
import { AzureProfile } from "./AzureProfile";
import { AWS_REGIONS } from "./awsRegions";
import styles from "./CloudWizardDialog.module.css";
import { GcpProfile } from "./GcpProfile";
import { useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

function isChosen(
  choice: WizardChoice | null,
  kind: WizardChoice["kind"],
  name: string,
) {
  if (choice === null || choice.kind !== kind) return false;
  return choice.kind === "session"
    ? choice.session.name === name
    : choice.profile.name === name;
}

function AwsProfileStep(props: { onCancel(): void }) {
  const choice = useCloudWizard((s) => s.choice);
  const choose = useCloudWizard((s) => s.choose);
  const goTo = useCloudWizard((s) => s.goTo);
  const {
    load: config,
    reload,
    replace,
  } = useLoad(() => api.cloudAwsConfig(), "aws");
  const [creating, setCreating] = useState(false);

  let body: ReactNode;
  if (config.state === "loading") {
    body = <Spinner label="Reading the AWS config" />;
  } else if (config.state === "error") {
    body = (
      <ErrorNotice
        title="Could not read the AWS config"
        message={config.message}
        onRetry={reload}
      />
    );
  } else if (creating) {
    body = (
      <NewSessionForm
        configPath={config.value.configPath}
        onSaved={(view, session) => {
          replace(view);
          choose({ kind: "session", session });
          setCreating(false);
        }}
        onDiscard={() => setCreating(false)}
      />
    );
  } else {
    body = (
      <ProfileList
        view={config.value}
        choice={choice}
        onChoose={choose}
        onNew={() => setCreating(true)}
      />
    );
  }

  return (
    <>
      {body}
      <WizardFooter onBack={() => goTo(1)} onCancel={props.onCancel}>
        <Button
          variant="primary"
          disabled={choice === null || creating}
          onClick={() => goTo(3)}
          data-testid="cloud-next"
        >
          Next
        </Button>
      </WizardFooter>
    </>
  );
}

function ProfileList(props: {
  view: AwsConfigView;
  choice: WizardChoice | null;
  onChoose(choice: WizardChoice): void;
  onNew(): void;
}) {
  const { view } = props;
  const note =
    view.note !== null ? <p className={styles.hint}>{view.note}</p> : null;
  if (view.sessions.length === 0 && view.profiles.length === 0) {
    return (
      <>
        {note}
        <EmptyState
          title="No SSO sessions or profiles"
          body={`${view.configPath} has no IAM Identity Center session or profile yet. Create a session to start.`}
          action={
            <Button
              variant="primary"
              onClick={props.onNew}
              data-testid="cloud-new-session"
            >
              New SSO session…
            </Button>
          }
        />
      </>
    );
  }
  return (
    <>
      {note}
      <ul className={styles.choices} aria-label="SSO sessions and profiles">
        {view.sessions.map((session) => (
          <li key={`session-${session.name}`}>
            <label className={styles.choice}>
              <input
                type="radio"
                name="cloud-choice"
                checked={isChosen(props.choice, "session", session.name)}
                onChange={() => props.onChoose({ kind: "session", session })}
                data-testid={`cloud-choice-session-${session.name}`}
              />
              <span className={styles.choiceText}>
                <strong>{session.name}</strong>
                <span className={styles.choiceDetail}>
                  SSO session · {session.startUrl} · {session.region}
                </span>
              </span>
            </label>
          </li>
        ))}
        {view.profiles.map((profile) => (
          <li key={`profile-${profile.name}`}>
            <label className={styles.choice}>
              <input
                type="radio"
                name="cloud-choice"
                checked={isChosen(props.choice, "profile", profile.name)}
                onChange={() => props.onChoose({ kind: "profile", profile })}
                data-testid={`cloud-choice-profile-${profile.name}`}
              />
              <span className={styles.choiceText}>
                <strong>{profile.name}</strong>
                <span className={styles.choiceDetail}>
                  Profile · account {profile.accountId} · role{" "}
                  {profile.roleName}
                </span>
              </span>
            </label>
          </li>
        ))}
      </ul>
      <div>
        <Button onClick={props.onNew} data-testid="cloud-new-session">
          New SSO session…
        </Button>
      </div>
    </>
  );
}

function NewSessionForm(props: {
  configPath: string;
  onSaved(view: AwsConfigView, session: AwsSsoSession): void;
  onDiscard(): void;
}) {
  const regionsId = useId();
  const [name, setName] = useState("");
  const [startUrl, setStartUrl] = useState("");
  const [region, setRegion] = useState("us-east-1");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const complete =
    name.trim() !== "" && startUrl.trim() !== "" && region.trim() !== "";

  async function create(): Promise<void> {
    const session = {
      name: name.trim(),
      startUrl: startUrl.trim(),
      region: region.trim(),
    };
    setBusy(true);
    setError(null);
    try {
      const view = await api.cloudAwsSessionSave(session);
      props.onSaved(
        view,
        view.sessions.find((s) => s.name === session.name) ?? session,
      );
    } catch (failure) {
      setError(failureMessage(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className={styles.form} data-testid="cloud-session-form">
      <Input
        label="Session name"
        value={name}
        onChange={(e) => setName(e.target.value)}
        data-testid="cloud-session-name"
      />
      <Input
        label="Start URL"
        placeholder="https://example.awsapps.com/start"
        value={startUrl}
        onChange={(e) => setStartUrl(e.target.value)}
        data-testid="cloud-session-url"
      />
      <Input
        label="SSO region"
        help="The region of IAM Identity Center, such as us-east-1"
        list={regionsId}
        value={region}
        onChange={(e) => setRegion(e.target.value)}
        data-testid="cloud-session-region"
      />
      <datalist id={regionsId}>
        {AWS_REGIONS.map((r) => (
          <option key={r} value={r} />
        ))}
      </datalist>
      <p className={styles.hint}>
        Saves [sso-session {name.trim() === "" ? "NAME" : name.trim()}] in{" "}
        {props.configPath}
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
          disabled={!complete}
          onClick={() => void create()}
          data-testid="cloud-session-create"
        >
          Create
        </Button>
      </div>
    </div>
  );
}

/** Step 2: the AWS config's sessions and profiles, the Azure CLI's account, or a gcloud configuration. */
export function ProfileStep(props: { onCancel(): void }) {
  const provider = useCloudWizard((s) => s.provider);
  switch (provider) {
    case "aws":
      return <AwsProfileStep onCancel={props.onCancel} />;
    case "azure":
      return <AzureProfile onCancel={props.onCancel} />;
    case "gcp":
      return <GcpProfile onCancel={props.onCancel} />;
  }
}
