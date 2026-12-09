import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, test, vi } from "vitest";
import {
  resetCloudWizardForTest,
  useCloudWizard,
} from "../../stores/cloudWizard";
import { mockBackend } from "../../test/ipc";
import { AddClusterDialog } from "./AddClusterDialog";

beforeEach(() => resetCloudWizardForTest());

test("From a cloud account closes the dialog and opens the wizard", () => {
  mockBackend({});
  const onClose = vi.fn();
  render(<AddClusterDialog open onClose={onClose} />);
  expect(screen.getByTestId("catalog-add-yaml")).toBeTruthy();
  fireEvent.click(screen.getByTestId("catalog-add-source-cloud"));
  expect(onClose).toHaveBeenCalled();
  expect(useCloudWizard.getState().open).toBe(true);
});
