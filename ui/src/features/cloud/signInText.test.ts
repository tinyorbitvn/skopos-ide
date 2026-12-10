import { expect, test } from "vitest";
import { signedInText, statusText } from "./signInText";

test("the expiry reads as a time, and a missing or bad one is left out", () => {
  expect(signedInText("2099-01-01T14:32:00Z")).toMatch(/^Signed in until \S/);
  expect(signedInText(null)).toBe("Signed in");
  expect(signedInText("soon")).toBe("Signed in");
});

test("the status names the Azure account when the CLI gives one", () => {
  expect(
    statusText({ signedIn: true, expiresAt: null, account: "dev@example.com" }),
  ).toBe("Signed in as dev@example.com");
  expect(statusText({ signedIn: true, expiresAt: null, account: null })).toBe(
    "Signed in",
  );
  expect(statusText({ signedIn: false, expiresAt: null, account: null })).toBe(
    "Not signed in",
  );
});
