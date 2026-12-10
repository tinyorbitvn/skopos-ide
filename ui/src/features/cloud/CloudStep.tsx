import { Button, ErrorNotice, RadioGroup, Spinner, toast } from "../../design";
import { ExternalLink } from "../../design/icons";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { CloudProvider } from "../../ipc/generated/CloudProvider";
import type { CloudToolStatus } from "../../ipc/generated/CloudToolStatus";
import { useCloudWizard } from "../../stores/cloudWizard";
import styles from "./CloudWizardDialog.module.css";
import { PluginInstall } from "./PluginInstall";
import { useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/** The clouds the wizard adds clusters from (cloud wizard spec §8.3). */
const PROVIDERS: {
  value: CloudProvider;
  label: string;
  description: string;
}[] = [
  {
    value: "aws",
    label: "AWS",
    description: "IAM Identity Center (SSO) profiles and EKS clusters",
  },
  {
    value: "azure",
    label: "Azure",
    description: "The Azure CLI's sign-in and AKS clusters",
  },
  {
    value: "gcp",
    label: "Google Cloud",
    description: "gcloud configurations and GKE clusters",
  },
];

/** A tool the wizard can use: found, with no problem such as an old version. */
export function toolReady(tool: CloudToolStatus): boolean {
  return tool.path !== null && tool.problem === null;
}

export function openInstallGuide(url: string): void {
  api
    .openExternal(url)
    .catch((error) =>
      toast.error("Could not open the install guide", failureMessage(error)),
    );
}

export function CloudStep(props: { onCancel(): void }) {
  const provider = useCloudWizard((s) => s.provider);
  const setProvider = useCloudWizard((s) => s.setProvider);
  const goTo = useCloudWizard((s) => s.goTo);
  const { load: tools, reload } = useLoad(
    () => api.cloudTools(provider),
    provider,
  );
  const ready = tools.state === "ready" && tools.value.every(toolReady);
  const runId = useCloudWizard((s) => s.runId);
  // The install needs gcloud itself (plan deviation 44).
  const installable =
    tools.state === "ready" &&
    tools.value.some((t) => t.tool === "gcloud" && toolReady(t)) &&
    tools.value.some(
      (t) => t.tool === "gkeGcloudAuthPlugin" && t.path === null,
    );

  return (
    <>
      <RadioGroup
        legend="Cloud"
        value={provider}
        options={PROVIDERS}
        onChange={setProvider}
        testId="cloud-provider"
      />
      <section aria-label="Tools" className={styles.form}>
        {tools.state === "loading" ? (
          <Spinner label="Checking the tools" />
        ) : null}
        {tools.state === "error" ? (
          <ErrorNotice
            title="Could not check the tools"
            message={tools.message}
            onRetry={reload}
          />
        ) : null}
        {tools.state === "ready" ? (
          <>
            <ul className={styles.tools}>
              {tools.value.map((tool) => (
                <li
                  key={tool.tool}
                  className={styles.tool}
                  data-testid={`cloud-tool-${tool.tool}`}
                >
                  <span className={styles.toolName}>{tool.binary}</span>
                  <span className={styles.toolState}>
                    {tool.path === null
                      ? "Not found"
                      : (tool.problem ?? tool.version ?? "Found")}
                  </span>
                  {toolReady(tool) ? null : (
                    <Button
                      size="sm"
                      onClick={() => openInstallGuide(tool.installUrl)}
                      data-testid={`cloud-tool-${tool.tool}-install`}
                    >
                      <ExternalLink size={14} aria-hidden="true" />
                      Install guide
                    </Button>
                  )}
                </li>
              ))}
            </ul>
            {installable ? <PluginInstall onInstalled={reload} /> : null}
            <div>
              {/* A check would unmount a running install, which cancels it. */}
              <Button
                size="sm"
                disabled={runId !== null}
                onClick={reload}
                data-testid="cloud-tools-recheck"
              >
                Check again
              </Button>
            </div>
          </>
        ) : null}
      </section>
      <WizardFooter onCancel={props.onCancel}>
        <Button
          variant="primary"
          disabled={!ready}
          onClick={() => goTo(2)}
          data-testid="cloud-next"
        >
          Next
        </Button>
      </WizardFooter>
    </>
  );
}
