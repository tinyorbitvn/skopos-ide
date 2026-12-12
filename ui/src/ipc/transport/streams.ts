import type { ChatEvent } from "../generated/ChatEvent";
import type { CloudRunEvent } from "../generated/CloudRunEvent";
import type { DrainEvent } from "../generated/DrainEvent";
import type { GraphEvent } from "../generated/GraphEvent";
import type { HelmReleasesEvent } from "../generated/HelmReleasesEvent";
import type { IpcError } from "../generated/IpcError";
import type { LogEvent } from "../generated/LogEvent";
import type { LogOptions } from "../generated/LogOptions";
import type { SessionEvent } from "../generated/SessionEvent";
import type { WatchEvent } from "../generated/WatchEvent";

/** A message for one of a stream's channels, by argument name. */
export interface StreamMessage {
  arg: string;
  message: unknown;
}

/** What the web transport does with one stream command when the socket goes. */
export interface StreamRule {
  /** The command that stops the stream, and the argument that carries its id. */
  stop: { command: string; idArg: "subscriptionId" | "sessionId" } | null;
  /** The arguments (without channels) to send again after a reconnect; null: it cannot resume. */
  replay(args: Record<string, unknown>): Record<string, unknown> | null;
  /** Told while the stream waits to be sent again. */
  paused: StreamMessage | null;
  /** Told once it was sent again. */
  resumed: StreamMessage | null;
  /** Ends the stream when it cannot come back; null when the caller is told nothing. */
  ended: ((error: IpcError) => StreamMessage) | null;
  /** Whether the stream sends nothing after this message. */
  isLast(arg: string, message: unknown): boolean;
}

function field(message: unknown, name: string): unknown {
  if (typeof message !== "object" || message === null) return undefined;
  return (message as Record<string, unknown>)[name];
}

function lastOn(...types: string[]): StreamRule["isLast"] {
  return (arg, message) =>
    arg === "onEvent" && types.includes(String(field(message, "type")));
}

const sameArgs = (args: Record<string, unknown>) => args;
const noReplay = () => null;

const WATCH: StreamRule = {
  stop: { command: "resources_unsubscribe", idArg: "subscriptionId" },
  replay: sameArgs,
  paused: {
    arg: "onEvent",
    message: {
      type: "status",
      status: "reconnecting",
      message: null,
    } satisfies WatchEvent,
  },
  resumed: null,
  // The same statuses the resources store gives a subscribe that failed.
  ended: (error) => ({
    arg: "onEvent",
    message: {
      type: "status",
      status: error.code === "Forbidden" ? "forbidden" : "notServed",
      message: error.message,
    } satisfies WatchEvent,
  }),
  isLast: (arg, message) =>
    arg === "onEvent" &&
    field(message, "type") === "status" &&
    (field(message, "status") === "notServed" ||
      field(message, "status") === "forbidden"),
};

/** The resource graph, the node topology and reachability: a snapshot, or a failure that ends it. */
function snapshotStream(unsubscribe: string): StreamRule {
  return {
    stop: { command: unsubscribe, idArg: "subscriptionId" },
    replay: sameArgs,
    paused: null,
    resumed: null,
    ended: (error) => ({
      arg: "onEvent",
      message: { type: "failure", message: error.message } satisfies GraphEvent,
    }),
    isLast: lastOn("failure"),
  };
}

const HELM_RELEASES: StreamRule = {
  stop: { command: "helm_releases_unsubscribe", idArg: "subscriptionId" },
  replay: sameArgs,
  paused: null,
  // No event comes at start; `changed` makes the page list the releases again.
  resumed: {
    arg: "onEvent",
    message: { type: "changed" } satisfies HelmReleasesEvent,
  },
  ended: (error) => ({
    arg: "onEvent",
    message: {
      type: error.code === "Forbidden" ? "forbidden" : "failed",
      message: error.message,
    } satisfies HelmReleasesEvent,
  }),
  isLast: lastOn("forbidden", "failed"),
};

const LOGS: StreamRule = {
  stop: { command: "logs_stop", idArg: "sessionId" },
  // A following log goes on from the end: no line twice, none from while the socket was down.
  replay: (args) => {
    const options = args.options as LogOptions | undefined;
    if (options?.follow !== true) return null;
    return {
      ...args,
      options: {
        ...options,
        tailLines: 0,
        sinceSeconds: null,
      } satisfies LogOptions,
    };
  },
  paused: null,
  resumed: null,
  ended: (error) => ({
    arg: "onEvent",
    message: { type: "failed", error } satisfies LogEvent,
  }),
  isLast: lastOn("ended", "failed"),
};

/** Shells, exec, attach, node shells, Helm actions and agent terminals: never resumed (spec 5.4). */
const TERMINAL: StreamRule = {
  stop: { command: "session_stop", idArg: "sessionId" },
  replay: noReplay,
  paused: null,
  resumed: null,
  ended: (error) => ({
    arg: "onEvent",
    message: { type: "failed", error, podEvents: [] } satisfies SessionEvent,
  }),
  isLast: lastOn("exited", "failed"),
};

const DRAIN: StreamRule = {
  stop: null,
  replay: noReplay,
  paused: null,
  resumed: null,
  ended: (error) => ({
    arg: "onEvent",
    message: {
      type: "finished",
      outcome: "failed",
      message: error.message,
    } satisfies DrainEvent,
  }),
  isLast: lastOn("finished"),
};

const CLOUD_RUN: StreamRule = {
  stop: null,
  replay: noReplay,
  paused: null,
  resumed: null,
  ended: (error) => ({
    arg: "onEvent",
    message: {
      type: "finished",
      ok: false,
      message: error.message,
    } satisfies CloudRunEvent,
  }),
  isLast: lastOn("finished"),
};

const CHAT: StreamRule = {
  stop: null,
  replay: noReplay,
  paused: null,
  resumed: null,
  ended: (error) => ({
    arg: "onEvent",
    message: { type: "closed", reason: error.message } satisfies ChatEvent,
  }),
  isLast: lastOn("closed"),
};

/** Saving a certificate user needs the desktop's save dialog; there is nothing to tell. */
const CERT_USER: StreamRule = {
  stop: null,
  replay: noReplay,
  paused: null,
  resumed: null,
  ended: null,
  isLast: lastOn("done", "failed", "cancelled"),
};

const UNKNOWN: StreamRule = {
  stop: null,
  replay: noReplay,
  paused: null,
  resumed: null,
  ended: null,
  isLast: () => false,
};

const RULES = new Map<string, StreamRule>([
  ["resources_subscribe", WATCH],
  ["resources_subscribe_object", WATCH],
  ["resources_subscribe_node_pods", WATCH],
  ["resource_graph_subscribe", snapshotStream("resource_graph_unsubscribe")],
  ["node_topology_subscribe", snapshotStream("node_topology_unsubscribe")],
  [
    "network_reachability_subscribe",
    snapshotStream("network_reachability_unsubscribe"),
  ],
  ["helm_releases_subscribe", HELM_RELEASES],
  ["logs_start", LOGS],
  ["terminal_start", TERMINAL],
  ["pod_exec_start", TERMINAL],
  ["pod_attach_start", TERMINAL],
  ["node_shell_start", TERMINAL],
  ["helm_install_start", TERMINAL],
  ["helm_upgrade_start", TERMINAL],
  ["helm_rollback_start", TERMINAL],
  ["helm_uninstall_start", TERMINAL],
  ["chat_terminal_attach", TERMINAL],
  ["node_drain_start", DRAIN],
  ["cloud_sign_in", CLOUD_RUN],
  ["cloud_install_plugin", CLOUD_RUN],
  ["cluster_cloud_sign_in", CLOUD_RUN],
  ["cert_user_create_start", CERT_USER],
  ["chat_start", CHAT],
]);

/** Every stream command of `api.ts`. */
export const STREAM_COMMANDS: readonly string[] = [...RULES.keys()];

export function ruleFor(command: string): StreamRule {
  return RULES.get(command) ?? UNKNOWN;
}
