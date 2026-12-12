import { expect, test } from "vitest";
import apiSource from "../api.ts?raw";
import { ruleFor, STREAM_COMMANDS } from "./streams";
import { CONNECTION_LOST, SESSION_ENDED } from "./wire";

const TERMINALS = [
  "terminal_start",
  "pod_exec_start",
  "pod_attach_start",
  "node_shell_start",
  "helm_install_start",
  "helm_upgrade_start",
  "helm_rollback_start",
  "helm_uninstall_start",
  "chat_terminal_attach",
];

/** The commands `api.ts` calls with a channel argument. */
function channelCommands(source: string): Set<string> {
  const found = new Set<string>();
  for (const chunk of source.split("call<").slice(1)) {
    const command = /"([a-z][a-z0-9_]*)"/.exec(chunk)?.[1];
    if (command !== undefined && chunk.includes("transport.channel")) {
      found.add(command);
    }
  }
  return found;
}

test("every command api.ts starts with a channel has a rule, and no rule names another command", () => {
  const commands = channelCommands(apiSource);
  expect(commands.size).toBe(23);
  expect(new Set(STREAM_COMMANDS)).toEqual(commands);
});

test.each([
  "resources_subscribe",
  "resources_subscribe_object",
  "resources_subscribe_node_pods",
])(
  "%s pauses as reconnecting, comes back with the same arguments, and ends as forbidden or not served",
  (command) => {
    const rule = ruleFor(command);
    const args = { clusterId: "c1", resource: { plural: "pods" } };
    expect(rule.stop).toEqual({
      command: "resources_unsubscribe",
      idArg: "subscriptionId",
    });
    expect(rule.replay(args)).toEqual(args);
    expect(rule.paused).toEqual({
      arg: "onEvent",
      message: { type: "status", status: "reconnecting", message: null },
    });
    expect(rule.resumed).toBeNull();
    expect(
      rule.ended?.({ code: "Forbidden", message: "no", details: null }),
    ).toEqual({
      arg: "onEvent",
      message: { type: "status", status: "forbidden", message: "no" },
    });
    expect(rule.ended?.(CONNECTION_LOST)).toEqual({
      arg: "onEvent",
      message: {
        type: "status",
        status: "notServed",
        message: "Connection lost",
      },
    });
    const status = (value: string) => ({
      type: "status",
      status: value,
      message: null,
    });
    expect(rule.isLast("onEvent", status("notServed"))).toBe(true);
    expect(rule.isLast("onEvent", status("forbidden"))).toBe(true);
    expect(rule.isLast("onEvent", status("live"))).toBe(false);
    expect(rule.isLast("onEvent", { type: "snapshot", items: [] })).toBe(false);
  },
);

test("a following log comes back from the end, so no line shows twice; a log that does not follow is not sent again", () => {
  const rule = ruleFor("logs_start");
  const args = {
    clusterId: "c1",
    target: { pod: "web-0" },
    options: {
      follow: true,
      previous: false,
      tailLines: 500,
      sinceSeconds: 60,
    },
  };
  expect(rule.replay(args)).toEqual({
    ...args,
    options: {
      follow: true,
      previous: false,
      tailLines: 0,
      sinceSeconds: null,
    },
  });
  expect(
    rule.replay({ ...args, options: { ...args.options, follow: false } }),
  ).toBeNull();
  expect(rule.stop).toEqual({ command: "logs_stop", idArg: "sessionId" });
  expect(rule.paused).toBeNull();
  expect(rule.ended?.(CONNECTION_LOST)).toEqual({
    arg: "onEvent",
    message: { type: "failed", error: CONNECTION_LOST },
  });
  expect(rule.isLast("onEvent", { type: "ended", reason: "eof" })).toBe(true);
  expect(rule.isLast("onEvent", { type: "lines", lines: [], bytes: 0 })).toBe(
    false,
  );
});

test.each(TERMINALS)(
  "%s is never sent again and ends as failed with the error",
  (command) => {
    const rule = ruleFor(command);
    expect(rule.replay({ clusterId: "c1" })).toBeNull();
    expect(rule.stop).toEqual({ command: "session_stop", idArg: "sessionId" });
    expect(rule.ended?.(CONNECTION_LOST)).toEqual({
      arg: "onEvent",
      message: { type: "failed", error: CONNECTION_LOST, podEvents: [] },
    });
    expect(rule.isLast("onEvent", { type: "exited", code: 0 })).toBe(true);
    expect(rule.isLast("onEvent", { type: "started", tty: true })).toBe(false);
    expect(rule.isLast("onData", new ArrayBuffer(1))).toBe(false);
  },
);

test.each([
  ["resource_graph_subscribe", "resource_graph_unsubscribe"],
  ["node_topology_subscribe", "node_topology_unsubscribe"],
  ["network_reachability_subscribe", "network_reachability_unsubscribe"],
])(
  "%s comes back with the same arguments and ends with a failure message",
  (command, unsubscribe) => {
    const rule = ruleFor(command);
    expect(rule.stop).toEqual({
      command: unsubscribe,
      idArg: "subscriptionId",
    });
    expect(rule.replay({ clusterId: "c1" })).toEqual({ clusterId: "c1" });
    expect(rule.paused).toBeNull();
    expect(rule.ended?.(SESSION_ENDED)).toEqual({
      arg: "onEvent",
      message: { type: "failure", message: "Session ended" },
    });
    expect(rule.isLast("onEvent", { type: "failure", message: "x" })).toBe(
      true,
    );
  },
);

test("Helm releases come back and list again, and end as forbidden or failed", () => {
  const rule = ruleFor("helm_releases_subscribe");
  expect(rule.stop).toEqual({
    command: "helm_releases_unsubscribe",
    idArg: "subscriptionId",
  });
  expect(rule.replay({ clusterId: "c1" })).toEqual({ clusterId: "c1" });
  expect(rule.resumed).toEqual({
    arg: "onEvent",
    message: { type: "changed" },
  });
  expect(
    rule.ended?.({ code: "Forbidden", message: "no", details: null }),
  ).toEqual({ arg: "onEvent", message: { type: "forbidden", message: "no" } });
  expect(rule.ended?.(CONNECTION_LOST)).toEqual({
    arg: "onEvent",
    message: { type: "failed", message: "Connection lost" },
  });
  expect(rule.isLast("onEvent", { type: "changed" })).toBe(false);
});

test("drains, cloud runs and chats end with their own last message; certificate users end silently", () => {
  expect(ruleFor("node_drain_start").ended?.(CONNECTION_LOST)).toEqual({
    arg: "onEvent",
    message: {
      type: "finished",
      outcome: "failed",
      message: "Connection lost",
    },
  });
  for (const command of [
    "cloud_sign_in",
    "cloud_install_plugin",
    "cluster_cloud_sign_in",
  ]) {
    expect(ruleFor(command).ended?.(CONNECTION_LOST)).toEqual({
      arg: "onEvent",
      message: { type: "finished", ok: false, message: "Connection lost" },
    });
  }
  expect(ruleFor("chat_start").ended?.(CONNECTION_LOST)).toEqual({
    arg: "onEvent",
    message: { type: "closed", reason: "Connection lost" },
  });
  const certUser = ruleFor("cert_user_create_start");
  expect(certUser.ended).toBeNull();
  expect(certUser.isLast("onEvent", { type: "cancelled" })).toBe(true);
  for (const command of [
    "node_drain_start",
    "cloud_sign_in",
    "chat_start",
    "cert_user_create_start",
  ]) {
    expect(ruleFor(command).replay({})).toBeNull();
    expect(ruleFor(command).stop).toBeNull();
  }
});

test("a command without a rule is never sent again and never ends early", () => {
  const rule = ruleFor("nope");
  expect(rule.replay({})).toBeNull();
  expect(rule.stop).toBeNull();
  expect(rule.ended).toBeNull();
  expect(rule.isLast("onEvent", { type: "failed" })).toBe(false);
});
