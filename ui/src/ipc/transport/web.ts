import type { IpcError } from "../generated/IpcError";
import { externalUrl } from "./externalUrl";
import { createLink, type SocketHandle, type SocketHandlers } from "./socket";
import { ruleFor, type StreamMessage, type StreamRule } from "./streams";
import { pageTabId } from "./tabId";
import {
  type HttpMethod,
  isFinal,
  type LinkState,
  MAIN_WINDOW,
  type Transport,
  TransportFailure,
  type Unlisten,
} from "./types";
import {
  CONFLICT_RETRY_MS,
  CONNECTION_LOST,
  CSRF_HEADER,
  errorOf,
  type Frame,
  failureOf,
  finalError,
  readAnswer,
  SESSION_ENDED,
  TAB_HEADER,
} from "./wire";

/** What `fetch` answered. */
export interface HttpAnswer {
  status: number;
  json(): Promise<unknown>;
}

/** The parts of a `fetch` request the web transport sets. */
export interface HttpInit {
  method: HttpMethod;
  headers: Record<string, string>;
  body?: string;
  credentials: "same-origin";
}

/** What the web transport needs from the browser; tests pass `src/test/fakeServer.ts`. */
export interface WebEnv {
  fetch(path: string, init: HttpInit): Promise<HttpAnswer>;
  openSocket(path: string, handlers: SocketHandlers): SocketHandle;
  /** This page load's tab id; the transport asks once. */
  tabId(): string;
  /** Opens a URL in a new browser tab with no link back to this page. */
  openWindow(url: string): void;
}

/** A channel argument. On the wire it is `{"__channel": n}` (web contracts 2.2). */
export class WebChannel {
  readonly id: number;
  readonly onMessage: (message: unknown) => void;

  constructor(id: number, onMessage: (message: unknown) => void) {
    this.id = id;
    this.onMessage = onMessage;
  }

  toJSON(): { __channel: number } {
    return { __channel: this.id };
  }
}

/** A stream command the page started, kept so that it can be sent again after a reconnect. */
interface Stream {
  readonly command: string;
  readonly rule: StreamRule;
  /** Its arguments without the channels; a replay sends what `rule.replay` made of them. */
  args: Record<string, unknown>;
  /** The caller's channels, by argument name. */
  readonly channels: ReadonlyMap<string, WebChannel>;
  /** The channel numbers that reach this stream now. */
  readonly bound: Set<number>;
  /**
   * The id the caller holds: the server's first answer, or an alias when this page already
   * handed that id to a caller; null for a stream no command addresses by id.
   */
  callerId: string | null;
  /** The id the server knows on the current socket; null while it has none. */
  liveId: string | null;
  /** The caller stopped it. */
  closed: boolean;
  /** The socket went; the stream waits to be sent again. */
  needsReplay: boolean;
  /** A send of this stream is in flight. */
  busy: boolean;
}

/** The arguments that carry a stream's id in the commands that address it. */
const ID_ARGS = ["subscriptionId", "sessionId"] as const;

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

function isConflict(error: unknown): boolean {
  return error instanceof TransportFailure && error.status === 409;
}

/**
 * Calls a page callback. Its failure is thrown again on its own, so that it neither keeps a
 * message from the other callbacks nor stops the transport's work around it.
 */
function guarded(call: () => void): void {
  try {
    call();
  } catch (error) {
    queueMicrotask(() => {
      throw error;
    });
  }
}

/** The web transport (web contracts section 2): HTTP for commands, one WebSocket per tab. */
export function createWebTransport(env: WebEnv): Transport {
  let tab: string | null = null;
  let lastChannel = 0;
  let lastAlias = 0;
  const streams = new Set<Stream>();
  const byCallerId = new Map<string, Stream>();
  // Every id this page handed to a stream's caller, kept after the stream ends.
  const issued = new Set<string>();
  const routes = new Map<number, { stream: Stream; arg: string }>();
  const listeners = new Map<string, Set<(payload: unknown) => void>>();
  const stateListeners = new Set<(state: LinkState) => void>();

  const link = createLink({
    openSocket: (path, handlers) => env.openSocket(path, handlers),
    path: () => `/ws?tab=${tabId()}`,
    onFrame: dispatch,
    onState: linkChanged,
    sessionAlive: () =>
      send("GET", "/api/session").then(
        () => true,
        (error: unknown) =>
          !(error instanceof TransportFailure && error.status === 401),
      ),
  });

  function tabId(): string {
    if (tab === null) tab = env.tabId();
    return tab;
  }

  /**
   * The id to hand a stream's caller: the server's own, unless this page already handed it out
   * (core counts ids, and counts again after a restart), even to a stream that has ended,
   * whose caller may still send its stop. Then an alias `<id>~<n>` that no server id looks
   * like and that is never reused; commands rewrite it to `serverId`.
   */
  function callerIdFor(serverId: string): string {
    let callerId = serverId;
    if (issued.has(serverId)) {
      lastAlias += 1;
      callerId = `${serverId}~${lastAlias}`;
    }
    issued.add(callerId);
    return callerId;
  }

  function nextChannelId(): number {
    lastChannel += 1;
    return lastChannel;
  }

  async function send(
    method: HttpMethod,
    path: string,
    body?: Record<string, unknown>,
  ): Promise<unknown> {
    if (link.state() === "sessionEnded") throw failureOf(SESSION_ENDED);
    const headers: Record<string, string> = {
      [CSRF_HEADER]: "1",
      [TAB_HEADER]: tabId(),
    };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    let answer: HttpAnswer;
    try {
      answer = await env.fetch(path, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
        credentials: "same-origin",
      });
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      throw new TransportFailure(
        "Unreachable",
        `The server could not be reached: ${reason}`,
      );
    }
    let parsed: unknown;
    try {
      parsed = await answer.json();
    } catch {
      parsed = undefined;
    }
    if (answer.status === 401) link.finish("sessionEnded");
    return readAnswer(answer.status, parsed);
  }

  function tell(stream: Stream, message: StreamMessage | null | undefined) {
    if (!message) return;
    const channel = stream.channels.get(message.arg);
    if (channel !== undefined)
      guarded(() => channel.onMessage(message.message));
  }

  function unbind(stream: Stream): void {
    for (const id of stream.bound) routes.delete(id);
    stream.bound.clear();
  }

  function drop(stream: Stream): void {
    unbind(stream);
    streams.delete(stream);
    if (
      stream.callerId !== null &&
      byCallerId.get(stream.callerId) === stream
    ) {
      byCallerId.delete(stream.callerId);
    }
  }

  function dispatch(frame: Frame): void {
    if (frame.kind === "heartbeat") return;
    if (frame.kind === "event") {
      for (const handler of [...(listeners.get(frame.name) ?? [])]) {
        guarded(() => handler(frame.payload));
      }
      return;
    }
    const route = routes.get(frame.channel);
    if (route === undefined) return;
    const message = frame.kind === "bytes" ? frame.bytes : frame.payload;
    const channel = route.stream.channels.get(route.arg);
    if (channel !== undefined) guarded(() => channel.onMessage(message));
    if (route.stream.rule.isLast(route.arg, message)) drop(route.stream);
  }

  /**
   * Runs inside the link's own state change, before it schedules the next socket or wakes
   * the streams waiting for one: no callback of the page may throw out of it.
   */
  function linkChanged(next: LinkState, previous: LinkState): void {
    if (next === "reconnecting") pauseAll();
    else if (next === "open" && previous === "reconnecting") resumeAll();
    else if (isFinal(next)) endAll(finalError(next));
    for (const listener of [...stateListeners]) guarded(() => listener(next));
  }

  /** The socket went: the server ended every stream of this tab. */
  function pauseAll(): void {
    for (const stream of [...streams]) {
      unbind(stream);
      stream.liveId = null;
      const args = stream.rule.replay(stream.args);
      if (args === null) {
        tell(stream, stream.rule.ended?.(CONNECTION_LOST));
        drop(stream);
      } else {
        stream.args = args;
        stream.needsReplay = true;
        tell(stream, stream.rule.paused);
      }
    }
  }

  function resumeAll(): void {
    for (const stream of [...streams]) {
      if (stream.needsReplay && !stream.busy) void replay(stream);
    }
  }

  function endAll(error: IpcError): void {
    for (const stream of [...streams]) {
      tell(stream, stream.rule.ended?.(error));
      drop(stream);
    }
  }

  /** Sends the stream's command once; the caller's channel numbers the first time, new ones after. */
  async function attempt(
    stream: Stream,
    callerChannels: boolean,
  ): Promise<unknown> {
    unbind(stream);
    const body: Record<string, unknown> = { ...stream.args };
    for (const [arg, channel] of stream.channels) {
      const id = callerChannels ? channel.id : nextChannelId();
      routes.set(id, { stream, arg });
      stream.bound.add(id);
      body[arg] = { __channel: id };
    }
    try {
      return await send("POST", `/api/call/${stream.command}`, body);
    } catch (error) {
      unbind(stream);
      throw error;
    }
  }

  async function startStream(
    command: string,
    args: Record<string, unknown>,
    channels: Map<string, WebChannel>,
  ): Promise<unknown> {
    await link.whenOpen();
    const stream: Stream = {
      command,
      rule: ruleFor(command),
      args,
      channels,
      bound: new Set(),
      callerId: null,
      liveId: null,
      closed: false,
      needsReplay: false,
      busy: true,
    };
    streams.add(stream);
    let answer: unknown;
    try {
      answer = await attempt(stream, true);
    } catch (error) {
      if (!isConflict(error) || !streams.has(stream)) {
        stream.busy = false;
        drop(stream);
        throw error;
      }
      // 409 Tab not connected: the server has not seen this tab's socket yet. Once more.
      try {
        await delay(CONFLICT_RETRY_MS);
        await link.whenOpen();
        // The socket went during the wait and the stream could not resume: it was told so.
        if (!streams.has(stream)) throw failureOf(CONNECTION_LOST);
        stream.needsReplay = false;
        answer = await attempt(stream, false);
      } catch (retryError) {
        stream.busy = false;
        drop(stream);
        throw retryError;
      }
    }
    stream.busy = false;
    const serverId = typeof answer === "string" ? answer : null;
    // Only streams with a stop command are addressed by `subscriptionId` or `sessionId`.
    const callerId =
      serverId !== null && stream.rule.stop !== null
        ? callerIdFor(serverId)
        : null;
    if (!streams.has(stream)) return callerId ?? answer;
    stream.callerId = callerId;
    if (callerId !== null) byCallerId.set(callerId, stream);
    if (!stream.needsReplay) stream.liveId = serverId;
    else if (link.state() === "open") void replay(stream);
    return callerId ?? answer;
  }

  /** Sends a paused stream again until it holds, then tells the caller it is back. */
  async function replay(stream: Stream): Promise<void> {
    stream.busy = true;
    let conflicts = 0;
    try {
      while (stream.needsReplay && streams.has(stream) && !stream.closed) {
        await link.whenOpen();
        if (!streams.has(stream) || stream.closed) break;
        stream.needsReplay = false;
        try {
          const answer = await attempt(stream, false);
          if (!stream.needsReplay) {
            stream.liveId = typeof answer === "string" ? answer : null;
            if (!stream.closed) tell(stream, stream.rule.resumed);
          }
        } catch (error) {
          if (isConflict(error) && conflicts === 0) {
            conflicts += 1;
            stream.needsReplay = true;
            await delay(CONFLICT_RETRY_MS);
          } else if (!stream.needsReplay) {
            throw error;
          }
          // Otherwise the socket went again while the replay was in flight: the next open sends it.
        }
      }
    } catch (error) {
      if (streams.has(stream) && !stream.closed) {
        tell(stream, stream.rule.ended?.(errorOf(error)));
        drop(stream);
      }
    } finally {
      stream.busy = false;
    }
    if (stream.closed && streams.has(stream)) {
      // The caller stopped it while the replay ran: stop what the replay started.
      const stop = stream.rule.stop;
      const liveId = stream.liveId;
      drop(stream);
      if (stop !== null && liveId !== null) {
        void send("POST", `/api/call/${stop.command}`, {
          [stop.idArg]: liveId,
        }).catch(() => null);
      }
    }
  }

  /**
   * The stream a command addresses by the id its caller holds; "ended" when it names an id
   * this page handed out for a stream that has ended since.
   */
  function addressed(
    args: Record<string, unknown>,
  ): { stream: Stream; idArg: string } | "ended" | null {
    let ended = false;
    for (const idArg of ID_ARGS) {
      const value = args[idArg];
      if (typeof value !== "string") continue;
      const stream = byCallerId.get(value);
      if (stream !== undefined) return { stream, idArg };
      if (issued.has(value)) ended = true;
    }
    return ended ? "ended" : null;
  }

  function openExternal(raw: unknown): Promise<null> {
    const checked = externalUrl(raw);
    if (!checked.ok) {
      return Promise.reject(
        new TransportFailure("InvalidInput", checked.message),
      );
    }
    env.openWindow(checked.url);
    return Promise.resolve(null);
  }

  async function invoke(
    command: string,
    args: Record<string, unknown> = {},
  ): Promise<unknown> {
    // Runs before the first await, so the new tab opens inside the click that asked for it.
    if (command === "open_external") return openExternal(args.url);
    const channels = new Map<string, WebChannel>();
    const rest: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(args)) {
      if (value instanceof WebChannel) channels.set(key, value);
      else rest[key] = value;
    }
    if (channels.size > 0) return startStream(command, rest, channels);
    const target = addressed(args);
    if (target === null) return send("POST", `/api/call/${command}`, args);
    // The server holds nothing under that id any more, and may hold another caller's stream.
    if (target === "ended") return null;
    const { stream, idArg } = target;
    const stops = stream.rule.stop?.command === command;
    if (stops) stream.closed = true;
    if (stream.liveId === null) {
      // It waits to be sent again: the server holds nothing to address yet.
      if (stops && !stream.busy) drop(stream);
      return null;
    }
    try {
      return await send("POST", `/api/call/${command}`, {
        ...args,
        [idArg]: stream.liveId,
      });
    } finally {
      if (stops) drop(stream);
    }
  }

  function listen(
    event: string,
    handler: (payload: unknown) => void,
  ): Promise<Unlisten> {
    const set = listeners.get(event) ?? new Set();
    listeners.set(event, set);
    set.add(handler);
    link.start();
    return Promise.resolve(() => {
      set.delete(handler);
    });
  }

  return {
    kind: "web",
    invoke: <T>(command: string, args?: Record<string, unknown>) =>
      invoke(command, args) as Promise<T>,
    channel: <T>(onMessage: (message: T) => void) =>
      new WebChannel(nextChannelId(), onMessage as (message: unknown) => void),
    // One window per browser tab: `ownWindow` changes nothing here.
    listen: <T>(event: string, handler: (payload: T) => void) =>
      listen(event, handler as (payload: unknown) => void),
    windowLabel: () => MAIN_WINDOW,
    request: <T>(method: HttpMethod, path: string) =>
      send(method, path) as Promise<T>,
    linkState: () => link.state(),
    onLinkState: (listener) => {
      stateListeners.add(listener);
      return () => {
        stateListeners.delete(listener);
      };
    },
  };
}

/** The browser's `fetch`, WebSocket, the page's tab id and `window.open`. */
export function browserEnv(): WebEnv {
  return {
    fetch: (path, init) => window.fetch(path, init),
    openSocket(path, handlers) {
      const url = new URL(path, window.location.href);
      url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
      const socket = new WebSocket(url.href);
      socket.binaryType = "arraybuffer";
      socket.onopen = () => handlers.open();
      socket.onmessage = (event: MessageEvent) => handlers.message(event.data);
      socket.onclose = (event: CloseEvent) => handlers.close(event.code);
      return { close: () => socket.close() };
    },
    tabId: () => pageTabId(),
    openWindow(url) {
      window.open(url, "_blank", "noopener,noreferrer");
    },
  };
}

/** The web build's transport. It touches the browser only when first used. */
export const webTransport: Transport = createWebTransport(browserEnv());
