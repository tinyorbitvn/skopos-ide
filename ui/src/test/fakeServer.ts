import type { SocketHandlers } from "../ipc/transport/socket";
import type { HttpAnswer, HttpInit, WebEnv } from "../ipc/transport/web";
import { FakeSocket } from "./fakeSocket";
import { WIRE, type WireAnswer } from "./wireFixtures";

/** A request the page sent, with its JSON body parsed. */
export interface SentRequest {
  method: string;
  path: string;
  headers: Record<string, string>;
  body: unknown;
}

export type Reply =
  | WireAnswer
  | ((request: SentRequest) => WireAnswer | Promise<WireAnswer>);

/** A 200 answer with this `ok` value. */
export function ok(value: unknown): WireAnswer {
  return { status: 200, body: { ok: value } };
}

/** These answers in turn, then the last one again. */
export function sequence(...answers: WireAnswer[]): Reply {
  let next = 0;
  return () => {
    const answer = answers[Math.min(next, answers.length - 1)];
    next += 1;
    return answer ?? WIRE.unknownCommand;
  };
}

/** A promise the test settles when it chooses. */
export function deferred<T>(): {
  promise: Promise<T>;
  resolve(value: T): void;
} {
  let settle: (value: T) => void = () => {};
  const promise = new Promise<T>((resolve) => {
    settle = resolve;
  });
  return { promise, resolve: (value) => settle(value) };
}

/** The server side of the web transport in tests: answers by path, records requests, hands out sockets. */
export class FakeServer {
  readonly requests: SentRequest[] = [];
  readonly sockets: FakeSocket[] = [];
  /** The URLs the page opened in a new browser tab. */
  readonly opened: string[] = [];
  /** How often the transport asked for its tab id. */
  tabIdCalls = 0;
  private readonly replies = new Map<string, Reply>();

  /** Answers requests to `path` from now on; a path without a reply gets the fixtures' 404. */
  answer(path: string, reply: Reply): void {
    this.replies.set(path, reply);
  }

  /** The bodies posted to `/api/call/<command>`, oldest first. */
  bodiesOf(command: string): unknown[] {
    return this.requests
      .filter((request) => request.path === `/api/call/${command}`)
      .map((request) => request.body);
  }

  /** The newest socket; fails the test when there is none. */
  socket(): FakeSocket {
    const socket = this.sockets.at(-1);
    if (socket === undefined) throw new Error("the page opened no socket");
    return socket;
  }

  env(): WebEnv {
    return {
      fetch: async (path: string, init: HttpInit): Promise<HttpAnswer> => {
        const request: SentRequest = {
          method: init.method,
          path,
          headers: init.headers,
          body: init.body === undefined ? undefined : JSON.parse(init.body),
        };
        this.requests.push(request);
        const reply = this.replies.get(path) ?? WIRE.unknownCommand;
        const answer =
          typeof reply === "function" ? await reply(request) : reply;
        return { status: answer.status, json: async () => answer.body };
      },
      openSocket: (path: string, handlers: SocketHandlers) => {
        const socket = new FakeSocket(path, handlers);
        this.sockets.push(socket);
        return socket;
      },
      tabId: () => {
        this.tabIdCalls += 1;
        return "tab-0001-test";
      },
      openWindow: (url: string) => {
        this.opened.push(url);
      },
    };
  }
}
