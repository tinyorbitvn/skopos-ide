import { fireEvent, render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { TerminalEnvSection } from "./TerminalEnvSection";
import type { EnvRow } from "./terminalEnvForm";

function show(rows: EnvRow[], saved: string[] = []) {
  const onChange = vi.fn();
  render(
    <TerminalEnvSection
      rows={rows}
      onChange={onChange}
      typed={{}}
      onTyped={() => {}}
      saved={saved}
      errors={{}}
    />,
  );
  return onChange;
}

test("starts empty", () => {
  show([]);
  expect(screen.getByTestId("settings-env-empty").textContent).toBe(
    "No variables",
  );
});

test("Add variable appends a blank row", () => {
  const onChange = show([]);
  fireEvent.click(screen.getByTestId("settings-env-add"));
  expect(onChange).toHaveBeenCalledWith([
    expect.objectContaining({ name: "", value: "", secret: false }),
  ]);
});

test("a saved secret shows a password field marked Saved", () => {
  show([{ key: "a", name: "TOKEN", value: "", secret: true }], ["TOKEN"]);
  const value = screen.getByTestId("settings-env-0-value") as HTMLInputElement;
  expect(value.type).toBe("password");
  expect(value.placeholder).toBe("Saved");
});

test("Remove drops the row", () => {
  const onChange = show([{ key: "a", name: "TOKEN", value: "", secret: true }]);
  fireEvent.click(screen.getByRole("button", { name: "Remove TOKEN" }));
  expect(onChange).toHaveBeenCalledWith([]);
});
