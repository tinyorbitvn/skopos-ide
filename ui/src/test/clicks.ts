import { createEvent, fireEvent } from "@testing-library/react";

/**
 * One click of the pointer at `x`, `y`, `at` milliseconds into the test's own clock, so a
 * slow run never pulls a double-click apart. Like a real one it counts from 1, where
 * `fireEvent.click` alone counts 0.
 */
export function clickAt(
  element: Element,
  { x = 100, y = 100, at = 1000 }: { x?: number; y?: number; at?: number } = {},
): void {
  const event = createEvent.click(element, {
    button: 0,
    clientX: x,
    clientY: y,
    detail: 1,
  });
  Object.defineProperty(event, "timeStamp", { value: at });
  fireEvent(element, event);
}

/**
 * Two quick clicks at one point. `second` is what lies there by the second one, when
 * the first one moved the drawing.
 */
export function doubleClickAt(element: Element, second?: () => Element): void {
  clickAt(element, { at: 1000 });
  clickAt(second ? second() : element, { at: 1200 });
}
