import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { toast } from "../../design/Toast";
import type { GraphNamespace } from "../../ipc/generated/GraphNamespace";
import { ns } from "../../test/graph";
import { flush, mockBackend } from "../../test/ipc";
import { nextLists, useNamespaceRoles, withRole } from "./namespaceRoles";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("namespace roles", () => {
  it("moves a name between the lists, or out of both", () => {
    expect(
      nextLists({ platform: ["a"], application: ["shop"] }, "shop", "platform"),
    ).toEqual({
      platform: ["a", "shop"],
      application: [],
    });
    expect(
      nextLists({ platform: ["shop"], application: [] }, "shop", "application"),
    ).toEqual({
      platform: [],
      application: ["shop"],
    });
    expect(
      nextLists(
        { platform: ["shop"], application: ["shop"] },
        "shop",
        "default",
      ),
    ).toEqual({
      platform: [],
      application: [],
    });
  });

  it("draws a saved role until a snapshot has it", () => {
    const records: GraphNamespace[] = [
      ns("shop", 3),
      { ...ns("monitoring", 2), role: "platform", platformBy: "builtIn" },
    ];
    expect(withRole(records, new Map([["shop", "platform"]]))[0]).toMatchObject(
      {
        role: "platform",
        platformBy: "setting",
      },
    );
    expect(
      withRole(records, new Map([["monitoring", "application"]]))[1],
    ).toMatchObject({
      role: "application",
      platformBy: null,
    });
    expect(withRole(records, new Map())).toBe(records);
  });

  it("saves the lists with the rest of the settings and draws the new role at once", async () => {
    let saved: unknown = null;
    mockBackend({
      cluster_settings_get: () => ({
        defaultNamespace: "shop",
        platformNamespaces: [],
        applicationNamespaces: ["shop"],
      }),
      cluster_settings_set: (a: { settings: unknown }) => {
        saved = a.settings;
        return null;
      },
    });
    const records: GraphNamespace[] = [ns("shop", 3)];
    const { result, rerender } = renderHook(
      ({ r }) => useNamespaceRoles("c1", r),
      {
        initialProps: { r: records },
      },
    );
    await act(flush);
    expect(result.current.menu.lists).toEqual({
      platform: [],
      application: ["shop"],
    });
    await act(() => result.current.menu.act("shop", "platform"));
    expect(saved).toEqual({
      defaultNamespace: "shop",
      platformNamespaces: ["shop"],
      applicationNamespaces: [],
    });
    expect(result.current.menu.lists).toEqual({
      platform: ["shop"],
      application: [],
    });
    expect(result.current.namespaces[0]).toMatchObject({
      role: "platform",
      platformBy: "setting",
    });
    // The next snapshot has the role: nothing waits any more.
    const next: GraphNamespace[] = [
      { ...ns("shop", 3), role: "platform", platformBy: "setting" },
    ];
    rerender({ r: next });
    expect(result.current.namespaces).toBe(next);
  });

  it("a failed save shows the error and keeps the lists", async () => {
    const error = vi.spyOn(toast, "error");
    mockBackend({
      cluster_settings_get: () => ({
        platformNamespaces: [],
        applicationNamespaces: [],
      }),
      cluster_settings_set: () => {
        throw new Error("clusters.json is read-only");
      },
    });
    const records: GraphNamespace[] = [ns("shop", 3)];
    const { result } = renderHook(() => useNamespaceRoles("c1", records));
    await act(flush);
    await act(() => result.current.menu.act("shop", "platform"));
    expect(error).toHaveBeenCalledWith(
      "Could not change how the map draws shop",
      "clusters.json is read-only",
    );
    expect(result.current.menu.lists).toEqual({
      platform: [],
      application: [],
    });
    expect(result.current.namespaces).toBe(records);
  });
});
