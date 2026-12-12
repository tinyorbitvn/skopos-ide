import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type FakeSocket, settle, socketFactory } from "../../test/fakeSocket";
import { WIRE } from "../../test/wireFixtures";
import { createLink } from "./socket";
import type { Frame } from "./wire";

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

function setup(sessionAlive: () => Promise<boolean> = async () => true) {
  const { sockets, openSocket } = socketFactory();
  const frames: Frame[] = [];
  const states: string[] = [];
  const link = createLink({
    openSocket,
    path: () => "/ws?tab=tab-0001-test",
    onFrame: (frame) => frames.push(frame),
    onState: (next) => states.push(next),
    sessionAlive,
  });
  return { link, sockets, frames, states };
}

/** The socket at `index`; fails the test when the link did not open it. */
function nth(sockets: FakeSocket[], index: number): FakeSocket {
  const socket = sockets[index];
  if (socket === undefined) throw new Error(`socket ${index} was not opened`);
  return socket;
}

test("the first use opens one socket at /ws?tab=…, and whenOpen resolves once it opens", async () => {
  const { link, sockets, states } = setup();
  let open = false;
  void link.whenOpen().then(() => {
    open = true;
  });
  expect(sockets).toHaveLength(1);
  expect(nth(sockets, 0).path).toBe("/ws?tab=tab-0001-test");
  link.start();
  expect(sockets).toHaveLength(1);
  await settle();
  expect(open).toBe(false);
  expect(link.state()).toBe("connecting");

  nth(sockets, 0).open();
  await settle();
  expect(open).toBe(true);
  expect(link.state()).toBe("open");
  expect(states).toEqual(["open"]);
});

test("a socket with no heartbeat for 45 seconds is closed and another opens 1 second later", async () => {
  const { link, sockets, states } = setup();
  link.start();
  nth(sockets, 0).open();
  await settle(30_000);
  nth(sockets, 0).text(WIRE.frameHeartbeat);
  await settle(44_999);
  expect(link.state()).toBe("open");
  expect(nth(sockets, 0).closedByPage).toBe(false);

  await settle(1);
  expect(nth(sockets, 0).closedByPage).toBe(true);
  expect(link.state()).toBe("reconnecting");
  await settle(999);
  expect(sockets).toHaveLength(1);
  await settle(1);
  expect(sockets).toHaveLength(2);
  nth(sockets, 1).open();
  expect(states).toEqual(["open", "reconnecting", "open"]);
});

test("sockets that keep failing are opened again after 1, 2, 4, 8 and 15 seconds, then every 15 seconds", async () => {
  const { link, sockets } = setup();
  link.start();
  const waits = [1000, 2000, 4000, 8000, 15000, 15000, 15000];
  for (const [index, wait] of waits.entries()) {
    nth(sockets, index).drop(1006);
    await settle(wait - 1);
    expect(sockets).toHaveLength(index + 1);
    await settle(1);
    expect(sockets).toHaveLength(index + 2);
  }
  expect(link.state()).toBe("reconnecting");
});

test("a heartbeat on an open socket starts the backoff again at 1 second", async () => {
  const { link, sockets } = setup();
  link.start();
  nth(sockets, 0).drop(1006);
  await settle(1000);
  nth(sockets, 1).drop(1006);
  await settle(2000);
  nth(sockets, 2).open();
  nth(sockets, 2).text(WIRE.frameHeartbeat);
  nth(sockets, 2).drop(1006);

  await settle(999);
  expect(sockets).toHaveLength(3);
  await settle(1);
  expect(sockets).toHaveLength(4);
});

test("a socket that closes before it opens, with a 401 from /api/session, ends the link as sessionEnded", async () => {
  let asked = 0;
  const { link, sockets, states } = setup(async () => {
    asked += 1;
    return false;
  });
  const opened = link.whenOpen();
  nth(sockets, 0).drop(1006);

  await expect(opened).rejects.toMatchObject({
    code: "Unauthorized",
    message: "Session ended",
  });
  expect(asked).toBe(1);
  expect(link.state()).toBe("sessionEnded");
  expect(states).toEqual(["reconnecting", "sessionEnded"]);
  await settle(60_000);
  expect(sockets).toHaveLength(1);
});

test.each([
  [4401, "sessionEnded", "Unauthorized"],
  [4403, "refused", "Forbidden"],
  [4409, "replaced", "Conflict"],
] as const)(
  "close code %i ends the link as %s and nothing reconnects",
  async (code, state, errorCode) => {
    const { link, sockets } = setup();
    link.start();
    nth(sockets, 0).open();
    nth(sockets, 0).drop(code);

    expect(link.state()).toBe(state);
    await expect(link.whenOpen()).rejects.toMatchObject({ code: errorCode });
    await settle(60_000);
    link.start();
    expect(sockets).toHaveLength(1);
  },
);

test("a close from a socket the page already gave up on is ignored", async () => {
  const { link, sockets } = setup();
  link.start();
  nth(sockets, 0).open();
  await settle(45_000);
  expect(link.state()).toBe("reconnecting");

  nth(sockets, 0).drop(4409);
  expect(link.state()).toBe("reconnecting");
  await settle(1000);
  nth(sockets, 1).open();
  expect(link.state()).toBe("open");
});

test("frames other than heartbeats reach onFrame; unreadable ones are dropped", () => {
  const { link, sockets, frames } = setup();
  link.start();
  nth(sockets, 0).open();
  nth(sockets, 0).text(WIRE.frameEvent);
  nth(sockets, 0).text(WIRE.frameHeartbeat);
  nth(sockets, 0).text("not json");
  nth(sockets, 0).binary(WIRE.frameBinaryHex);
  nth(sockets, 0).text(WIRE.frameChannel);
  expect(frames.map((frame) => frame.kind)).toEqual([
    "event",
    "bytes",
    "channel",
  ]);
});

test("finish closes the socket, fails the waiters and stops reconnecting", async () => {
  const { link, sockets, states } = setup();
  const opened = link.whenOpen();
  link.finish("sessionEnded");

  expect(nth(sockets, 0).closedByPage).toBe(true);
  await expect(opened).rejects.toMatchObject({
    code: "Unauthorized",
    message: "Session ended",
  });
  nth(sockets, 0).open();
  expect(link.state()).toBe("sessionEnded");
  await settle(60_000);
  expect(sockets).toHaveLength(1);
  expect(states).toEqual(["sessionEnded"]);
});
