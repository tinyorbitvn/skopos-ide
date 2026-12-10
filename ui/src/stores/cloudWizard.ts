import { create } from "zustand";
import type { AwsProfile } from "../ipc/generated/AwsProfile";
import type { AwsSsoSession } from "../ipc/generated/AwsSsoSession";
import type { CloudCluster } from "../ipc/generated/CloudCluster";
import type { CloudProvider } from "../ipc/generated/CloudProvider";
import type { GcpConfiguration } from "../ipc/generated/GcpConfiguration";
import type { SignInTarget } from "../ipc/generated/SignInTarget";

/** The wizard's steps, from 1 (cloud wizard spec §8.3). */
export type WizardStep = 1 | 2 | 3 | 4 | 5;

export const WIZARD_STEPS = [
  "Cloud",
  "Profile",
  "Sign in",
  "Clusters",
  "Review",
];

/** What the Profile step chose: an SSO session to make a profile under, or a whole profile. */
export type WizardChoice =
  | { kind: "session"; session: AwsSsoSession }
  | { kind: "profile"; profile: AwsProfile };

interface CloudWizardState {
  open: boolean;
  step: WizardStep;
  /** The current step's last action failed: the stepper shows it. */
  failed: boolean;
  provider: CloudProvider;
  choice: WizardChoice | null;
  /** The profile the Clusters step lists with: the chosen one, or the one it saved. */
  profile: AwsProfile | null;
  /**
   * The gcloud configuration the Profile step chose (Google Cloud), as listed then. The Clusters
   * step ticks its project first.
   */
  gcpConfiguration: GcpConfiguration | null;
  /** The clusters ticked in the Clusters step, for the Review step. */
  selected: CloudCluster[];
  /** The sign-in or install that is running, which closing the wizard cancels. */
  runId: string | null;
  openWizard(): void;
  close(): void;
  goTo(step: WizardStep): void;
  setProvider(provider: CloudProvider): void;
  choose(choice: WizardChoice): void;
  setProfile(profile: AwsProfile): void;
  setGcpConfiguration(configuration: GcpConfiguration): void;
  setSelected(clusters: CloudCluster[]): void;
  setRunId(runId: string | null): void;
  setFailed(failed: boolean): void;
}

const INITIAL = {
  open: false,
  step: 1 as WizardStep,
  failed: false,
  provider: "aws" as CloudProvider,
  choice: null,
  profile: null,
  gcpConfiguration: null as GcpConfiguration | null,
  selected: [] as CloudCluster[],
  runId: null,
};

export const useCloudWizard = create<CloudWizardState>((set, get) => ({
  ...INITIAL,
  openWizard() {
    if (!get().open) set({ ...INITIAL, open: true });
  },
  close() {
    set({ ...INITIAL });
  },
  goTo(step) {
    set({ step, failed: false });
  },
  setProvider(provider) {
    if (provider === get().provider) return;
    // What one cloud chose means nothing to another.
    set({
      provider,
      choice: null,
      profile: null,
      gcpConfiguration: null,
      selected: [],
      failed: false,
    });
  },
  choose(choice) {
    set({
      choice,
      profile: choice.kind === "profile" ? choice.profile : null,
      selected: [],
    });
  },
  setProfile(profile) {
    set({ profile, selected: [] });
  },
  setGcpConfiguration(gcpConfiguration) {
    set({ gcpConfiguration, selected: [] });
  },
  setSelected(selected) {
    set({ selected });
  },
  setRunId(runId) {
    set({ runId });
  },
  setFailed(failed) {
    set({ failed });
  },
}));

/** A key that changes when the sign-in target does. */
export function targetKey(target: SignInTarget): string {
  switch (target.kind) {
    case "azure":
      return "azure";
    case "gcp":
      return `gcp:${target.configuration}`;
    default:
      return `${target.kind}:${target.name}`;
  }
}

export function signInTarget(choice: WizardChoice): SignInTarget {
  return choice.kind === "session"
    ? { kind: "awsSession", name: choice.session.name }
    : { kind: "awsProfile", name: choice.profile.name };
}

export function resetCloudWizardForTest(): void {
  useCloudWizard.setState({ ...INITIAL });
}
