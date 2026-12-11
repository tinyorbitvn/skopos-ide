import { vi } from "vitest";
import type { SocketHandle, SocketHandlers } from "../ipc/transport/socket";
import { hexBytes } from "./wireFixtures";

/** A WebSocket that the test drives: it opens, sends frames and closes when told to. */
export class FakeSocket implements SocketHandle {
  readonly path: string;
  /** The page closed it. */
  closedByPage = false;
  private readonly handlers: SocketHandlers;

  constructor(path: string, handlers: SocketHandlers) {
    this.path = path;
    this.handlers = handlers;
  }

  open(): void {
    this.handlers.open();
  }

  text(frame: string): void {
    this.handlers.message(frame);
  }

  /** A binary frame from a hex string, such as the fixtures' `frameBinaryHex`. */
  binary(hex: string): void {
    this.handlers.message(hexBytes(hex));
  }

  /** The server or the network closes it with `code`. */
  drop(code: number): void {
    this.handlers.close(code);
  }

  close(): void {
    this.closedByPage = true;
  }
}

/** Collects the sockets a link opens. */
export function socketFactory(): {
  sockets: FakeSocket[];
  openSocket(path: string, handlers: SocketHandlers): FakeSocket;
} {
  const sockets: FakeSocket[] = [];
  return {
    sockets,
    openSocket(path, handlers) {
      const socket = new FakeSocket(path, handlers);
      sockets.push(socket);
      return socket;
    },
  };
}

/** Moves fake time on by `ms` and lets every promise chain settle; needs `vi.useFakeTimers()`. */
export async function settle(ms = 0): Promise<void> {
  await vi.advanceTimersByTimeAsync(ms);
}
