import { describe, expect, it } from "vitest";
import { FIT, fitText, textW } from "./text";

describe("text widths", () => {
  it("reads Manrope advance widths at weight 500 and 600", () => {
    expect(textW("", 12)).toBe(0);
    expect(textW("a", 1000)).toBeCloseTo(552);
    expect(textW("a", 1000, true)).toBeCloseTo(558);
    expect(textW("…", 1000)).toBeCloseTo(647);
    // A character outside the tables counts as 0.62 em.
    expect(textW("é", 1000)).toBeCloseTo(620);
    // A no-break space is a space.
    expect(textW(" ", 1000)).toBeCloseTo(189);
    expect(textW(" ", 1000)).toBeCloseTo(189);
  });

  it("keeps a name that fits and cuts one that does not with an ellipsis", () => {
    expect(fitText("payments", 200, 13, true)).toBe("payments");
    const long = "a".repeat(63);
    const cut = fitText(long, 120, 13, true);
    expect(cut.endsWith("…")).toBe(true);
    expect(cut.length).toBeLessThan(long.length);
    expect(textW(cut, 13, true)).toBeLessThanOrEqual(120 * FIT);
  });

  it("drops a space before the ellipsis", () => {
    const cut = fitText(
      "ingress nginx controller",
      textW("ingress ng", 12) / FIT,
      12,
    );
    expect(cut).toBe("ingress…");
  });
});
