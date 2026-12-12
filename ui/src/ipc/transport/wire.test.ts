import { expect, test } from "vitest";
import { hexBytes, WIRE } from "../../test/wireFixtures";
import { TransportFailure } from "./types";
import {
  BACKOFF_MS,
  backoffMs,
  CONNECTION_LOST,
  closeOutcome,
  errorOf,
  finalError,
  parseFrame,
  readAnswer,
  SESSION_ENDED,
} from "./wire";

function caught(run: () => unknown): TransportFailure {
  try {
    run();
  } catch (error) {
    if (error instanceof TransportFailure) return error;
    throw error;
  }
  throw new Error("expected a TransportFailure");
}

test("a 200 ok answer is its value, and a null result stays null", () => {
  expect(readAnswer(WIRE.callOk.status, WIRE.callOk.body)).toEqual({
    items: [1, 2],
  });
  expect(readAnswer(WIRE.callOkNull.status, WIRE.callOkNull.body)).toBeNull();
  expect(readAnswer(WIRE.logout.status, WIRE.logout.body)).toEqual({
    endSessionUrl: "https://idp.example/logout?id_token_hint=x",
  });
});

test.each([
  ["callError", "Forbidden", "pods is forbidden"],
  ["sessionEnded", "Unauthorized", "Session ended"],
  ["csrfRefused", "Forbidden", "Missing X-Skopos-Csrf header"],
  ["unknownCommand", "NotFound", "Unknown command: nope"],
  ["tabNotConnected", "Conflict", "Tab not connected"],
  ["limit", "Unsupported", "Limit reached: 200 subscriptions"],
] as const)(
  "the %s fixture fails with %s and the server's message",
  (name, code, message) => {
    const { status, body } = WIRE[name];
    expect(caught(() => readAnswer(status, body))).toMatchObject({
      code,
      message,
      status,
      details: null,
    });
  },
);

test.each([
  [400, undefined, "InvalidInput"],
  [401, undefined, "Unauthorized"],
  [403, "<html>", "Forbidden"],
  [404, null, "NotFound"],
  [409, {}, "Conflict"],
  [429, { error: "too many" }, "Unsupported"],
  [503, undefined, "Unreachable"],
  [502, undefined, "Internal"],
] as const)(
  "HTTP %i without a readable error fails with the status's code",
  (status, body, code) => {
    expect(caught(() => readAnswer(status, body))).toMatchObject({
      code,
      message: `The server answered HTTP ${status}`,
      status,
    });
  },
);

test("a 200 without ok or error, or with an unknown code, is not trusted", () => {
  expect(caught(() => readAnswer(200, { items: [] }))).toMatchObject({
    code: "Internal",
    message: "The server's answer could not be read",
  });
  expect(
    caught(() =>
      readAnswer(403, { error: { code: "Nope", message: "x", details: null } }),
    ),
  ).toMatchObject({
    code: "Forbidden",
    message: "The server answered HTTP 403",
  });
  expect(
    caught(() =>
      readAnswer(200, {
        error: { code: "Internal", message: "m", details: "d" },
      }),
    ),
  ).toMatchObject({ code: "Internal", message: "m", details: "d" });
});

test("the three text frames and the binary frame of the fixtures parse", () => {
  expect(parseFrame(WIRE.frameChannel)).toEqual({
    kind: "channel",
    channel: 7,
    payload: { kind: "added", row: "{}" },
  });
  expect(parseFrame(WIRE.frameEvent)).toEqual({
    kind: "event",
    name: "catalog://changed",
    payload: null,
  });
  expect(parseFrame(WIRE.frameHeartbeat)).toEqual({
    kind: "heartbeat",
    serverTime: 1765447200000,
  });
  const frame = parseFrame(hexBytes(WIRE.frameBinaryHex));
  expect(frame).toMatchObject({ kind: "bytes", channel: 7 });
  const bytes =
    frame !== null && frame.kind === "bytes"
      ? [...new Uint8Array(frame.bytes)]
      : [];
  expect(bytes).toEqual([0x68, 0x69, 0x0a]);
});

test.each([
  "not json",
  "{}",
  '{"c":"7","d":1}',
  "42",
  "null",
  new ArrayBuffer(3),
  42,
  null,
])("an unreadable frame %j is dropped", (data) => {
  expect(parseFrame(data)).toBeNull();
});

test("close codes: 4401 ends the session, 4403 refuses, 4409 replaces, any other is lost", () => {
  expect(closeOutcome(4401)).toBe("sessionEnded");
  expect(closeOutcome(4403)).toBe("refused");
  expect(closeOutcome(4409)).toBe("replaced");
  expect([1000, 1001, 1006, 1011, 4000].map(closeOutcome)).toEqual([
    "lost",
    "lost",
    "lost",
    "lost",
    "lost",
  ]);
});

test("the backoff is 1, 2, 4, 8 and 15 seconds, then 15 seconds each time", () => {
  expect(BACKOFF_MS).toEqual([1000, 2000, 4000, 8000, 15000]);
  expect([0, 1, 2, 3, 4, 5, 9].map(backoffMs)).toEqual([
    1000, 2000, 4000, 8000, 15000, 15000, 15000,
  ]);
});

test("final states and lost sockets carry fixed errors; any rejection becomes an IpcError", () => {
  expect(SESSION_ENDED).toEqual({
    code: "Unauthorized",
    message: "Session ended",
    details: null,
  });
  expect(CONNECTION_LOST).toEqual({
    code: "Unreachable",
    message: "Connection lost",
    details: null,
  });
  expect(finalError("sessionEnded")).toBe(SESSION_ENDED);
  expect(finalError("refused").code).toBe("Forbidden");
  expect(finalError("replaced").code).toBe("Conflict");
  expect(
    errorOf(new TransportFailure("Forbidden", "pods is forbidden", 403, "d")),
  ).toEqual({ code: "Forbidden", message: "pods is forbidden", details: "d" });
  expect(errorOf(new Error("boom"))).toEqual({
    code: "Internal",
    message: "boom",
    details: null,
  });
});
