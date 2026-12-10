import { type ReactNode, useState } from "react";
import { Button, EmptyState, ErrorNotice, Spinner } from "../../design";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { Discovery } from "../../ipc/generated/Discovery";
import type { GcpConfiguration } from "../../ipc/generated/GcpConfiguration";
import type { GcpProject } from "../../ipc/generated/GcpProject";
import { useCloudWizard } from "../../stores/cloudWizard";
import styles from "./CloudWizardDialog.module.css";
import { ClusterList } from "./ClusterList";
import { type Load, useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/** Core lists at most this many projects at once. */
const MAX_PROJECTS = 40;

/** "My project (my-proj)", or the id alone when the name is the id. */
function projectLabel(project: GcpProject): string {
  return project.name === project.id
    ? project.id
    : `${project.name} (${project.id})`;
}

/**
 * Step 4 for Google Cloud (cloud wizard spec §8.3): tick projects, list their GKE clusters, tick
 * the clusters to add. The configuration's own project starts ticked.
 */
export function GcpClusters(props: {
  configuration: GcpConfiguration;
  onCancel(): void;
}) {
  const { configuration } = props;
  const goTo = useCloudWizard((s) => s.goTo);
  const selected = useCloudWizard((s) => s.selected);
  const setSelected = useCloudWizard((s) => s.setSelected);
  const { load: projects, reload } = useLoad(
    () => api.cloudGcpProjects(configuration.name),
    configuration.name,
  );
  // `null` until the person ticks or unticks one.
  const [ticked, setTicked] = useState<string[] | null>(null);
  const [listing, setListing] = useState<Load<Discovery> | null>(null);

  const all = projects.state === "ready" ? projects.value : [];
  const chosen =
    ticked ??
    all.filter((p) => p.id === configuration.project).map((p) => p.id);
  const picked = all.filter((p) => chosen.includes(p.id));
  const names = new Map(all.map((p) => [p.id, p.name]));

  async function list(): Promise<void> {
    setListing({ state: "loading" });
    setSelected([]);
    try {
      const value = await api.cloudDiscover({
        provider: "gcp",
        configuration: configuration.name,
        projects: picked.map((p) => p.id),
      });
      setListing({ state: "ready", value });
    } catch (failure) {
      setListing({ state: "error", message: failureMessage(failure) });
    }
  }

  function tick(id: string, on: boolean): void {
    setTicked(on ? [...chosen, id] : chosen.filter((c) => c !== id));
  }

  let picker: ReactNode;
  if (projects.state === "loading") {
    picker = <Spinner label="Listing the projects" />;
  } else if (projects.state === "error") {
    picker = (
      <ErrorNotice
        title="Could not list the projects"
        message={projects.message}
        onRetry={reload}
      />
    );
  } else if (all.length === 0) {
    picker = (
      <EmptyState
        title="No active projects"
        body="gcloud projects list found no active project for this account."
      />
    );
  } else {
    picker = (
      <fieldset className={styles.regions}>
        <legend>Projects</legend>
        {all.map((p) => (
          <label key={p.id} className={styles.check}>
            <input
              type="checkbox"
              checked={chosen.includes(p.id)}
              onChange={(e) => tick(p.id, e.target.checked)}
              data-testid={`cloud-project-${p.id}`}
            />
            {projectLabel(p)}
          </label>
        ))}
      </fieldset>
    );
  }

  const tooMany = picked.length > MAX_PROJECTS;
  return (
    <>
      {picker}
      {tooMany ? (
        <p className={styles.hint}>Pick at most 40 projects.</p>
      ) : null}
      <div>
        <Button
          onClick={() => void list()}
          disabled={
            picked.length === 0 || tooMany || listing?.state === "loading"
          }
          data-testid="cloud-list-clusters"
        >
          List clusters
        </Button>
      </div>
      <ClusterList
        listing={listing}
        onRetry={() => void list()}
        emptyTitle="No GKE clusters in these projects"
        locationLabel="Location"
        profileLabel="Project"
        checkId={(cluster) => cluster.identity}
        profileName={(cluster) =>
          names.get(cluster.project ?? "") ?? cluster.project ?? ""
        }
        failureName={(id) => names.get(id) ?? id}
      />
      <WizardFooter onBack={() => goTo(3)} onCancel={props.onCancel}>
        <Button
          variant="primary"
          disabled={selected.length === 0}
          onClick={() => goTo(5)}
          data-testid="cloud-next"
        >
          Next
        </Button>
      </WizardFooter>
    </>
  );
}
