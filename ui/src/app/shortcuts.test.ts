import { expect, test } from "vitest";
import {
  keysText,
  matchesShortcut,
  platformOf,
  SHORTCUT_GROUPS,
  SHORTCUTS,
  type ShortcutId,
  shortKeys,
} from "./shortcuts";

/** Spec C §7.2, the Keys column. */
const ELSEWHERE: Record<ShortcutId, string> = {
  palette: "Ctrl+Shift+P",
  shortcuts: "Ctrl+/",
  preferences: "Ctrl+,",
  toggleSidebar: "Ctrl+B",
  agent: "Ctrl+J",
  close: "Esc",
  back: "Alt+Left",
  forward: "Alt+Right",
  mouse: "Mouse 4 / Mouse 5",
  terminal: "Ctrl+`",
  "palette-move": "Up / Down",
  "palette-run": "Enter",
  "dock-move": "Ctrl+Shift+PageUp / Ctrl+Shift+PageDown",
  "terminal-copy": "Ctrl+Shift+C",
  "terminal-paste": "Ctrl+Shift+V",
  focus: "Tab / Shift+Tab",
  press: "Enter / Space",
  chartSample: "Left / Right",
  chartEnds: "Home / End",
  chartHide: "Esc",
  mapMove: "Arrow keys",
  mapZoom: "+ / -",
  mapFit: "0",
  mapOpen: "Enter",
  mapClear: "Esc",
  splitRight: "Ctrl+\\",
  closeTab: "Ctrl+W",
  cycleTabs: "Ctrl+Tab / Ctrl+Shift+Tab",
  focusPane: "Ctrl+1 / Ctrl+2 / Ctrl+3",
};

/** Spec C §7.2, the On macOS column ("same" written out). */
const MAC: Record<ShortcutId, string> = {
  palette: "⌘⇧P",
  shortcuts: "⌘/",
  preferences: "⌘,",
  toggleSidebar: "⌘B",
  agent: "⌘J",
  close: "Esc",
  back: "⌥← or ⌘[",
  forward: "⌥→ or ⌘]",
  mouse: "Mouse 4 / Mouse 5",
  terminal: "⌃`",
  "palette-move": "↑ / ↓",
  "palette-run": "Enter",
  "dock-move": "⌃⇧PageUp / ⌃⇧PageDown",
  "terminal-copy": "⌘C",
  "terminal-paste": "⌘V",
  focus: "Tab / ⇧Tab",
  press: "Enter / Space",
  chartSample: "← / →",
  chartEnds: "Home / End",
  chartHide: "Esc",
  mapMove: "Arrow keys",
  mapZoom: "+ / -",
  mapFit: "0",
  mapOpen: "Enter",
  mapClear: "Esc",
  splitRight: "⌘\\",
  closeTab: "⌘W",
  cycleTabs: "⌃Tab / ⌃⇧Tab",
  focusPane: "⌘1 / ⌘2 / ⌘3",
};

function key(init: KeyboardEventInit): KeyboardEvent {
  return new KeyboardEvent("keydown", init);
}

test("the table holds the spec's rows in order", () => {
  expect(SHORTCUT_GROUPS).toEqual([
    "General",
    "Navigation",
    "Command palette",
    "Dock and terminal",
    "Dialogs and lists",
    "Charts",
    "Resource map",
    "Tabs and windows",
  ]);
  expect(SHORTCUTS.map((row) => [row.group, row.id, row.action])).toEqual([
    ["General", "palette", "Command palette"],
    ["General", "shortcuts", "Keyboard shortcuts"],
    ["General", "preferences", "Preferences"],
    ["General", "toggleSidebar", "Collapse or expand the sidebar"],
    ["General", "agent", "Agent"],
    ["General", "close", "Close the palette, dialog or menu"],
    ["Navigation", "back", "Back"],
    ["Navigation", "forward", "Forward"],
    ["Navigation", "mouse", "Back and forward with the mouse"],
    ["Navigation", "terminal", "Terminal for this cluster"],
    ["Command palette", "palette-move", "Previous or next result"],
    ["Command palette", "palette-run", "Run the selected result"],
    ["Dock and terminal", "dock-move", "Move a dock tab"],
    ["Dock and terminal", "terminal-copy", "Copy in a terminal"],
    ["Dock and terminal", "terminal-paste", "Paste in a terminal"],
    ["Dialogs and lists", "focus", "Move between controls"],
    ["Dialogs and lists", "press", "Press the focused button"],
    ["Charts", "chartSample", "Previous or next sample"],
    ["Charts", "chartEnds", "First or last sample"],
    ["Charts", "chartHide", "Hide the readout"],
    ["Resource map", "mapMove", "Move to the nearest resource"],
    ["Resource map", "mapZoom", "Zoom in or out"],
    ["Resource map", "mapFit", "Fit to view"],
    ["Resource map", "mapOpen", "Open the selected resource in a new tab"],
    ["Resource map", "mapClear", "Clear the selection"],
    [
      "Tabs and windows",
      "splitRight",
      "Copy the tab into a new pane on the right",
    ],
    ["Tabs and windows", "closeTab", "Close the tab"],
    ["Tabs and windows", "cycleTabs", "Next or previous tab of the pane"],
    ["Tabs and windows", "focusPane", "Focus the first, second or third pane"],
  ]);
});

test("every row reads as the spec writes it on Windows and Linux", () => {
  const read = Object.fromEntries(
    SHORTCUTS.map((row) => [row.id, keysText(row.id, false)]),
  );
  expect(read).toEqual(ELSEWHERE);
});

test("every row reads as the spec writes it on macOS", () => {
  const read = Object.fromEntries(
    SHORTCUTS.map((row) => [row.id, keysText(row.id, true)]),
  );
  expect(read).toEqual(MAC);
});

test("short labels use the first chord", () => {
  expect([
    shortKeys("back", false),
    shortKeys("back", true),
    shortKeys("palette", true),
    shortKeys("terminal", true),
  ]).toEqual(["Alt+Left", "⌥←", "⌘⇧P", "⌃`"]);
});

test("the platform comes from the user agent", () => {
  expect([
    platformOf(
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15",
    ),
    platformOf("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36"),
    platformOf("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15"),
  ]).toEqual(["macos", "windows", "linux"]);
});

test("Mod is Ctrl off macOS and Cmd on macOS", () => {
  const ctrl = key({ key: "P", code: "KeyP", ctrlKey: true, shiftKey: true });
  const cmd = key({ key: "p", code: "KeyP", metaKey: true, shiftKey: true });
  expect([
    matchesShortcut("palette", ctrl, false),
    matchesShortcut("palette", cmd, false),
    matchesShortcut("palette", ctrl, true),
    matchesShortcut("palette", cmd, true),
  ]).toEqual([true, false, false, true]);
});

test("modifiers must match exactly", () => {
  expect([
    matchesShortcut(
      "palette",
      key({ key: "P", code: "KeyP", ctrlKey: true }),
      false,
    ),
    matchesShortcut(
      "palette",
      key({
        key: "P",
        code: "KeyP",
        ctrlKey: true,
        shiftKey: true,
        altKey: true,
      }),
      false,
    ),
    matchesShortcut(
      "preferences",
      key({ key: ",", code: "Comma", ctrlKey: true, metaKey: true }),
      false,
    ),
    matchesShortcut(
      "terminal",
      key({ key: "`", code: "Backquote", ctrlKey: true, shiftKey: true }),
      false,
    ),
  ]).toEqual([false, false, false, false]);
});

test("Shift is ignored for / and ,", () => {
  expect([
    matchesShortcut(
      "shortcuts",
      key({ key: "/", code: "Digit7", ctrlKey: true, shiftKey: true }),
      false,
    ),
    matchesShortcut(
      "preferences",
      key({ key: ",", code: "Comma", ctrlKey: true, shiftKey: true }),
      false,
    ),
  ]).toEqual([true, true]);
});

test("letters match the physical key, and the key name only without a code", () => {
  const press = (init: KeyboardEventInit) =>
    matchesShortcut(
      "palette",
      key({ ctrlKey: true, shiftKey: true, ...init }),
      false,
    );
  expect([
    press({ key: "З", code: "KeyP" }),
    press({ key: "P", code: "KeyR" }),
    press({ key: "P", code: "" }),
    press({ key: "p", code: "Unidentified" }),
  ]).toEqual([true, false, true, true]);
});

test("the terminal key is Ctrl+` on every platform", () => {
  const event = key({ key: "`", code: "Backquote", ctrlKey: true });
  expect([
    matchesShortcut("terminal", event, false),
    matchesShortcut("terminal", event, true),
  ]).toEqual([true, true]);
});

test("Cmd+[ and Cmd+] are back and forward on macOS only", () => {
  const back = key({ key: "[", metaKey: true });
  expect([
    matchesShortcut("back", key({ key: "ArrowLeft", altKey: true }), false),
    matchesShortcut("back", back, false),
    matchesShortcut("back", back, true),
    matchesShortcut("forward", key({ key: "]", metaKey: true }), true),
  ]).toEqual([true, false, true, true]);
});

test("the chart keys are the arrows, Home, End and Escape, without modifiers", () => {
  expect([
    matchesShortcut("chartSample", key({ key: "ArrowLeft" }), false),
    matchesShortcut("chartSample", key({ key: "ArrowRight" }), true),
    matchesShortcut("chartEnds", key({ key: "Home" }), false),
    matchesShortcut("chartEnds", key({ key: "End" }), true),
    matchesShortcut("chartHide", key({ key: "Escape" }), false),
    matchesShortcut("chartSample", key({ key: "ArrowUp" }), false),
    matchesShortcut(
      "chartSample",
      key({ key: "ArrowLeft", altKey: true }),
      false,
    ),
  ]).toEqual([true, true, true, true, true, false, false]);
});

test("the tab keys (spec P16): Ctrl+Tab on every platform, Mod for the others", () => {
  const tab = (init: KeyboardEventInit) =>
    key({ key: "Tab", code: "Tab", ...init });
  expect([
    matchesShortcut("cycleTabs", tab({ ctrlKey: true }), false),
    matchesShortcut("cycleTabs", tab({ ctrlKey: true }), true),
    matchesShortcut("cycleTabs", tab({ ctrlKey: true, shiftKey: true }), true),
    matchesShortcut("cycleTabs", tab({ metaKey: true }), true),
    matchesShortcut("cycleTabs", tab({}), false),
  ]).toEqual([true, true, true, false, false]);
  const w = { key: "w", code: "KeyW" };
  expect([
    matchesShortcut("closeTab", key({ ...w, ctrlKey: true }), false),
    matchesShortcut("closeTab", key({ ...w, metaKey: true }), true),
    matchesShortcut("closeTab", key({ ...w, ctrlKey: true }), true),
  ]).toEqual([true, true, false]);
  expect(
    matchesShortcut(
      "splitRight",
      key({ key: "\\", code: "Backslash", ctrlKey: true }),
      false,
    ),
  ).toBe(true);
});

test("pane digits match the key, or the digit key on layouts that shift it", () => {
  const digit = (init: KeyboardEventInit) =>
    matchesShortcut("focusPane", key({ ctrlKey: true, ...init }), false);
  expect([
    digit({ key: "2", code: "Digit2" }),
    digit({ key: "é", code: "Digit2" }),
    digit({ key: "4", code: "Digit4" }),
    digit({ key: "1", code: "Digit1", shiftKey: true }),
  ]).toEqual([true, true, false, false]);
});
