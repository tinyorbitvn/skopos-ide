import { useEffect, useState } from "react";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { NodePodsUsage } from "../../ipc/generated/NodePodsUsage";
import type { PodUsage } from "../../ipc/generated/PodUsage";
import { USAGE_POLL_MS } from "../../stores/metrics";

/** What the Node drawer's Pods table shows of their use. */
export interface NodePodsView {
  /** The newest answer; null before the first one. */
  latest: NodePodsUsage | null;
  /**
   * By Pod UID: the newest answer's Pods or, while the kubelet fails, the Pods of the newest
   * answer it gave.
   */
  pods: Map<string, PodUsage>;
  /** When `pods` was read (RFC 3339), when that is older than `latest`. */
  lastRead: string | null;
  /** Why the newest call failed, such as a Pods list this account may not read. */
  error: string | null;
}

const EMPTY: NodePodsView = {
  latest: null,
  pods: new Map(),
  lastRead: null,
  error: null,
};

function byUid(usage: NodePodsUsage): Map<string, PodUsage> {
  return new Map(usage.pods.map((pod) => [pod.uid, pod]));
}

/**
 * Reads the use of `node`'s Pods now and every 15 s while the window shows. A poll is
 * skipped while the last one is under way, and a hidden window asks nothing until it shows
 * again (`useNodesDisk`'s pattern). While the kubelet fails, the numbers it gave last stay,
 * with their time; a failed call keeps the last answer and says why.
 */
export function useNodePodsUsage(
  clusterId: string,
  node: string,
): NodePodsView {
  const [view, setView] = useState<NodePodsView>(EMPTY);
  useEffect(() => {
    setView(EMPTY);
    let alive = true;
    let reading = false;
    // A poll fell while the window was hidden.
    let missed = false;
    // The newest answer whose Summary was read.
    let lastOk: NodePodsUsage | null = null;
    const read = () => {
      if (reading) return;
      if (document.visibilityState !== "visible") {
        missed = true;
        return;
      }
      missed = false;
      reading = true;
      api
        .metricsNodePodsUsage(clusterId, node)
        .then((usage) => {
          if (!alive) return;
          const failed = usage.summary.kind === "failed";
          if (!failed) lastOk = usage;
          const shown = failed && lastOk !== null ? lastOk : usage;
          setView({
            latest: usage,
            pods: byUid(shown),
            lastRead: shown === usage ? null : shown.timestamp,
            error: null,
          });
        })
        .catch((e: unknown) => {
          if (!alive) return;
          setView((current) => ({ ...current, error: failureMessage(e) }));
        })
        .finally(() => {
          reading = false;
        });
    };
    const onVisibility = () => {
      if (missed) read();
    };
    read();
    const timer = setInterval(read, USAGE_POLL_MS);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      alive = false;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [clusterId, node]);
  return view;
}
