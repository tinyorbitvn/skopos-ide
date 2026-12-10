import { type ReactNode, useState } from "react";
import { Button, EmptyState, ErrorNotice, Spinner } from "../../design";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { Discovery } from "../../ipc/generated/Discovery";
import { useCloudWizard } from "../../stores/cloudWizard";
import styles from "./CloudWizardDialog.module.css";
import { ClusterList } from "./ClusterList";
import { type Load, useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/** Core lists at most this many subscriptions at once. */
const MAX_SUBSCRIPTIONS = 40;

/**
 * Step 4 for Azure (cloud wizard spec §8.3): tick subscriptions, list their AKS clusters, tick
 * the clusters to add. The default subscription starts ticked.
 */
export function AzureClusters(props: { onCancel(): void }) {
  const goTo = useCloudWizard((s) => s.goTo);
  const selected = useCloudWizard((s) => s.selected);
  const setSelected = useCloudWizard((s) => s.setSelected);
  const { load: subscriptions, reload } = useLoad(
    () => api.cloudAzureSubscriptions(),
    "azure",
  );
  // `null` until the person ticks or unticks one.
  const [ticked, setTicked] = useState<string[] | null>(null);
  const [listing, setListing] = useState<Load<Discovery> | null>(null);

  const all = subscriptions.state === "ready" ? subscriptions.value : [];
  const chosen = ticked ?? all.filter((s) => s.isDefault).map((s) => s.id);
  const picked = all.filter((s) => chosen.includes(s.id));
  const names = new Map(all.map((s) => [s.id, s.name]));

  async function list(): Promise<void> {
    setListing({ state: "loading" });
    setSelected([]);
    try {
      const value = await api.cloudDiscover({
        provider: "azure",
        subscriptions: picked.map((s) => ({ id: s.id, name: s.name })),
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
  if (subscriptions.state === "loading") {
    picker = <Spinner label="Listing the subscriptions" />;
  } else if (subscriptions.state === "error") {
    picker = (
      <ErrorNotice
        title="Could not list the subscriptions"
        message={subscriptions.message}
        onRetry={reload}
      />
    );
  } else if (all.length === 0) {
    picker = (
      <EmptyState
        title="No enabled subscriptions"
        body="az account list found no enabled subscription for this account."
      />
    );
  } else {
    picker = (
      <fieldset className={styles.regions}>
        <legend>Subscriptions</legend>
        {all.map((s) => (
          <label key={s.id} className={styles.check} title={s.id}>
            <input
              type="checkbox"
              checked={chosen.includes(s.id)}
              onChange={(e) => tick(s.id, e.target.checked)}
              data-testid={`cloud-subscription-${s.id}`}
            />
            {s.name}
          </label>
        ))}
      </fieldset>
    );
  }

  const tooMany = picked.length > MAX_SUBSCRIPTIONS;
  return (
    <>
      {picker}
      {tooMany ? (
        <p className={styles.hint}>Pick at most 40 subscriptions.</p>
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
        emptyTitle="No AKS clusters in these subscriptions"
        locationLabel="Location"
        profileLabel="Subscription"
        checkId={(cluster) => cluster.identity}
        profileName={(cluster) => names.get(cluster.profile) ?? cluster.profile}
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
