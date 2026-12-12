import { afterEach, expect, test, vi } from "vitest";
import { pageTabId, TAB_ID_PATTERN } from "./tabId";

afterEach(() => {
  vi.restoreAllMocks();
});

test("a second call gives the same id", () => {
  expect(pageTabId()).toBe(pageTabId());
});

test("the id matches the contract's pattern", () => {
  expect(pageTabId()).toMatch(TAB_ID_PATTERN);
  expect(TAB_ID_PATTERN.test("6f1c2a9e-4b7d-4c1e-9a3f-0d2b8e5c7a11")).toBe(
    true,
  );
  for (const bad of ["bad id!", "short", "a".repeat(65), ""]) {
    expect(TAB_ID_PATTERN.test(bad)).toBe(false);
  }
});

test("a fresh page load makes a new id and stores nothing", async () => {
  const first = pageTabId();
  const stored = vi.spyOn(Storage.prototype, "setItem");
  vi.resetModules();
  const fresh = await import("./tabId");

  const second = fresh.pageTabId();
  expect(second).not.toBe(first);
  expect(second).toMatch(TAB_ID_PATTERN);
  expect(fresh.pageTabId()).toBe(second);
  expect(stored).not.toHaveBeenCalled();
});
