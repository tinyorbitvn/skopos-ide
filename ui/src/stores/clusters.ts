import { useCallback, useEffect, useState } from "react";
import { toast } from "../design";
import { api } from "../ipc/api";
import { failureMessage } from "../ipc/client";
import { events } from "../ipc/events";
import type { ConnectionState } from "../ipc/generated/ConnectionState";
import type { SignInPrompt } from "../ipc/generated/SignInPrompt";
import { useCatalog } from "./catalog";
import { useExecConsent } from "./execConsent";

const DISCONNECTED: ConnectionState = { status: "disconnected" };

/**
 * The live connection state of a cluster. The catalog store applies each
 * `cluster://state` event, so this follows them without a store of its own.
 */
export function useClusterState(id: string): ConnectionState {
  return useCatalog(
    (s) => s.clusters.find((c) => c.id === id)?.state ?? DISCONNECTED,
  );
}

/**
 * What the cluster's credential plugin asks the person to do while it runs, such as a
 * device code to enter on a page. Only a connecting or connected cluster runs one.
 */
export function useSignInPrompt(id: string): SignInPrompt | null {
  const status = useClusterState(id).status;
  const running = status === "connecting" || status === "connected";
  const [prompt, setPrompt] = useState<SignInPrompt | null>(null);
  useEffect(() => {
    setPrompt(null);
    if (!running) return;
    let alive = true;
    // An event is newer than any answer still on its way.
    let heard = false;
    let stop: (() => void) | null = null;
    // Listening first, so that a prompt shown while the answer is on its way is not lost.
    void events
      .onClusterSignIn((change) => {
        if (!alive || change.id !== id) return;
        heard = true;
        setPrompt(change.prompt);
      })
      .then((unlisten) => {
        if (!alive) {
          unlisten();
          return;
        }
        stop = unlisten;
        api
          .clusterSignIn(id)
          .then((current) => {
            if (alive && !heard) setPrompt(current);
          })
          .catch(() => {});
      });
    return () => {
      alive = false;
      stop?.();
    };
  }, [id, running]);
  return prompt;
}

const NO_NAMESPACES: string[] = [];

/** The connected cluster's namespaces, for a namespace filter's options. */
export function useClusterNamespaces(clusterId: string): string[] {
  const state = useClusterState(clusterId);
  return state.status === "connected" ? state.info.namespaces : NO_NAMESPACES;
}

/**
 * Starts a connect. Every connect in the interface goes through here: when the
 * kubeconfig would run a program the user has not allowed, this opens the consent
 * dialog for the cluster.
 */
export async function connectAndAsk(id: string): Promise<ConnectionState> {
  const state = await api.clusterConnect(id);
  if (state.status === "failed" && state.kind === "execNotAllowed") {
    useExecConsent.getState().ask(id);
  }
  return state;
}

/** Connect and disconnect for one cluster, with a flag for a call in flight. */
export function useConnect(id: string): {
  connect(): Promise<void>;
  disconnect(): Promise<void>;
  busy: boolean;
} {
  const [busy, setBusy] = useState(false);

  const run = useCallback(
    async (action: "connect" | "disconnect"): Promise<void> => {
      setBusy(true);
      try {
        if (action === "connect") await connectAndAsk(id);
        else await api.clusterDisconnect(id);
      } catch (error) {
        toast.error(`Could not ${action}`, failureMessage(error));
      } finally {
        setBusy(false);
      }
    },
    [id],
  );

  const connect = useCallback(() => run("connect"), [run]);
  const disconnect = useCallback(() => run("disconnect"), [run]);
  return { connect, disconnect, busy };
}

/** Connects from outside a cluster screen (the palette); a failure toasts as `useConnect` does. */
export async function connectCluster(id: string): Promise<void> {
  try {
    await connectAndAsk(id);
  } catch (error) {
    toast.error("Could not connect", failureMessage(error));
  }
}

/** Disconnects from outside a cluster screen (the palette); a failure toasts as `useConnect` does. */
export async function disconnectCluster(id: string): Promise<void> {
  try {
    await api.clusterDisconnect(id);
  } catch (error) {
    toast.error("Could not disconnect", failureMessage(error));
  }
}
