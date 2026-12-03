import { describe, expect, it } from "vitest";
import { FIT, fitText, textW, wrapText } from "./text";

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

describe("wrapText", () => {
  const room = 72;
  const fits = (line: string) => textW(line, 12) <= room * FIT;

  it("keeps a short name on one line", () => {
    expect(wrapText("web", room, 12, false, 3)).toEqual(["web"]);
  });

  it("breaks after a hyphen, a dot or a space, never inside a part that fits", () => {
    const lines = wrapText("ingress-nginx-controller", room, 12, false, 3);
    expect(lines.join("")).toBe("ingress-nginx-controller");
    expect(lines.length).toBeGreaterThan(1);
    for (const l of lines) expect(fits(l)).toBe(true);
    expect(lines[0].endsWith("-")).toBe(true);
    expect(wrapText("a.example.com", 80, 12, false, 3)).toEqual([
      "a.example.",
      "com",
    ]);
    expect(wrapText("web data store", 60, 12, false, 3)).toEqual([
      "web data",
      "store",
    ]);
  });

  it("cuts a part longer than a line by characters", () => {
    const lines = wrapText("x".repeat(20), room, 12, false, 3);
    expect(lines.join("")).toBe("x".repeat(20));
    for (const l of lines) expect(fits(l)).toBe(true);
  });

  it("ends the last line in … when the name needs more lines than it may take", () => {
    const long = `ns-${"x".repeat(60)}`;
    const lines = wrapText(long, room, 12, false, 3);
    expect(lines).toHaveLength(3);
    expect(lines[2].endsWith("…")).toBe(true);
    for (const l of lines) expect(fits(l)).toBe(true);
  });
});
