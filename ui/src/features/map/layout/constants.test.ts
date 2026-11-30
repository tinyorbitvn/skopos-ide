import { describe, expect, it } from "vitest";
import { LEAVES, levelOf } from "./constants";

describe("levels", () => {
  it("ranks the new kinds around the ones they link", () => {
    expect(levelOf("IngressClass")).toBe(levelOf("GatewayClass"));
    expect(levelOf("HorizontalPodAutoscaler")).toBe(levelOf("Deployment") - 1);
    expect(levelOf("PersistentVolume")).toBe(
      levelOf("PersistentVolumeClaim") + 1,
    );
    expect(levelOf("StorageClass")).toBe(levelOf("PersistentVolume") + 1);
    expect(levelOf("RoleBinding")).toBe(levelOf("StorageClass") + 1);
    expect(LEAVES.has("StorageClass") && LEAVES.has("IngressClass")).toBe(true);
  });
});
