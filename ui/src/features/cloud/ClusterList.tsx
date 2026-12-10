import { Badge, EmptyState, ErrorNotice, Spinner } from "../../design";
import type { CloudCluster } from "../../ipc/generated/CloudCluster";
import type { Discovery } from "../../ipc/generated/Discovery";
import { useCloudWizard } from "../../stores/cloudWizard";
import styles from "./CloudWizardDialog.module.css";
import type { Load } from "./useLoad";

/** How one cloud labels and names the listed clusters. */
export interface ClusterListProps {
  /** `null` before the first List clusters. */
  listing: Load<Discovery> | null;
  onRetry(): void;
  emptyTitle: string;
  /** The location column's header: Region (AWS) or Location (Azure, Google Cloud). */
  locationLabel: string;
  /** The profile column's header: Profile (AWS), Subscription (Azure) or Project (Google Cloud). */
  profileLabel: string;
  /** A cluster checkbox's test id, after `cloud-cluster-check-`. */
  checkId(cluster: CloudCluster): string;
  /** The profile column's text for a cluster. */
  profileName(cluster: CloudCluster): string;
  /** A failed location's badge text. */
  failureName(location: string): string;
}

/**
 * The Clusters step's list (cloud wizard spec §8.3): a checkbox per cluster, rows already in
 * the catalog disabled, and a warning row per failure. The ticked ones are the wizard's
 * `selected`.
 */
export function ClusterList(props: ClusterListProps) {
  const { listing } = props;
  const selected = useCloudWizard((s) => s.selected);
  const setSelected = useCloudWizard((s) => s.setSelected);

  function toggle(cluster: CloudCluster, on: boolean): void {
    setSelected(
      on
        ? [...selected, cluster]
        : selected.filter((c) => c.identity !== cluster.identity),
    );
  }

  if (listing === null) return null;
  if (listing.state === "loading") return <Spinner label="Listing clusters" />;
  if (listing.state === "error") {
    return (
      <ErrorNotice
        title="Could not list the clusters"
        message={listing.message}
        onRetry={props.onRetry}
      />
    );
  }
  const { clusters, failures } = listing.value;
  if (clusters.length === 0 && failures.length === 0) {
    return <EmptyState title={props.emptyTitle} />;
  }
  return (
    <div className={styles.tableBox}>
      <table className={styles.table}>
        <thead>
          <tr>
            <th className={styles.checkCol} aria-label="Add" />
            <th>Name</th>
            <th>{props.locationLabel}</th>
            <th>{props.profileLabel}</th>
          </tr>
        </thead>
        <tbody>
          {clusters.map((cluster) => (
            <tr key={cluster.identity} data-testid="cloud-cluster-row">
              <td>
                <input
                  type="checkbox"
                  aria-label={`Add ${cluster.name}`}
                  checked={selected.some(
                    (c) => c.identity === cluster.identity,
                  )}
                  disabled={cluster.alreadyAdded}
                  onChange={(e) => toggle(cluster, e.target.checked)}
                  data-testid={`cloud-cluster-check-${props.checkId(cluster)}`}
                />
              </td>
              <td>
                {cluster.name}{" "}
                {cluster.alreadyAdded ? (
                  <Badge tone="neutral">Already added</Badge>
                ) : null}
              </td>
              <td>{cluster.location}</td>
              <td>{props.profileName(cluster)}</td>
            </tr>
          ))}
          {failures.map((failure) => (
            <tr
              key={`failure-${failure.location}-${failure.message}`}
              data-testid="cloud-location-failure"
            >
              <td />
              <td colSpan={3}>
                <Badge tone="warn">{props.failureName(failure.location)}</Badge>{" "}
                {failure.message}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
