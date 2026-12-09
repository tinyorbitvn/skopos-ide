import { fireEvent, render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { Stepper } from "./Stepper";

const STEPS = ["Cloud", "Profile", "Sign in", "Clusters", "Review"];

test("done steps go back, the current one is marked and later ones do nothing", () => {
  const onSelect = vi.fn();
  render(
    <Stepper
      label="Steps"
      steps={STEPS}
      current={2}
      onSelect={onSelect}
      testId="s"
    />,
  );
  expect(screen.getByTestId("s-1").tagName).toBe("BUTTON");
  expect(screen.getByTestId("s-2").tagName).toBe("BUTTON");
  const current = screen.getByTestId("s-3");
  expect(current.tagName).toBe("SPAN");
  expect(current.getAttribute("aria-current")).toBe("step");
  expect(current.closest("li")?.dataset.state).toBe("current");
  const later = screen.getByTestId("s-4");
  expect(later.getAttribute("aria-current")).toBeNull();
  expect(later.closest("li")?.dataset.state).toBe("upcoming");
  fireEvent.click(screen.getByTestId("s-2"));
  expect(onSelect).toHaveBeenCalledWith(1);
  fireEvent.click(later);
  expect(onSelect).toHaveBeenCalledTimes(1);
});

test("a failed current step keeps aria-current and shows as failed", () => {
  render(
    <Stepper
      label="Steps"
      steps={STEPS}
      current={2}
      failed
      onSelect={() => undefined}
      testId="s"
    />,
  );
  const step = screen.getByTestId("s-3");
  expect(step.getAttribute("aria-current")).toBe("step");
  expect(step.closest("li")?.dataset.state).toBe("failed");
  expect(screen.getByRole("list", { name: "Steps" })).toBeTruthy();
});
