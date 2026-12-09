import { type ReactNode, useEffect, useId, useState } from "react";
import {
  Badge,
  Button,
  EmptyState,
  ErrorNotice,
  Input,
  Select,
  Spinner,
} from "../../design";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { AwsProfile } from "../../ipc/generated/AwsProfile";
import type { AwsSsoSession } from "../../ipc/generated/AwsSsoSession";
import type { CloudCluster } from "../../ipc/generated/CloudCluster";
import type { Discovery } from "../../ipc/generated/Discovery";
import { useCloudWizard } from "../../stores/cloudWizard";
import { AWS_REGIONS } from "./awsRegions";
import styles from "./CloudWizardDialog.module.css";
import { type Load, useLoad } from "./useLoad";
import { WizardFooter } from "./WizardFooter";

/** A profile name from an account and a role, within core's name rule (64 characters). */
export function suggestProfileName(account: string, role: string): string {
  return `${account}-${role}`
    .replace(/[^A-Za-z0-9._-]+/g, "-")
    .replace(/^[^A-Za-z0-9]+/, "")
    .slice(0, 64);
}

/**
 * Step 4 (cloud wizard spec §8.3). A chosen profile opens at the regions. A session first
 * makes a profile: account, role, name and region, then Save profile and list clusters.
 */
export function ClustersStep(props: { onCancel(): void }) {
  const choice = useCloudWizard((s) => s.choice);
  const profile = useCloudWizard((s) => s.profile);
  if (profile !== null)
    return <ClusterPicker profile={profile} onCancel={props.onCancel} />;
  if (choice?.kind === "session") {
    return <ProfileForm session={choice.session} onCancel={props.onCancel} />;
  }
  return null;
}

function ProfileForm(props: { session: AwsSsoSession; onCancel(): void }) {
  const { session } = props;
  const goTo = useCloudWizard((s) => s.goTo);
  const setProfile = useCloudWizard((s) => s.setProfile);
  const regionsId = useId();
  const [manual, setManual] = useState(false);
  const [accountId, setAccountId] = useState("");
  const [roleName, setRoleName] = useState("");
  const [name, setName] = useState("");
  const [nameEdited, setNameEdited] = useState(false);
  const [region, setRegion] = useState(session.region);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { load: accounts, reload: reloadAccounts } = useLoad(
    () => api.cloudAwsAccounts(session.name),
    session.name,
  );
  const { load: roles, reload: reloadRoles } = useLoad(
    () =>
      manual || accountId === ""
        ? Promise.resolve<string[]>([])
        : api.cloudAwsRoles(session.name, accountId),
    manual ? "" : accountId,
  );

  // The first account and role are picked until the person picks others.
  useEffect(() => {
    if (manual || accounts.state !== "ready") return;
    if (!accounts.value.some((a) => a.id === accountId)) {
      setAccountId(accounts.value[0]?.id ?? "");
    }
  }, [manual, accounts, accountId]);
  useEffect(() => {
    if (manual || roles.state !== "ready") return;
    if (!roles.value.includes(roleName)) setRoleName(roles.value[0] ?? "");
  }, [manual, roles, roleName]);

  const accountName =
    accounts.state === "ready"
      ? (accounts.value.find((a) => a.id === accountId)?.name ?? accountId)
      : accountId;
  useEffect(() => {
    if (!nameEdited && accountId !== "" && roleName !== "") {
      setName(suggestProfileName(accountName, roleName));
    }
  }, [nameEdited, accountName, accountId, roleName]);

  // A role from the list counts only once the list for this account has arrived.
  const roleReady =
    manual || (roles.state === "ready" && roles.value.includes(roleName));
  const complete =
    accountId !== "" &&
    roleName !== "" &&
    roleReady &&
    name.trim() !== "" &&
    region.trim() !== "";

  async function save(): Promise<void> {
    setBusy(true);
    setError(null);
    try {
      const saved = await api.cloudAwsProfileSave({
        name: name.trim(),
        session: session.name,
        accountId,
        roleName,
        region: region.trim(),
      });
      setProfile(saved);
    } catch (failure) {
      setError(failureMessage(failure));
    } finally {
      setBusy(false);
    }
  }

  const byHand = (
    <div>
      <Button
        size="sm"
        variant="ghost"
        onClick={() => {
          setManual(true);
          setAccountId("");
          setRoleName("");
        }}
        data-testid="cloud-manual"
      >
        Enter the account by hand
      </Button>
    </div>
  );

  let picker: ReactNode;
  if (manual) {
    picker = (
      <>
        <Input
          label="Account ID"
          value={accountId}
          onChange={(e) => setAccountId(e.target.value.trim())}
          data-testid="cloud-account-id"
        />
        <Input
          label="Role name"
          value={roleName}
          onChange={(e) => setRoleName(e.target.value.trim())}
          data-testid="cloud-role-name"
        />
      </>
    );
  } else if (accounts.state === "loading") {
    picker = <Spinner label="Listing your accounts" />;
  } else if (accounts.state === "error") {
    picker = (
      <>
        <ErrorNotice
          title="Could not list your accounts"
          message={accounts.message}
          onRetry={reloadAccounts}
        />
        {byHand}
      </>
    );
  } else if (accounts.value.length === 0) {
    picker = (
      <>
        <p className={styles.hint}>
          No accounts are assigned to you in {session.name}.
        </p>
        {byHand}
      </>
    );
  } else {
    picker = (
      <>
        <Select
          label="Account"
          value={accountId}
          options={accounts.value.map((a) => ({
            value: a.id,
            label: `${a.name} (${a.id})`,
          }))}
          onChange={(id) => {
            setAccountId(id);
            setRoleName("");
          }}
          testId="cloud-account"
        />
        {roles.state === "loading" ? (
          <Spinner label="Listing the roles" />
        ) : null}
        {roles.state === "error" ? (
          <ErrorNotice
            title="Could not list the roles"
            message={roles.message}
            onRetry={reloadRoles}
          />
        ) : null}
        {roles.state === "ready" && roles.value.length === 0 ? (
          <p className={styles.hint}>
            No roles are assigned to you in this account.
          </p>
        ) : null}
        {roles.state === "ready" && roles.value.length > 0 ? (
          <Select
            label="Role"
            value={roleName}
            options={roles.value.map((r) => ({ value: r, label: r }))}
            onChange={setRoleName}
            testId="cloud-role"
          />
        ) : null}
        {byHand}
      </>
    );
  }

  return (
    <>
      <div className={styles.form}>
        {picker}
        <Input
          label="Profile name"
          help={`Saved as [profile ${name.trim() === "" ? "NAME" : name.trim()}] in the AWS config`}
          value={name}
          onChange={(e) => {
            setName(e.target.value);
            setNameEdited(true);
          }}
          data-testid="cloud-profile-name"
        />
        <Input
          label="Default region"
          list={regionsId}
          value={region}
          onChange={(e) => setRegion(e.target.value)}
          data-testid="cloud-profile-region"
        />
        <datalist id={regionsId}>
          {AWS_REGIONS.map((r) => (
            <option key={r} value={r} />
          ))}
        </datalist>
        {error !== null ? (
          <p role="alert" className={styles.error}>
            {error}
          </p>
        ) : null}
      </div>
      <WizardFooter onBack={() => goTo(3)} onCancel={props.onCancel}>
        <Button
          variant="primary"
          loading={busy}
          disabled={!complete}
          onClick={() => void save()}
          data-testid="cloud-profile-save"
        >
          Save profile and list clusters
        </Button>
      </WizardFooter>
    </>
  );
}

function homeRegion(profile: AwsProfile): string {
  return profile.region ?? profile.ssoRegion;
}

function ClusterPicker(props: { profile: AwsProfile; onCancel(): void }) {
  const { profile } = props;
  const goTo = useCloudWizard((s) => s.goTo);
  const selected = useCloudWizard((s) => s.selected);
  const setSelected = useCloudWizard((s) => s.setSelected);
  const { load: regions, reload: reloadRegions } = useLoad(
    () => api.cloudAwsRegions(profile.name),
    profile.name,
  );
  const [ticked, setTicked] = useState<string[]>([homeRegion(profile)]);
  const [listing, setListing] = useState<Load<Discovery> | null>(null);
  const [typed, setTyped] = useState(homeRegion(profile));
  const typedId = useId();
  // Without a list from the CLI the person types the regions; core validates them.
  const listed = regions.state === "ready" && regions.value.length > 0;
  const manual =
    regions.state === "error" || (regions.state === "ready" && !listed);
  const typedRegions = [
    ...new Set(
      typed
        .split(/[\s,]+/)
        .map((r) => r.trim())
        .filter((r) => r !== ""),
    ),
  ];
  // Only regions the CLI listed are asked about.
  const usable =
    regions.state === "ready" && listed
      ? ticked.filter((r) => regions.value.includes(r))
      : manual
        ? typedRegions
        : [];

  async function list(): Promise<void> {
    setListing({ state: "loading" });
    setSelected([]);
    try {
      const value = await api.cloudDiscover({
        provider: "aws",
        profile: profile.name,
        regions: usable,
      });
      setListing({ state: "ready", value });
    } catch (failure) {
      setListing({ state: "error", message: failureMessage(failure) });
    }
  }

  function toggle(cluster: CloudCluster, on: boolean): void {
    setSelected(
      on
        ? [...selected, cluster]
        : selected.filter((c) => c.identity !== cluster.identity),
    );
  }

  const regionInput = (
    <>
      <Input
        label="Regions"
        help="Region names separated by commas"
        list={typedId}
        value={typed}
        onChange={(e) => setTyped(e.target.value)}
        data-testid="cloud-regions-text"
      />
      <datalist id={typedId}>
        {AWS_REGIONS.map((r) => (
          <option key={r} value={r} />
        ))}
      </datalist>
    </>
  );

  let regionPicker: ReactNode;
  if (regions.state === "loading") {
    regionPicker = <Spinner label="Listing the regions" />;
  } else if (regions.state === "error") {
    regionPicker = (
      <>
        <ErrorNotice
          title="Could not list the regions"
          message={regions.message}
          onRetry={reloadRegions}
        />
        {regionInput}
      </>
    );
  } else if (regions.value.length === 0) {
    regionPicker = (
      <>
        <p className={styles.hint}>
          aws ec2 describe-regions listed no regions.
        </p>
        {regionInput}
      </>
    );
  } else {
    regionPicker = (
      <fieldset className={styles.regions}>
        <legend>Regions</legend>
        {regions.value.map((r) => (
          <label key={r} className={styles.check}>
            <input
              type="checkbox"
              checked={ticked.includes(r)}
              onChange={(e) =>
                setTicked(
                  e.target.checked
                    ? [...ticked, r]
                    : ticked.filter((t) => t !== r),
                )
              }
              data-testid={`cloud-region-${r}`}
            />
            {r}
          </label>
        ))}
      </fieldset>
    );
  }

  let clusters: ReactNode = null;
  if (listing?.state === "loading") {
    clusters = <Spinner label="Listing clusters" />;
  } else if (listing?.state === "error") {
    clusters = (
      <ErrorNotice
        title="Could not list the clusters"
        message={listing.message}
        onRetry={() => void list()}
      />
    );
  } else if (
    listing?.state === "ready" &&
    listing.value.clusters.length === 0 &&
    listing.value.failures.length === 0
  ) {
    clusters = <EmptyState title="No EKS clusters in these regions" />;
  } else if (listing?.state === "ready") {
    clusters = (
      <div className={styles.tableBox}>
        <table className={styles.table}>
          <thead>
            <tr>
              <th className={styles.checkCol} aria-label="Add" />
              <th>Name</th>
              <th>Region</th>
              <th>Profile</th>
            </tr>
          </thead>
          <tbody>
            {listing.value.clusters.map((cluster) => (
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
                    data-testid={`cloud-cluster-check-${cluster.location}-${cluster.name}`}
                  />
                </td>
                <td>
                  {cluster.name}{" "}
                  {cluster.alreadyAdded ? (
                    <Badge tone="neutral">Already added</Badge>
                  ) : null}
                </td>
                <td>{cluster.location}</td>
                <td>{cluster.profile}</td>
              </tr>
            ))}
            {listing.value.failures.map((failure) => (
              <tr
                key={`failure-${failure.location}`}
                data-testid="cloud-location-failure"
              >
                <td />
                <td colSpan={3}>
                  <Badge tone="warn">{failure.location}</Badge>{" "}
                  {failure.message}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    );
  }

  return (
    <>
      <p className={styles.hint}>
        Profile {profile.name} · account {profile.accountId} · role{" "}
        {profile.roleName}
      </p>
      {regionPicker}
      <div>
        <Button
          onClick={() => void list()}
          disabled={usable.length === 0 || listing?.state === "loading"}
          data-testid="cloud-list-clusters"
        >
          List clusters
        </Button>
      </div>
      {clusters}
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
