import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { CloudRunEvent } from "../../ipc/generated/CloudRunEvent";
import type { SignInPrompt } from "../../ipc/generated/SignInPrompt";

/** How many of the run's last lines are shown. */
const LINES_SHOWN = 12;

export interface CloudRunView {
  running: boolean;
  lines: string[];
  prompt: SignInPrompt | null;
  /** How the last run ended; null until one ends. */
  result: { ok: boolean; message: string | null } | null;
  /**
   * What the install panel offers after gcloud itself failed (plan deviation 44): the package
   * commands, the command for a terminal, or nothing (a cancel, a `PATH` message, a sign-in).
   */
  installHelp: "packages" | "terminal" | null;
}

const IDLE: CloudRunView = {
  running: false,
  lines: [],
  prompt: null,
  result: null,
  installHelp: null,
};

type Begin = (onEvent: (event: CloudRunEvent) => void) => Promise<string>;

function cancelRun(runId: string): void {
  api.cloudRunCancel(runId).catch(() => undefined);
}

/**
 * One sign-in run at a time (cloud wizard spec §9.2). `start` begins it with a call that
 * returns the run id, and the run's events fill the view until `finished`. A cancel asked for
 * before the id came back is sent once it does. A run still going on unmount is cancelled, and
 * `onRunId(null)` tells the owner.
 */
export function useCloudRun(
  options: {
    onRunId?(runId: string | null): void;
    onFinished?(ok: boolean): void;
  } = {},
) {
  const [view, setView] = useState<CloudRunView>(IDLE);
  const runId = useRef<string | null>(null);
  const cancelWanted = useRef(false);
  const live = useRef(true);
  const opts = useRef(options);
  opts.current = options;

  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
      if (runId.current !== null) {
        cancelRun(runId.current);
        runId.current = null;
        // Its `finished` event is dropped now, so the owner hears of the end here.
        opts.current.onRunId?.(null);
      }
    };
  }, []);

  const start = useCallback(async (begin: Begin) => {
    let ended = false;
    cancelWanted.current = false;
    setView({ ...IDLE, running: true });
    const onEvent = (event: CloudRunEvent) => {
      if (!live.current) return;
      if (event.type === "line") {
        setView((v) => ({
          ...v,
          lines: [...v.lines, event.text].slice(-LINES_SHOWN),
        }));
      } else if (event.type === "prompt") {
        setView((v) => ({ ...v, prompt: event.prompt }));
      } else if (event.type === "installFailed") {
        setView((v) => ({
          ...v,
          installHelp: event.packaged ? "packages" : "terminal",
        }));
      } else {
        ended = true;
        runId.current = null;
        opts.current.onRunId?.(null);
        setView((v) => ({
          ...v,
          running: false,
          prompt: null,
          result: { ok: event.ok, message: event.message },
        }));
        opts.current.onFinished?.(event.ok);
      }
    };
    try {
      const id = await begin(onEvent);
      if (!live.current || cancelWanted.current) cancelRun(id);
      // A run that ended before its id came back has already said so.
      if (!live.current || ended) return;
      runId.current = id;
      opts.current.onRunId?.(id);
    } catch (error) {
      if (!live.current) return;
      setView({
        ...IDLE,
        result: { ok: false, message: failureMessage(error) },
      });
      opts.current.onFinished?.(false);
    }
  }, []);

  const cancel = useCallback(() => {
    if (runId.current !== null) cancelRun(runId.current);
    else cancelWanted.current = true;
  }, []);

  /** Forgets how the last run ended, so the owner shows its status again. Not while running. */
  const clear = useCallback(() => {
    setView((v) => (v.running ? v : IDLE));
  }, []);

  return { view, start, cancel, clear };
}
