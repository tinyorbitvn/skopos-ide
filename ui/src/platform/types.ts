export interface PickOptions {
  /** A folder instead of a file. */
  directory: boolean;
}

/** What the app needs from the place it runs in, apart from the backend. */
export interface Platform {
  readonly kind: "tauri" | "web";
  /** Starts the page: the desktop draws at once; the web edition checks the session first. */
  start(render: () => void): void;
  appVersion(): Promise<string>;
  copyText(text: string): Promise<void>;
  readClipboardText(): Promise<string>;
  /** Whether a system file and folder picker exists; without one the callers hide their button. */
  canPickPaths(): boolean;
  /** The picked path, or null when the person cancelled. */
  pickPath(options: PickOptions): Promise<string | null>;
}
