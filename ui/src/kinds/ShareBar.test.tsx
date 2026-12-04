import { render, screen } from "@testing-library/react";
import { expect, test } from "vitest";
import { ShareBar, usageLevel } from "./ShareBar";

test("levels follow the usage donut's thresholds", () => {
  expect(usageLevel(79)).toBe("ok");
  expect(usageLevel(80)).toBe("warn");
  expect(usageLevel(94)).toBe("warn");
  expect(usageLevel(95)).toBe("critical");
});

test("a neutral bar past 100% stops at full and keeps its percent", () => {
  render(
    <ShareBar
      percent={140}
      label="CPU used"
      title="420m used · request 300m"
      tone="neutral"
      testId="usage-cpu"
    />,
  );
  const meter = screen.getByRole("meter", { name: "CPU used" });
  expect(meter.getAttribute("data-level")).toBe("neutral");
  expect(meter.getAttribute("aria-valuenow")).toBe("100");
  expect((meter.firstElementChild as HTMLElement).style.width).toBe("100%");
  const cell = screen.getByTestId("usage-cpu");
  expect(cell.textContent).toBe("140%");
  expect(cell.getAttribute("title")).toBe("420m used · request 300m");
});

test("a bar takes the level of its percent, with a suffix after it", () => {
  render(<ShareBar percent={88} label="GPU used" title="t" suffix=" · 1" />);
  const meter = screen.getByRole("meter", { name: "GPU used" });
  expect(meter.getAttribute("data-level")).toBe("warn");
  expect(meter.getAttribute("aria-valuenow")).toBe("88");
  expect(meter.parentElement?.textContent).toBe("88% · 1");
});
