import { describe, expect, it } from "vitest";
import type { ManagedVersion } from "../../ipc/generated/ManagedVersion";
import {
  choiceFrom,
  choiceValue,
  clusterMinorOf,
  defaultLabel,
  matchesCluster,
  optionLabel,
  rangeOf,
  supportHint,
} from "./toolChoice";

const v = (over: Partial<ManagedVersion>): ManagedVersion => ({
  tool: "kubectl",
  version: "v1.29.15",
  main: false,
  installed: false,
  downloading: false,
  kubeMin: 28,
  kubeMax: 30,
  ...over,
});

describe("toolChoice", () => {
  it("round-trips a choice through the select value", () => {
    expect(choiceValue({ kind: "default" })).toBe("default");
    expect(choiceValue({ kind: "managed", version: "v1.29.15" })).toBe(
      "managed:v1.29.15",
    );
    expect(choiceValue({ kind: "path", path: "/x" })).toBe("path");
    expect(choiceFrom("managed:v1.29.15", "")).toEqual({
      kind: "managed",
      version: "v1.29.15",
    });
    expect(choiceFrom("path", "/opt/kubectl")).toEqual({
      kind: "path",
      path: "/opt/kubectl",
    });
    expect(choiceFrom("default", "/x")).toEqual({ kind: "default" });
  });

  it("reads vendor cluster versions", () => {
    expect(clusterMinorOf("v1.29.4-eks-1234abc")).toBe(29);
    expect(clusterMinorOf("v1.30.2+k3s1")).toBe(30);
    expect(clusterMinorOf(null)).toBeNull();
    expect(clusterMinorOf("v2.0.0")).toBeNull();
  });

  it("marks the kubectl of the cluster's minor and every helm whose range holds it", () => {
    expect(matchesCluster(v({}), 29)).toBe(true);
    expect(matchesCluster(v({}), 30)).toBe(false);
    const helm = v({
      tool: "helm",
      version: "v3.18.6",
      kubeMin: 30,
      kubeMax: 33,
    });
    expect(matchesCluster(helm, 31)).toBe(true);
    expect(matchesCluster(helm, 34)).toBe(false);
    expect(optionLabel(v({}), 29)).toBe(
      "v1.29.15 · managed · matches the cluster",
    );
    expect(optionLabel(v({}), 31)).toBe("v1.29.15 · managed");
  });

  it("hints only when the version does not support the cluster", () => {
    const helm = [
      v({
        tool: "helm",
        version: "v4.3.1",
        main: true,
        kubeMin: 34,
        kubeMax: 37,
      }),
    ];
    expect(rangeOf("kubectl", "v1.37.2", [])).toEqual({ min: 36, max: 38 });
    expect(rangeOf("helm", "v4.3.1", helm)).toEqual({ min: 34, max: 37 });
    expect(rangeOf("helm", "v3.19.0", helm)).toBeNull();
    expect(
      supportHint("kubectl", "v1.37.2", { min: 36, max: 38 }, "v1.29.4"),
    ).toBe(
      "kubectl v1.37.2 supports clusters v1.36 to v1.38. This cluster runs v1.29.4.",
    );
    expect(
      supportHint("kubectl", "v1.37.2", { min: 36, max: 38 }, "v1.37.1"),
    ).toBeNull();
    expect(
      supportHint("kubectl", "v1.37.2", { min: 36, max: 38 }, null),
    ).toBeNull();
  });

  it("labels the app default by what the lookup found", () => {
    expect(
      defaultLabel({
        source: "managed",
        path: "/m",
        version: "v1.37.2",
        problem: null,
      }),
    ).toBe("App default · v1.37.2 · managed");
    expect(
      defaultLabel({
        source: "path",
        path: "/usr/bin/kubectl",
        version: "v1.33.1",
        problem: null,
      }),
    ).toBe("App default · v1.33.1 · from PATH");
    expect(
      defaultLabel({
        source: "preferences",
        path: "/p",
        version: "v1.30.0",
        problem: null,
      }),
    ).toBe("App default · v1.30.0 · from Preferences");
    expect(
      defaultLabel({
        source: "missing",
        path: null,
        version: null,
        problem: null,
      }),
    ).toBe("App default · not found");
    expect(defaultLabel(undefined)).toBe("App default");
  });
});
