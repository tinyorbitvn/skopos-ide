import { type FinalLinkState, isFinal, type LinkState } from "./types";
import {
  backoffMs,
  closeOutcome,
  type Frame,
  failureOf,
  finalError,
  HEARTBEAT_TIMEOUT_MS,
  parseFrame,
} from "./wire";

/** What a socket reports to the link. */
export interface SocketHandlers {
  open(): void;
  message(data: unknown): void;
  close(code: number): void;
}

export interface SocketHandle {
  close(): void;
}

export interface LinkOptions {
  /** Opens a WebSocket to `path` (`/ws?tab=…`) that reports to `handlers`. */
  openSocket(path: string, handlers: SocketHandlers): SocketHandle;
  path(): string;
  /** Every frame but heartbeats. */
  onFrame(frame: Frame): void;
  onState(next: LinkState, previous: LinkState): void;
  /**
   * Whether the session still holds; false after a 401 from `GET /api/session`. Asked after
   * a socket closed before it opened, which is all a page sees of a refused upgrade.
   */
  sessionAlive(): Promise<boolean>;
}

export interface Link {
  state(): LinkState;
  /** Opens the first socket; later calls do nothing. */
  start(): void;
  /** Starts the link and resolves once a socket is open; rejects once the link is final. */
  whenOpen(): Promise<void>;
  /** Ends the link for good, as close codes 4401, 4403 and 4409 do. */
  finish(final: FinalLinkState): void;
}

/** The tab's one WebSocket (web contracts 2.5). */
export function createLink(options: LinkOptions): Link {
  let state: LinkState = "connecting";
  let started = false;
  // Each socket's handlers act only while `generation` is still theirs.
  let generation = 0;
  let socket: SocketHandle | null = null;
  // Failed sockets since the last heartbeat; it picks the next wait.
  let attempt = 0;
  let watchdog: ReturnType<typeof setTimeout> | null = null;
  let retry: ReturnType<typeof setTimeout> | null = null;
  let waiters: { resolve: () => void; reject: (error: Error) => void }[] = [];

  function setState(next: LinkState): void {
    if (next === state) return;
    const previous = state;
    state = next;
    options.onState(next, previous);
  }

  function stopTimers(): void {
    if (watchdog !== null) clearTimeout(watchdog);
    if (retry !== null) clearTimeout(retry);
    watchdog = null;
    retry = null;
  }

  function dropSocket(): void {
    generation += 1;
    const old = socket;
    socket = null;
    old?.close();
  }

  function armWatchdog(id: number): void {
    if (watchdog !== null) clearTimeout(watchdog);
    watchdog = setTimeout(() => {
      if (id === generation) lose(false);
    }, HEARTBEAT_TIMEOUT_MS);
  }

  function connect(): void {
    generation += 1;
    const id = generation;
    let opened = false;
    const handlers: SocketHandlers = {
      open() {
        if (id !== generation) return;
        opened = true;
        armWatchdog(id);
        setState("open");
        const ready = waiters;
        waiters = [];
        for (const waiter of ready) waiter.resolve();
      },
      message(data) {
        if (id !== generation) return;
        const frame = parseFrame(data);
        if (frame === null) return;
        if (frame.kind === "heartbeat") {
          attempt = 0;
          armWatchdog(id);
          return;
        }
        options.onFrame(frame);
      },
      close(code) {
        if (id !== generation) return;
        const outcome = closeOutcome(code);
        if (outcome === "lost") lose(!opened);
        else finish(outcome);
      },
    };
    try {
      socket = options.openSocket(options.path(), handlers);
    } catch {
      // The browser refused to create the socket: count it as a failed attempt.
      lose(true);
    }
  }

  function schedule(wait: number): void {
    retry = setTimeout(() => {
      retry = null;
      if (!isFinal(state)) connect();
    }, wait);
  }

  /** The socket is gone: wait, then open another. `probe` asks the session first. */
  function lose(probe: boolean): void {
    if (isFinal(state)) return;
    dropSocket();
    stopTimers();
    setState("reconnecting");
    const wait = backoffMs(attempt);
    attempt += 1;
    if (!probe) {
      schedule(wait);
      return;
    }
    void options.sessionAlive().then(
      (alive) => {
        if (!alive) finish("sessionEnded");
        else if (!isFinal(state)) schedule(wait);
      },
      () => {
        if (!isFinal(state)) schedule(wait);
      },
    );
  }

  function finish(final: FinalLinkState): void {
    if (isFinal(state)) return;
    started = true;
    dropSocket();
    stopTimers();
    setState(final);
    const failed = waiters;
    waiters = [];
    const error = failureOf(finalError(final));
    for (const waiter of failed) waiter.reject(error);
  }

  function start(): void {
    if (started) return;
    started = true;
    connect();
  }

  function whenOpen(): Promise<void> {
    if (isFinal(state)) return Promise.reject(failureOf(finalError(state)));
    start();
    if (state === "open") return Promise.resolve();
    return new Promise((resolve, reject) => {
      waiters.push({ resolve: () => resolve(), reject });
    });
  }

  return { state: () => state, start, whenOpen, finish };
}
