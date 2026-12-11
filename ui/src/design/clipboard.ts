import { platform } from "../platform";

/** Puts text on the system clipboard. */
export function copyText(text: string): Promise<void> {
  return platform.copyText(text);
}

/** The clipboard's text. Only a terminal's paste key reads it. */
export function readClipboardText(): Promise<string> {
  return platform.readClipboardText();
}
