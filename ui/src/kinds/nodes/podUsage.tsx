import type { Column } from "../../design";
import {
  clockTime,
  DASH,
  formatBytes,
  formatCores,
} from "../../features/metrics/format";
import type { NodePodsView } from "../../features/metrics/useNodePodsUsage";
import { NO_ACCESS_TIP } from "../../features/metrics/useNodesDisk";
import type { GpuSource } from "../../ipc/generated/GpuSource";
import type { UsageAmount } from "../../ipc/generated/UsageAmount";
import type { KubeObject } from "../objects";
import { ShareBar } from "../ShareBar";

export const NOT_RUNNING_TIP = "Not running";
export const NO_SAMPLE_TIP = "No sample yet";
export const GPU_TIPS = {
  noPrometheus:
    "GPU use needs Prometheus with dcgm-exporter. Showing allocated GPUs.",
  dcgm: "No dcgm-exporter metrics for this Pod. Showing allocated GPUs.",
  dcgmFailed: "GPU query failed. Showing allocated GPUs.",
} as const;

/** Starting widths in the Node drawer; a dragged width still wins. */
const WIDTHS: Record<string, string> = {
  name: "180px",
  status: "104px",
  ready: "56px",
  restarts: "72px",
};
/** A 48 px bar, a 6 px gap and "100%", inside 12 px of padding on each side. */
const USAGE_WIDTH = "112px";
/** The bar and "100% · 8". */
const GPU_WIDTH = "128px";

type Resource = "cpu" | "memory" | "disk";

/**
 * What a cell's bar measures: the share of the limit, coloured by level; else the share of the
 * request in a neutral tone, since a Pod may use more than it asked for; null without either,
 * or without a measured use.
 */
export function measureAgainst(
  amount: UsageAmount,
): { percent: number; tone: "levels" | "neutral" } | null {
  const { used, request, limit } = amount;
  if (used === null) return null;
  if (limit !== null && limit > 0) {
    return { percent: Math.round((used / limit) * 100), tone: "levels" };
  }
  if (request !== null && request > 0) {
    return { percent: Math.round((used / request) * 100), tone: "neutral" };
  }
  return null;
}

/** `410 MiB used · request 256 MiB · limit 512 MiB`, leaving out what the Pod does not set. */
export function amountTitle(
  amount: UsageAmount,
  format: (value: number) => string,
): string {
  const parts: string[] = [];
  if (amount.used !== null) parts.push(`${format(amount.used)} used`);
  if (amount.request !== null) parts.push(`request ${format(amount.request)}`);
  if (amount.limit !== null) parts.push(`limit ${format(amount.limit)}`);
  return parts.join(" · ");
}

function uidOf(row: KubeObject): string {
  return row.metadata.uid ?? "";
}

/** Why a cell has no number, for its tooltip; none when a note above the table says why. */
function emptyTip(
  view: NodePodsView,
  row: KubeObject,
  resource: Resource,
): string | undefined {
  const latest = view.latest;
  if (latest === null || latest.state === "metricsOff") return undefined;
  if (row.status?.phase !== "Running") return NOT_RUNNING_TIP;
  const fromServer = latest.cpuMemoryFrom.kind === "metricsServer";
  if (resource === "disk" && fromServer) return NO_ACCESS_TIP;
  if (latest.summary.kind !== "ok" && !fromServer) return undefined;
  return NO_SAMPLE_TIP;
}

function amountColumn(
  id: Resource,
  header: string,
  view: NodePodsView,
  format: (value: number) => string,
): Column<KubeObject> {
  const amountOf = (row: KubeObject): UsageAmount | null =>
    view.pods.get(uidOf(row))?.[id] ?? null;
  return {
    id,
    header,
    width: USAGE_WIDTH,
    align: "end",
    sortable: true,
    sortValue: (row) => {
      const amount = amountOf(row);
      if (amount === null || amount.used === null) return null;
      return measureAgainst(amount)?.percent ?? amount.used;
    },
    render: (row) => {
      const testId = `usage-${id}`;
      const amount = amountOf(row);
      if (amount === null || amount.used === null) {
        return (
          <span data-testid={testId} title={emptyTip(view, row, id)}>
            {DASH}
          </span>
        );
      }
      const title = amountTitle(amount, format);
      const bar = measureAgainst(amount);
      if (bar === null) {
        return (
          <span data-testid={testId} title={title}>
            {format(amount.used)}
          </span>
        );
      }
      return (
        <ShareBar
          percent={bar.percent}
          tone={bar.tone}
          label={`${header} used`}
          title={title}
          testId={testId}
        />
      );
    },
  };
}

function gpuTip(source: GpuSource | undefined): string | undefined {
  switch (source?.kind) {
    case "noPrometheus":
      return GPU_TIPS.noPrometheus;
    case "dcgm":
      return GPU_TIPS.dcgm;
    case "dcgmFailed":
      return GPU_TIPS.dcgmFailed;
    default:
      return undefined;
  }
}

function gpuCount(allocated: number): string {
  return allocated === 1 ? "1 GPU" : `${allocated} GPUs`;
}

function gpuColumn(view: NodePodsView): Column<KubeObject> {
  const gpuOf = (row: KubeObject) => view.pods.get(uidOf(row))?.gpu ?? null;
  return {
    id: "gpu",
    header: "GPU",
    width: GPU_WIDTH,
    align: "end",
    sortable: true,
    sortValue: (row) => {
      const gpu = gpuOf(row);
      if (gpu === null) return null;
      return gpu.utilization === null
        ? gpu.allocated
        : Math.round(gpu.utilization * 100);
    },
    render: (row) => {
      const gpu = gpuOf(row);
      if (gpu === null) return <span data-testid="usage-gpu">{DASH}</span>;
      if (gpu.utilization === null) {
        return (
          <span data-testid="usage-gpu" title={gpuTip(view.latest?.gpuFrom)}>
            {gpuCount(gpu.allocated)}
          </span>
        );
      }
      const percent = Math.round(gpu.utilization * 100);
      const vram =
        gpu.memoryBytes === null
          ? ""
          : ` · VRAM ${formatBytes(gpu.memoryBytes)}`;
      return (
        <ShareBar
          percent={percent}
          label="GPU used"
          title={`Utilization ${percent}%${vram} · ${gpu.allocated} ${gpu.resource}`}
          suffix={` · ${gpu.allocated}`}
          testId="usage-gpu"
        />
      );
    },
  };
}

/**
 * The Node drawer's Pods columns (spec §5.1): the shared Name, Status, Ready and Restarts at
 * the drawer's widths, then CPU, Memory, Disk and GPU from `view`. Node is left out: every row
 * is on the drawer's node.
 */
export function nodePodColumns(
  base: Column<KubeObject>[],
  view: NodePodsView,
): Column<KubeObject>[] {
  return [
    ...base
      .filter((column) => column.id !== "node")
      .map((column) => ({
        ...column,
        width: WIDTHS[column.id] ?? column.width,
      })),
    amountColumn("cpu", "CPU", view, formatCores),
    amountColumn("memory", "Memory", view, formatBytes),
    amountColumn("disk", "Disk", view, formatBytes),
    gpuColumn(view),
  ];
}

/** The muted lines above the Pods table (spec §5.4); none when all is well. */
export function usageNotes(view: NodePodsView, node: string): string[] {
  const notes: string[] = [];
  if (view.error !== null) notes.push(`Usage could not be read: ${view.error}`);
  const latest = view.latest;
  if (latest === null) {
    if (view.error === null) notes.push("Loading usage");
    return notes;
  }
  if (latest.state === "metricsOff") {
    notes.push("Metrics are off for this cluster");
    return notes;
  }
  const summary = latest.summary;
  if (summary.kind === "failed") {
    notes.push(`The kubelet on ${node} did not answer: ${summary.message}`);
    if (view.lastRead !== null) {
      notes.push(`Last read ${clockTime(Date.parse(view.lastRead) / 1000)}`);
    }
  }
  if (summary.kind === "forbidden") {
    const source = latest.cpuMemoryFrom;
    switch (source.kind) {
      case "metricsServer":
        notes.push(
          "CPU and memory from metrics-server. Disk needs access to nodes/proxy.",
        );
        break;
      case "noMetricsServer":
        notes.push(
          "No usage: no access to nodes/proxy, and metrics.k8s.io is not served",
        );
        break;
      case "metricsServerForbidden":
        notes.push("No usage: no access to nodes/proxy or to metrics.k8s.io");
        break;
      case "metricsServerFailed":
        notes.push(
          `No usage: no access to nodes/proxy, and metrics-server failed: ${source.message}`,
        );
        break;
      default:
        break;
    }
  }
  if (latest.gpuFrom.kind === "dcgmFailed") {
    notes.push(`GPU query failed: ${latest.gpuFrom.message}`);
  }
  return notes;
}
