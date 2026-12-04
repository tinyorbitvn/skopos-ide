import type { ManagedVersion } from "../../ipc/generated/ManagedVersion";
import type { ToolCheck } from "../../ipc/generated/ToolCheck";
import type { ToolChoice } from "../../ipc/generated/ToolChoice";
import type { ToolName } from "../../ipc/generated/ToolName";

export const DEFAULT_VALUE = "default";
export const PATH_VALUE = "path";

export function choiceValue(choice: ToolChoice): string {
  switch (choice.kind) {
    case "managed":
      return `managed:${choice.version}`;
    case "path":
      return PATH_VALUE;
    default:
      return DEFAULT_VALUE;
  }
}

export function choiceFrom(value: string, path: string): ToolChoice {
  if (value.startsWith("managed:")) {
    return { kind: "managed", version: value.slice("managed:".length) };
  }
  if (value === PATH_VALUE) return { kind: "path", path };
  return { kind: "default" };
}

/** The `<n>` of a `v1.<n>…` cluster version, vendor suffixes included. */
export function clusterMinorOf(version: string | null): number | null {
  const match = version?.trim().match(/^v?1\.(\d+)/);
  return match ? Number(match[1]) : null;
}

export function matchesCluster(
  v: ManagedVersion,
  minor: number | null,
): boolean {
  if (minor === null) return false;
  if (v.tool === "kubectl") return clusterMinorOf(v.version) === minor;
  return (
    v.kubeMin !== null &&
    v.kubeMax !== null &&
    v.kubeMin <= minor &&
    minor <= v.kubeMax
  );
}

export function optionLabel(v: ManagedVersion, minor: number | null): string {
  return matchesCluster(v, minor)
    ? `${v.version} · managed · matches the cluster`
    : `${v.version} · managed`;
}

export interface MinorRange {
  min: number;
  max: number;
}

/** kubectl: one minor either side. helm: the range of the pinned helm of the same minor. */
export function rangeOf(
  tool: ToolName,
  version: string | null,
  versions: ManagedVersion[],
): MinorRange | null {
  if (version === null) return null;
  if (tool === "kubectl") {
    const minor = clusterMinorOf(version);
    return minor === null ? null : { min: minor - 1, max: minor + 1 };
  }
  const prefix = version.match(/^v?\d+\.\d+\./)?.[0];
  const same = versions.find(
    (v) =>
      v.tool === "helm" && prefix !== undefined && v.version.startsWith(prefix),
  );
  return same?.kubeMin != null && same.kubeMax != null
    ? { min: same.kubeMin, max: same.kubeMax }
    : null;
}

export function supportHint(
  tool: ToolName,
  version: string | null,
  range: MinorRange | null,
  clusterVersion: string | null,
): string | null {
  const minor = clusterMinorOf(clusterVersion);
  if (
    version === null ||
    range === null ||
    minor === null ||
    clusterVersion === null
  )
    return null;
  if (range.min <= minor && minor <= range.max) return null;
  return `${tool} ${version} supports clusters v1.${range.min} to v1.${range.max}. This cluster runs ${clusterVersion.trim()}.`;
}

export function defaultLabel(check: ToolCheck | undefined): string {
  if (check === undefined) return "App default";
  if (check.version === null) return "App default · not found";
  const from =
    check.source === "path"
      ? "from PATH"
      : check.source === "preferences"
        ? "from Preferences"
        : "managed";
  return `App default · ${check.version} · ${from}`;
}
