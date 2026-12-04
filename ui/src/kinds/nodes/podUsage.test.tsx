import { fireEvent, render, screen, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { type Column, DataTable } from "../../design";
import {
  clockTime,
  formatBytes,
  formatCores,
} from "../../features/metrics/format";
import type { NodePodsView } from "../../features/metrics/useNodePodsUsage";
import type { GpuUsage } from "../../ipc/generated/GpuUsage";
import type { NodePodsUsage } from "../../ipc/generated/NodePodsUsage";
import type { PodUsage } from "../../ipc/generated/PodUsage";
import type { KubeObject } from "../objects";
import {
  amountTitle,
  GPU_TIPS,
  measureAgainst,
  NO_SAMPLE_TIP,
  NOT_RUNNING_TIP,
  nodePodColumns,
  usageNotes,
} from "./podUsage";

const MIB = 2 ** 20;
const NONE = { used: null, request: null, limit: null };

/** The shared columns, as PodList builds them; the first cell is the Pod's name. */
const BASE: Column<KubeObject>[] = [
  "name",
  "status",
  "ready",
  "restarts",
  "node",
].map((id) => ({
  id,
  header: id,
  render: (p: KubeObject) => (id === "name" ? p.metadata.name : ""),
}));

function row(name: string, uid: string, phase = "Running"): KubeObject {
  return {
    metadata: { name, namespace: "shop", uid },
    status: { phase },
  } as KubeObject;
}

function pod(uid: string, over: Partial<PodUsage> = {}): PodUsage {
  return {
    namespace: "shop",
    name: uid,
    uid,
    cpu: NONE,
    memory: NONE,
    disk: NONE,
    gpu: null,
    ...over,
  };
}

function view(
  pods: PodUsage[],
  latest: Partial<NodePodsUsage> = {},
  rest: Partial<NodePodsView> = {},
): NodePodsView {
  return {
    latest: {
      timestamp: "2026-12-04T10:00:00Z",
      state: "ready",
      summary: { kind: "ok" },
      cpuMemoryFrom: { kind: "kubelet" },
      gpuFrom: { kind: "noGpuPods" },
      pods,
      ...latest,
    },
    pods: new Map(pods.map((p) => [p.uid, p])),
    lastRead: null,
    error: null,
    ...rest,
  };
}

const LOADING: NodePodsView = {
  latest: null,
  pods: new Map(),
  lastRead: null,
  error: null,
};

function show(rows: KubeObject[], usage: NodePodsView) {
  return render(
    <DataTable
      rows={rows}
      columns={nodePodColumns(BASE, usage)}
      rowKey={(r) => r.metadata.uid ?? ""}
    />,
  );
}

function names(): (string | null | undefined)[] {
  return screen
    .getAllByTestId("row")
    .map((tr) => within(tr).getAllByRole("cell")[0]?.textContent);
}

function cell(name: string, id: string): HTMLElement {
  const tr = screen
    .getAllByTestId("row")
    .find((r) => within(r).getAllByRole("cell")[0]?.textContent === name);
  if (!tr) throw new Error(`no row ${name}`);
  return within(tr).getByTestId(`usage-${id}`);
}

function gpu(utilization: number | null, allocated = 1): GpuUsage {
  return {
    allocated,
    resource: "nvidia.com/gpu",
    utilization,
    memoryBytes: utilization === null ? null : 7.9 * 2 ** 30,
  };
}

test("a bar measures use against the limit, else the request, else nothing", () => {
  expect(measureAgainst({ used: 0.85, request: 0.5, limit: 1 })).toEqual({
    percent: 85,
    tone: "levels",
  });
  expect(measureAgainst({ used: 0.75, request: 0.5, limit: null })).toEqual({
    percent: 150,
    tone: "neutral",
  });
  expect(measureAgainst({ used: 0.31, request: null, limit: null })).toBeNull();
  expect(measureAgainst({ used: null, request: 0.5, limit: 1 })).toBeNull();
  expect(measureAgainst({ used: 1, request: 0, limit: 0 })).toBeNull();
});

test("a cell's title says the amounts the Pod has", () => {
  expect(
    amountTitle(
      { used: 410 * MIB, request: 256 * MIB, limit: 512 * MIB },
      formatBytes,
    ),
  ).toBe("410 MiB used · request 256 MiB · limit 512 MiB");
  expect(
    amountTitle({ used: 0.31, request: null, limit: null }, formatCores),
  ).toBe("310m used");
});

test("the columns are the shared ones without Node, then CPU, Memory, Disk and GPU", () => {
  show([row("web", "u1")], view([]));
  expect(
    screen.getAllByRole("columnheader").map((th) => th.textContent),
  ).toEqual([
    "name",
    "status",
    "ready",
    "restarts",
    "CPU",
    "Memory",
    "Disk",
    "GPU",
  ]);
});

test("cells show a bar against the limit or request, the amount alone, or a dash that says why", () => {
  show(
    [
      row("limited", "u1"),
      row("requested", "u2"),
      row("bare", "u3"),
      row("waiting", "u4"),
      row("pending", "u5", "Pending"),
    ],
    view([
      pod("u1", { cpu: { used: 0.85, request: 0.5, limit: 1 } }),
      pod("u2", { cpu: { used: 0.75, request: 0.5, limit: null } }),
      pod("u3", { cpu: { used: 0.31, request: null, limit: null } }),
      pod("u4"),
      pod("u5"),
    ]),
  );
  const limited = cell("limited", "cpu");
  expect(
    within(limited)
      .getByRole("meter", { name: "CPU used" })
      .getAttribute("data-level"),
  ).toBe("warn");
  expect(limited.textContent).toBe("85%");
  expect(limited.getAttribute("title")).toBe(
    "850m used · request 500m · limit 1 core",
  );
  const requested = cell("requested", "cpu");
  expect(within(requested).getByRole("meter").getAttribute("data-level")).toBe(
    "neutral",
  );
  expect(requested.textContent).toBe("150%");
  expect(cell("bare", "cpu").textContent).toBe("310m");
  expect(cell("waiting", "cpu").textContent).toBe("—");
  expect(cell("waiting", "cpu").getAttribute("title")).toBe(NO_SAMPLE_TIP);
  expect(cell("pending", "memory").getAttribute("title")).toBe(NOT_RUNNING_TIP);
});

test("a row reads the use of its own UID only", () => {
  // web-0 was recreated: the answer is still about the old Pod.
  show(
    [row("web-0", "new-uid")],
    view([
      pod("old-uid", {
        name: "web-0",
        cpu: { used: 0.5, request: null, limit: null },
      }),
    ]),
  );
  expect(cell("web-0", "cpu").textContent).toBe("—");
});

test("with CPU and memory from metrics-server, Disk says the kubelet is out of reach", () => {
  show(
    [row("web", "u1")],
    view([pod("u1", { cpu: { used: 0.25, request: null, limit: null } })], {
      summary: { kind: "forbidden" },
      cpuMemoryFrom: { kind: "metricsServer" },
    }),
  );
  expect(cell("web", "cpu").textContent).toBe("250m");
  expect(cell("web", "disk").getAttribute("title")).toBe(
    "No access to nodes/proxy, where kubelets report disk use",
  );
});

test("the GPU cell shows DCGM's utilization, else the allocation, else a dash", () => {
  show(
    [row("train", "u1"), row("eval", "u2"), row("web", "u3")],
    view(
      [
        pod("u1", { gpu: gpu(0.88) }),
        pod("u2", { gpu: gpu(null, 2) }),
        pod("u3"),
      ],
      { gpuFrom: { kind: "dcgm" } },
    ),
  );
  const train = cell("train", "gpu");
  expect(train.textContent).toBe("88% · 1");
  expect(
    within(train)
      .getByRole("meter", { name: "GPU used" })
      .getAttribute("data-level"),
  ).toBe("warn");
  expect(train.getAttribute("title")).toBe(
    "Utilization 88% · VRAM 7.9 GiB · 1 nvidia.com/gpu",
  );
  expect(cell("eval", "gpu").textContent).toBe("2 GPUs");
  expect(cell("eval", "gpu").getAttribute("title")).toBe(GPU_TIPS.dcgm);
  expect(cell("web", "gpu").textContent).toBe("—");
});

test("an allocation's tooltip says why there is no utilization", () => {
  const cases: [NodePodsUsage["gpuFrom"], string][] = [
    [{ kind: "noPrometheus" }, GPU_TIPS.noPrometheus],
    [{ kind: "dcgmFailed", message: "query timed out" }, GPU_TIPS.dcgmFailed],
  ];
  for (const [gpuFrom, tip] of cases) {
    const { unmount } = show(
      [row("train", "u1")],
      view([pod("u1", { gpu: gpu(null) })], { gpuFrom }),
    );
    expect(cell("train", "gpu").textContent).toBe("1 GPU");
    expect(cell("train", "gpu").getAttribute("title")).toBe(tip);
    unmount();
  }
});

test("usage columns sort by percent, and a dash sorts last both ways", () => {
  show(
    [row("dash", "u1"), row("high", "u2"), row("low", "u3")],
    view([
      pod("u1"),
      pod("u2", { cpu: { used: 0.9, request: null, limit: 1 } }),
      pod("u3", { cpu: { used: 0.1, request: null, limit: 1 } }),
    ]),
  );
  fireEvent.click(screen.getByRole("button", { name: "CPU" }));
  expect(names()).toEqual(["low", "high", "dash"]);
  fireEvent.click(screen.getByRole("button", { name: "CPU" }));
  expect(names()).toEqual(["high", "low", "dash"]);
});

test("no note when all is well, and one for each state that is not", () => {
  expect(usageNotes(view([]), "n1")).toEqual([]);
  expect(usageNotes(LOADING, "n1")).toEqual(["Loading usage"]);
  expect(usageNotes(view([], { state: "metricsOff" }), "n1")).toEqual([
    "Metrics are off for this cluster",
  ]);
  const forbidden = (cpuMemoryFrom: NodePodsUsage["cpuMemoryFrom"]) =>
    usageNotes(
      view([], { summary: { kind: "forbidden" }, cpuMemoryFrom }),
      "n1",
    );
  expect(forbidden({ kind: "metricsServer" })).toEqual([
    "CPU and memory from metrics-server. Disk needs access to nodes/proxy.",
  ]);
  expect(forbidden({ kind: "noMetricsServer" })).toEqual([
    "No usage: no access to nodes/proxy, and metrics.k8s.io is not served",
  ]);
  expect(forbidden({ kind: "metricsServerForbidden" })).toEqual([
    "No usage: no access to nodes/proxy or to metrics.k8s.io",
  ]);
  expect(
    forbidden({ kind: "metricsServerFailed", message: "service unavailable" }),
  ).toEqual([
    "No usage: no access to nodes/proxy, and metrics-server failed: service unavailable",
  ]);
  expect(
    usageNotes(
      view([], { gpuFrom: { kind: "dcgmFailed", message: "query timed out" } }),
      "n1",
    ),
  ).toEqual(["GPU query failed: query timed out"]);
  expect(usageNotes({ ...view([]), error: "pods is forbidden" }, "n1")).toEqual(
    ["Usage could not be read: pods is forbidden"],
  );
  expect(usageNotes({ ...LOADING, error: "pods is forbidden" }, "n1")).toEqual([
    "Usage could not be read: pods is forbidden",
  ]);
});

test("a failed kubelet says so and when the shown numbers were read", () => {
  const lastRead = "2026-12-04T10:00:00Z";
  const failed = {
    summary: { kind: "failed", message: "timed out after 5s" },
  } as const;
  expect(usageNotes(view([], failed, { lastRead }), "worker-02")).toEqual([
    "The kubelet on worker-02 did not answer: timed out after 5s",
    `Last read ${clockTime(Date.parse(lastRead) / 1000)}`,
  ]);
  expect(usageNotes(view([], failed), "n1")).toEqual([
    "The kubelet on n1 did not answer: timed out after 5s",
  ]);
});
