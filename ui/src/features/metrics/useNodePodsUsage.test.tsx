import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { NodePodsUsage } from "../../ipc/generated/NodePodsUsage";
import type { PodUsage } from "../../ipc/generated/PodUsage";
import { USAGE_POLL_MS } from "../../stores/metrics";
import { mockBackend } from "../../test/ipc";
import { useNodePodsUsage } from "./useNodePodsUsage";

const WEB: PodUsage = {
  namespace: "shop",
  name: "web-0",
  uid: "u1",
  cpu: { used: 0.25, request: 0.5, limit: null },
  memory: { used: 1024, request: null, limit: null },
  disk: { used: 2048, request: null, limit: null },
  gpu: null,
};

function answer(over: Partial<NodePodsUsage> = {}): NodePodsUsage {
  return {
    timestamp: "2026-12-04T10:00:00Z",
    state: "ready",
    summary: { kind: "ok" },
    cpuMemoryFrom: { kind: "kubelet" },
    gpuFrom: { kind: "noGpuPods" },
    pods: [WEB],
    ...over,
  };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

test("reads the node now and every 15 s, keyed by Pod UID", async () => {
  const backend = mockBackend({ metrics_node_pods_usage: () => answer() });
  const { result } = renderHook(() => useNodePodsUsage("c1", "n1"));
  expect(result.current.latest).toBeNull();
  await act(async () => {});
  expect(backend.callsTo("metrics_node_pods_usage")).toEqual([
    { id: "c1", node: "n1" },
  ]);
  expect(result.current.pods.get("u1")?.cpu.used).toBe(0.25);
  expect(result.current.lastRead).toBeNull();
  expect(result.current.error).toBeNull();
  await act(async () => {
    vi.advanceTimersByTime(USAGE_POLL_MS);
  });
  expect(backend.callsTo("metrics_node_pods_usage")).toHaveLength(2);
});

test("does not ask while a read is under way, nor while the window is hidden", async () => {
  const answers: ((usage: NodePodsUsage) => void)[] = [];
  const backend = mockBackend({
    metrics_node_pods_usage: () =>
      new Promise<NodePodsUsage>((resolve) => {
        answers.push(resolve);
      }),
  });
  renderHook(() => useNodePodsUsage("c1", "n1"));
  await act(async () => {});
  await act(async () => {
    vi.advanceTimersByTime(USAGE_POLL_MS);
  });
  expect(backend.callsTo("metrics_node_pods_usage")).toHaveLength(1);
  await act(async () => {
    answers[0]?.(answer());
  });

  const visibility = vi
    .spyOn(document, "visibilityState", "get")
    .mockReturnValue("hidden");
  await act(async () => {
    vi.advanceTimersByTime(USAGE_POLL_MS);
  });
  expect(backend.callsTo("metrics_node_pods_usage")).toHaveLength(1);
  visibility.mockReturnValue("visible");
  await act(async () => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
  expect(backend.callsTo("metrics_node_pods_usage")).toHaveLength(2);
});

test("keeps the kubelet's last numbers, with their time, while it fails", async () => {
  let next = answer();
  mockBackend({ metrics_node_pods_usage: () => next });
  const { result } = renderHook(() => useNodePodsUsage("c1", "n1"));
  await act(async () => {});
  next = answer({
    timestamp: "2026-12-04T10:00:15Z",
    summary: { kind: "failed", message: "timed out after 5s" },
    pods: [{ ...WEB, cpu: { used: null, request: 0.5, limit: null } }],
  });
  await act(async () => {
    vi.advanceTimersByTime(USAGE_POLL_MS);
  });
  expect(result.current.latest?.summary).toEqual({
    kind: "failed",
    message: "timed out after 5s",
  });
  expect(result.current.pods.get("u1")?.cpu.used).toBe(0.25);
  expect(result.current.lastRead).toBe("2026-12-04T10:00:00Z");

  next = answer({ timestamp: "2026-12-04T10:00:30Z" });
  await act(async () => {
    vi.advanceTimersByTime(USAGE_POLL_MS);
  });
  expect(result.current.lastRead).toBeNull();
});

test("a failed call keeps the last answer and says why", async () => {
  let fail = false;
  mockBackend({
    metrics_node_pods_usage: () => {
      if (fail) throw { code: "Forbidden", message: "pods is forbidden" };
      return answer();
    },
  });
  const { result } = renderHook(() => useNodePodsUsage("c1", "n1"));
  await act(async () => {});
  fail = true;
  await act(async () => {
    vi.advanceTimersByTime(USAGE_POLL_MS);
  });
  expect(result.current.error).toBe("pods is forbidden");
  expect(result.current.pods.get("u1")).toBeDefined();
  expect(result.current.latest?.state).toBe("ready");
});

test("starts over for another node", async () => {
  const backend = mockBackend({ metrics_node_pods_usage: () => answer() });
  const { rerender } = renderHook(
    ({ node }: { node: string }) => useNodePodsUsage("c1", node),
    { initialProps: { node: "n1" } },
  );
  await act(async () => {});
  rerender({ node: "n2" });
  await act(async () => {});
  expect(backend.callsTo("metrics_node_pods_usage").at(-1)).toEqual({
    id: "c1",
    node: "n2",
  });
});
