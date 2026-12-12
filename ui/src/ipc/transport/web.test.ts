import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { deferred, FakeServer, ok, sequence } from "../../test/fakeServer";
import { settle } from "../../test/fakeSocket";
import { WIRE, type WireAnswer } from "../../test/wireFixtures";
import { createWebTransport } from "./web";

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const HEADERS = {
  "Content-Type": "application/json",
  "X-Skopos-Csrf": "1",
  "X-Skopos-Tab": "tab-0001-test",
};

const WATCH_ARGS = {
  clusterId: "c1",
  resource: { group: "", version: "v1", plural: "pods" },
  namespaces: ["default"],
};

const RECONNECTING = { type: "status", status: "reconnecting", message: null };

function setup() {
  const server = new FakeServer();
  const transport = createWebTransport(server.env());
  return { server, transport };
}

test("a command posts its arguments as JSON with the CSRF and tab headers and answers its ok value", async () => {
  const { server, transport } = setup();
  server.answer("/api/call/catalog_list", WIRE.callOk);
  server.answer("/api/call/prefs_get", WIRE.callOkNull);

  await expect(
    transport.invoke("catalog_list", { folder: "a" }),
  ).resolves.toEqual({ items: [1, 2] });
  await expect(transport.invoke("prefs_get")).resolves.toBeNull();

  expect(server.requests).toEqual([
    {
      method: "POST",
      path: "/api/call/catalog_list",
      headers: HEADERS,
      body: { folder: "a" },
    },
    { method: "POST", path: "/api/call/prefs_get", headers: HEADERS, body: {} },
  ]);
  expect(server.sockets).toEqual([]);
});

test.each([
  "callError",
  "csrfRefused",
  "unknownCommand",
  "tabNotConnected",
  "limit",
] as const)(
  "the %s answer rejects with the server's code, message and status",
  async (name) => {
    const { server, transport } = setup();
    server.answer("/api/call/pods_list", WIRE[name]);
    const { error } = WIRE[name].body as {
      error: { code: string; message: string };
    };
    await expect(transport.invoke("pods_list", {})).rejects.toMatchObject({
      code: error.code,
      message: error.message,
      status: WIRE[name].status,
    });
    expect(transport.linkState()).toBe("connecting");
  },
);

test("a 401 ends the session: the call fails with Session ended and later calls send nothing", async () => {
  const { server, transport } = setup();
  const states: string[] = [];
  transport.onLinkState((state) => states.push(state));
  server.answer("/api/call/pods_list", WIRE.sessionEnded);

  await expect(transport.invoke("pods_list", {})).rejects.toMatchObject({
    code: "Unauthorized",
    message: "Session ended",
  });
  expect(transport.linkState()).toBe("sessionEnded");
  expect(states).toEqual(["sessionEnded"]);
  await expect(transport.invoke("pods_list", {})).rejects.toMatchObject({
    code: "Unauthorized",
    message: "Session ended",
  });
  await expect(transport.request("GET", "/api/session")).rejects.toMatchObject({
    code: "Unauthorized",
  });
  expect(server.requests).toHaveLength(1);
});

test("a request that cannot reach the server fails as Unreachable", async () => {
  const { server, transport } = setup();
  server.answer("/api/call/pods_list", () => {
    throw new TypeError("Failed to fetch");
  });
  await expect(transport.invoke("pods_list", {})).rejects.toMatchObject({
    code: "Unreachable",
    message: "The server could not be reached: Failed to fetch",
  });
});

test("GET /api/session and POST /auth/logout carry the CSRF header and no body", async () => {
  const { server, transport } = setup();
  server.answer("/api/session", WIRE.session);
  server.answer("/auth/logout", WIRE.logout);

  await expect(transport.request("GET", "/api/session")).resolves.toMatchObject(
    { user: { name: "alice" }, version: "0.21.0" },
  );
  await expect(transport.request("POST", "/auth/logout")).resolves.toEqual({
    endSessionUrl: "https://idp.example/logout?id_token_hint=x",
  });

  const headers = { "X-Skopos-Csrf": "1", "X-Skopos-Tab": "tab-0001-test" };
  expect(
    server.requests.map((request) => [
      request.method,
      request.path,
      request.headers,
      request.body,
    ]),
  ).toEqual([
    ["GET", "/api/session", headers, undefined],
    ["POST", "/auth/logout", headers, undefined],
  ]);
});

test("the transport asks for the page's tab id once and sends it on every request and the socket", async () => {
  const { server, transport } = setup();
  server.answer("/api/call/pods_list", WIRE.callOk);

  await transport.invoke("pods_list", {});
  await transport.invoke("pods_list", {});
  await transport.listen("catalog://changed", () => {});

  expect(server.tabIdCalls).toBe(1);
  expect(
    server.requests.map((request) => request.headers["X-Skopos-Tab"]),
  ).toEqual(["tab-0001-test", "tab-0001-test"]);
  expect(server.socket().path).toBe("/ws?tab=tab-0001-test");
});

test("a stream waits for the socket, passes its channel as {__channel: n} and receives text and binary frames", async () => {
  const { server, transport } = setup();
  server.answer("/api/call/resources_subscribe", ok("sub-1"));
  for (let n = 1; n < 7; n += 1) transport.channel(() => {});
  const seen: unknown[] = [];

  const id = transport.invoke<string>("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel((message) => seen.push(message)),
  });
  await settle();
  expect(server.requests).toEqual([]);
  expect(server.socket().path).toBe("/ws?tab=tab-0001-test");

  server.socket().open();
  await expect(id).resolves.toBe("sub-1");
  expect(server.bodiesOf("resources_subscribe")).toEqual([
    { ...WATCH_ARGS, onEvent: WIRE.channelArg },
  ]);
  expect(server.requests[0]?.headers).toEqual(HEADERS);
  expect(JSON.stringify(transport.channel(() => {}))).toBe('{"__channel":8}');

  server.socket().text(WIRE.frameChannel);
  server.socket().binary(WIRE.frameBinaryHex);
  server.socket().text(WIRE.frameHeartbeat);
  expect(seen).toHaveLength(2);
  expect(seen[0]).toEqual({ kind: "added", row: "{}" });
  expect(seen[1]).toBeInstanceOf(ArrayBuffer);
  expect([...new Uint8Array(seen[1] as ArrayBuffer)]).toEqual([
    0x68, 0x69, 0x0a,
  ]);
});

test("events reach their listeners until they stop listening; the first listener opens the socket", async () => {
  const { server, transport } = setup();
  const seen: unknown[] = [];
  const menu: unknown[] = [];
  const unlisten = await transport.listen("catalog://changed", (payload) =>
    seen.push(payload),
  );
  await transport.listen("menu://command", (payload) => menu.push(payload), {
    ownWindow: true,
  });
  expect(server.sockets).toHaveLength(1);

  server.socket().open();
  server.socket().text(WIRE.frameEvent);
  server.socket().text('{"e":"menu://command","d":{"id":"palette"}}');
  unlisten();
  server.socket().text(WIRE.frameEvent);

  expect(seen).toEqual([null]);
  expect(menu).toEqual([{ id: "palette" }]);
  expect(transport.windowLabel()).toBe("main");
});

test("after a lost socket a table and a following log come back under the ids their callers hold; a shell ends with Connection lost", async () => {
  const { server, transport } = setup();
  server.answer(
    "/api/call/resources_subscribe",
    sequence(ok("sub-1"), ok("sub-2")),
  );
  server.answer("/api/call/logs_start", sequence(ok("log-1"), ok("log-2")));
  server.answer("/api/call/terminal_start", ok("term-1"));
  server.answer("/api/call/resources_unsubscribe", WIRE.callOkNull);
  server.answer("/api/call/session_ack", WIRE.callOkNull);
  server.answer("/api/call/session_write", WIRE.callOkNull);
  const table: unknown[] = [];
  const log: unknown[] = [];
  const shell: unknown[] = [];
  const logArgs = {
    clusterId: "c1",
    target: { pod: "web-0" },
    options: {
      follow: true,
      previous: false,
      tailLines: 500,
      sinceSeconds: null,
    },
  };

  // Channels 1 (table), 2 (log), 3 and 4 (shell data and events).
  const ids = Promise.all([
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel((event) => table.push(event)),
    }),
    transport.invoke("logs_start", {
      ...logArgs,
      onEvent: transport.channel((event) => log.push(event)),
    }),
    transport.invoke("terminal_start", {
      clusterId: "c1",
      size: { rows: 24, cols: 80 },
      onData: transport.channel(() => {}),
      onEvent: transport.channel((event) => shell.push(event)),
    }),
  ]);
  server.socket().open();
  expect(await ids).toEqual(["sub-1", "log-1", "term-1"]);

  server.socket().drop(1006);
  expect(table).toEqual([RECONNECTING]);
  expect(shell).toEqual([
    {
      type: "failed",
      error: { code: "Unreachable", message: "Connection lost", details: null },
      podEvents: [],
    },
  ]);
  expect(log).toEqual([]);

  await settle(1000);
  expect(server.sockets).toHaveLength(2);
  server.socket().open();
  await settle();

  expect(server.bodiesOf("resources_subscribe")).toEqual([
    { ...WATCH_ARGS, onEvent: { __channel: 1 } },
    { ...WATCH_ARGS, onEvent: { __channel: 5 } },
  ]);
  expect(server.bodiesOf("logs_start")).toEqual([
    { ...logArgs, onEvent: { __channel: 2 } },
    {
      ...logArgs,
      options: {
        follow: true,
        previous: false,
        tailLines: 0,
        sinceSeconds: null,
      },
      onEvent: { __channel: 6 },
    },
  ]);
  expect(server.bodiesOf("terminal_start")).toHaveLength(1);

  server.socket().text('{"c":1,"d":{"type":"snapshot","items":[1]}}');
  server.socket().text('{"c":5,"d":{"type":"snapshot","items":[]}}');
  expect(table).toEqual([RECONNECTING, { type: "snapshot", items: [] }]);

  await transport.invoke("session_ack", { sessionId: "log-1", bytes: 10 });
  await transport.invoke("resources_unsubscribe", { subscriptionId: "sub-1" });
  // The shell ended: its id names nothing on the server, so the write is answered here.
  await expect(
    transport.invoke("session_write", { sessionId: "term-1", data: [104] }),
  ).resolves.toBeNull();
  expect(server.bodiesOf("session_ack")).toEqual([
    { sessionId: "log-2", bytes: 10 },
  ]);
  expect(server.bodiesOf("resources_unsubscribe")).toEqual([
    { subscriptionId: "sub-2" },
  ]);
  expect(server.bodiesOf("session_write")).toEqual([]);
  server.socket().text('{"c":5,"d":{"type":"snapshot","items":[2]}}');
  expect(table).toHaveLength(2);
});

test("after the server's core restarts, a new stream whose id an older caller still holds gets an alias, and each stop reaches its own stream", async () => {
  const { server, transport } = setup();
  server.answer(
    "/api/call/resources_subscribe",
    sequence(ok("watch-1"), ok("watch-3"), ok("watch-1")),
  );
  server.answer("/api/call/resources_unsubscribe", WIRE.callOkNull);
  const older: unknown[] = [];
  const newer: unknown[] = [];
  const olderId = transport.invoke("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel((event) => older.push(event)),
  });
  server.socket().open();
  await expect(olderId).resolves.toBe("watch-1");

  // The server's core restarted: the replay and the next stream draw from a new counter.
  server.socket().drop(1006);
  await settle(1000);
  server.socket().open();
  await settle();
  expect(server.bodiesOf("resources_subscribe")).toHaveLength(2);

  await expect(
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel((event) => newer.push(event)),
    }),
  ).resolves.toBe("watch-1~1");
  server.socket().text('{"c":3,"d":{"type":"snapshot","items":[3]}}');
  expect(newer).toEqual([{ type: "snapshot", items: [3] }]);
  expect(older).toEqual([RECONNECTING]);

  await transport.invoke("resources_unsubscribe", {
    subscriptionId: "watch-1",
  });
  await transport.invoke("resources_unsubscribe", {
    subscriptionId: "watch-1~1",
  });
  expect(server.bodiesOf("resources_unsubscribe")).toEqual([
    { subscriptionId: "watch-3" },
    { subscriptionId: "watch-1" },
  ]);
});

test("after the server's core restarts, a stop for a table whose replay was refused sends nothing and leaves the new table that drew its id alone", async () => {
  const { server, transport } = setup();
  server.answer(
    "/api/call/resources_subscribe",
    sequence(ok("watch-1"), WIRE.limit, ok("watch-1")),
  );
  server.answer("/api/call/resources_unsubscribe", WIRE.callOkNull);
  const older: unknown[] = [];
  const newer: unknown[] = [];
  const olderId = transport.invoke("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel((event) => older.push(event)),
  });
  server.socket().open();
  await expect(olderId).resolves.toBe("watch-1");

  // The server's core restarted: it refuses the replay, then counts ids from 1 again.
  server.socket().drop(1006);
  await settle(1000);
  server.socket().open();
  await settle();
  expect(older).toEqual([
    RECONNECTING,
    {
      type: "status",
      status: "notServed",
      message: "Limit reached: 200 subscriptions",
    },
  ]);

  await expect(
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel((event) => newer.push(event)),
    }),
  ).resolves.toBe("watch-1~1");
  expect(server.bodiesOf("resources_subscribe")[2]).toEqual({
    ...WATCH_ARGS,
    onEvent: { __channel: 3 },
  });

  await expect(
    transport.invoke("resources_unsubscribe", { subscriptionId: "watch-1" }),
  ).resolves.toBeNull();
  expect(server.bodiesOf("resources_unsubscribe")).toEqual([]);
  server.socket().text('{"c":3,"d":{"type":"snapshot","items":[3]}}');
  expect(newer).toEqual([{ type: "snapshot", items: [3] }]);

  await transport.invoke("resources_unsubscribe", {
    subscriptionId: "watch-1~1",
  });
  expect(server.bodiesOf("resources_unsubscribe")).toEqual([
    { subscriptionId: "watch-1" },
  ]);
});

test("a channel handler or link state listener that throws neither stops the next socket nor keeps streams waiting for it", async () => {
  const rethrown: (() => void)[] = [];
  vi.spyOn(globalThis, "queueMicrotask").mockImplementation((callback) => {
    rethrown.push(callback);
  });
  const { server, transport } = setup();
  server.answer(
    "/api/call/resources_subscribe",
    sequence(ok("sub-1"), ok("sub-2"), ok("sub-3"), ok("sub-4"), ok("sub-5")),
  );
  const second: unknown[] = [];
  const ids = Promise.all([
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel(() => {
        throw new Error("table failed");
      }),
    }),
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel((event) => second.push(event)),
    }),
  ]);
  server.socket().open();
  await expect(ids).resolves.toEqual(["sub-1", "sub-2"]);
  transport.onLinkState((state) => {
    throw new Error(`listener ${state}`);
  });

  server.socket().drop(1006);
  expect(transport.linkState()).toBe("reconnecting");
  expect(second).toEqual([RECONNECTING]);
  const later = transport.invoke("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel(() => {}),
  });
  await settle(1000);
  expect(server.sockets).toHaveLength(2);

  server.socket().open();
  await settle();
  await expect(later).resolves.toBe("sub-5");
  expect(server.bodiesOf("resources_subscribe")).toHaveLength(5);

  const errors = rethrown.map((callback) => {
    try {
      callback();
    } catch (error) {
      return (error as Error).message;
    }
    return null;
  });
  expect(errors).toEqual([
    "table failed",
    "listener reconnecting",
    "listener open",
  ]);
});

test("a table closed while it waits for the socket is not sent again", async () => {
  const { server, transport } = setup();
  server.answer("/api/call/resources_subscribe", ok("sub-1"));
  const id = transport.invoke("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel(() => {}),
  });
  server.socket().open();
  await expect(id).resolves.toBe("sub-1");
  server.socket().drop(1006);

  await expect(
    transport.invoke("resources_unsubscribe", { subscriptionId: "sub-1" }),
  ).resolves.toBeNull();
  await settle(1000);
  server.socket().open();
  await settle();

  expect(server.bodiesOf("resources_subscribe")).toHaveLength(1);
  expect(server.bodiesOf("resources_unsubscribe")).toEqual([]);
});

test("a table closed while its replay is in flight is stopped on the server once the replay answers", async () => {
  const { server, transport } = setup();
  const replayed = deferred<WireAnswer>();
  let calls = 0;
  server.answer("/api/call/resources_subscribe", () => {
    calls += 1;
    return calls === 1 ? ok("sub-1") : replayed.promise;
  });
  server.answer("/api/call/resources_unsubscribe", WIRE.callOkNull);
  const table: unknown[] = [];
  const id = transport.invoke("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel((event) => table.push(event)),
  });
  server.socket().open();
  await expect(id).resolves.toBe("sub-1");
  server.socket().drop(1006);
  await settle(1000);
  server.socket().open();
  await settle();
  expect(server.bodiesOf("resources_subscribe")).toHaveLength(2);

  await expect(
    transport.invoke("resources_unsubscribe", { subscriptionId: "sub-1" }),
  ).resolves.toBeNull();
  expect(server.bodiesOf("resources_unsubscribe")).toEqual([]);
  replayed.resolve(ok("sub-2"));
  await settle();

  expect(server.bodiesOf("resources_unsubscribe")).toEqual([
    { subscriptionId: "sub-2" },
  ]);
  server.socket().text('{"c":2,"d":{"type":"snapshot","items":[]}}');
  expect(table).toEqual([RECONNECTING]);
});

test("a stream refused with Tab not connected is sent once more, on a new channel number", async () => {
  const { server, transport } = setup();
  server.answer(
    "/api/call/resources_subscribe",
    sequence(WIRE.tabNotConnected, ok("sub-1")),
  );
  const table: unknown[] = [];
  const id = transport.invoke("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel((event) => table.push(event)),
  });
  server.socket().open();
  await settle(250);

  await expect(id).resolves.toBe("sub-1");
  expect(server.bodiesOf("resources_subscribe")).toEqual([
    { ...WATCH_ARGS, onEvent: { __channel: 1 } },
    { ...WATCH_ARGS, onEvent: { __channel: 2 } },
  ]);
  server.socket().text('{"c":1,"d":{"type":"snapshot","items":[1]}}');
  server.socket().text('{"c":2,"d":{"type":"snapshot","items":[]}}');
  expect(table).toEqual([{ type: "snapshot", items: [] }]);
});

test("a stream refused with Tab not connected twice fails with the server's message", async () => {
  const { server, transport } = setup();
  server.answer("/api/call/resources_subscribe", WIRE.tabNotConnected);
  const refused = expect(
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel(() => {}),
    }),
  ).rejects.toMatchObject({ code: "Conflict", message: "Tab not connected" });
  server.socket().open();
  await settle(250);
  await refused;
  expect(server.bodiesOf("resources_subscribe")).toHaveLength(2);
});

test("a replay the server refuses ends the table with the server's message", async () => {
  const { server, transport } = setup();
  server.answer(
    "/api/call/resources_subscribe",
    sequence(ok("sub-1"), WIRE.limit),
  );
  const table: unknown[] = [];
  const id = transport.invoke("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel((event) => table.push(event)),
  });
  server.socket().open();
  await expect(id).resolves.toBe("sub-1");
  server.socket().drop(1006);
  await settle(1000);
  server.socket().open();
  await settle();

  expect(table).toEqual([
    RECONNECTING,
    {
      type: "status",
      status: "notServed",
      message: "Limit reached: 200 subscriptions",
    },
  ]);
  server.socket().text('{"c":2,"d":{"type":"snapshot","items":[]}}');
  expect(table).toHaveLength(2);
});

test("a socket refused before it opens asks GET /api/session, and a 401 there ends the session", async () => {
  const { server, transport } = setup();
  server.answer("/api/session", WIRE.sessionEnded);
  const refused = expect(
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel(() => {}),
    }),
  ).rejects.toMatchObject({ code: "Unauthorized", message: "Session ended" });
  server.socket().drop(1006);
  await refused;

  expect(
    server.requests.map((request) => [request.method, request.path]),
  ).toEqual([["GET", "/api/session"]]);
  expect(transport.linkState()).toBe("sessionEnded");
  await settle(60_000);
  expect(server.sockets).toHaveLength(1);
});

test("a 4401 close ends every stream with Session ended; the page neither reconnects nor sends anything", async () => {
  const { server, transport } = setup();
  server.answer("/api/call/resources_subscribe", ok("sub-1"));
  server.answer("/api/call/terminal_start", ok("term-1"));
  const table: unknown[] = [];
  const shell: unknown[] = [];
  const ids = Promise.all([
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel((event) => table.push(event)),
    }),
    transport.invoke("terminal_start", {
      clusterId: "c1",
      size: { rows: 24, cols: 80 },
      onData: transport.channel(() => {}),
      onEvent: transport.channel((event) => shell.push(event)),
    }),
  ]);
  server.socket().open();
  await ids;

  server.socket().drop(4401);
  expect(table).toEqual([
    { type: "status", status: "notServed", message: "Session ended" },
  ]);
  expect(shell).toEqual([
    {
      type: "failed",
      error: { code: "Unauthorized", message: "Session ended", details: null },
      podEvents: [],
    },
  ]);
  expect(transport.linkState()).toBe("sessionEnded");
  await settle(60_000);
  expect(server.sockets).toHaveLength(1);

  const sent = server.requests.length;
  await expect(transport.invoke("pods_list", {})).rejects.toMatchObject({
    code: "Unauthorized",
    message: "Session ended",
  });
  await expect(
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel(() => {}),
    }),
  ).rejects.toMatchObject({ code: "Unauthorized" });
  expect(server.requests).toHaveLength(sent);
});

test("after a 4409 the streams end and new ones are refused, while plain commands still work", async () => {
  const { server, transport } = setup();
  server.answer("/api/call/resources_subscribe", ok("sub-1"));
  server.answer("/api/call/pods_list", WIRE.callOk);
  const table: unknown[] = [];
  const id = transport.invoke("resources_subscribe", {
    ...WATCH_ARGS,
    onEvent: transport.channel((event) => table.push(event)),
  });
  server.socket().open();
  await id;

  server.socket().drop(4409);
  expect(table).toEqual([
    {
      type: "status",
      status: "notServed",
      message: "Another browser tab took over this connection",
    },
  ]);
  expect(transport.linkState()).toBe("replaced");
  await settle(60_000);
  expect(server.sockets).toHaveLength(1);
  await expect(
    transport.invoke("resources_subscribe", {
      ...WATCH_ARGS,
      onEvent: transport.channel(() => {}),
    }),
  ).rejects.toMatchObject({ code: "Conflict" });
  await expect(transport.invoke("pods_list", {})).resolves.toEqual({
    items: [1, 2],
  });
});

test("link state listeners hear each change until they stop listening", async () => {
  const { server, transport } = setup();
  const states: string[] = [];
  const stop = transport.onLinkState((state) => states.push(state));
  await transport.listen("catalog://changed", () => {});
  expect(transport.linkState()).toBe("connecting");

  server.socket().open();
  server.socket().drop(1006);
  await settle(1000);
  server.socket().open();
  stop();
  server.socket().drop(4401);

  expect(states).toEqual(["open", "reconnecting", "open"]);
  expect(transport.linkState()).toBe("sessionEnded");
});

test("open_external opens https, or http to this computer, in a new tab without a request", async () => {
  const { server, transport } = setup();
  await expect(
    transport.invoke("open_external", { url: "https://example.com/docs" }),
  ).resolves.toBeNull();
  await expect(
    transport.invoke("open_external", { url: "http://localhost:8080/" }),
  ).resolves.toBeNull();
  await expect(
    transport.invoke("open_external", { url: "http://example.com/" }),
  ).rejects.toMatchObject({
    code: "InvalidInput",
    message: "only https, or http to this computer, can be opened",
  });
  await expect(
    transport.invoke("open_external", { url: "https://me:pw@example.com/" }),
  ).rejects.toMatchObject({
    code: "InvalidInput",
    message: "a URL with a user name or password cannot be opened",
  });
  await expect(
    transport.invoke("open_external", { url: "not a url" }),
  ).rejects.toMatchObject({
    code: "InvalidInput",
    message: "the URL cannot be read",
  });
  const only = "only https, or http to this computer, can be opened";
  const credentials = "a URL with a user name or password cannot be opened";
  const unreadable = "the URL cannot be read";
  // None of these opens a window or reaches the server.
  const refused: [unknown, string][] = [
    ["javascript:alert(1)", only],
    ["data:text/html,x", only],
    ["file:///etc/passwd", only],
    ["http://localhost:x@evil.example/", credentials],
    ["https://user@example.com/", credentials],
    ["http://127.0.0.1.evil.example/", only],
    ["//example.com/", unreadable],
    [42, unreadable],
  ];
  for (const [url, message] of refused) {
    await expect(
      transport.invoke("open_external", { url }),
    ).rejects.toMatchObject({ code: "InvalidInput", message });
  }

  // The host is read in lower case, so this one is this computer too.
  await expect(
    transport.invoke("open_external", { url: "http://LOCALHOST:8080/" }),
  ).resolves.toBeNull();

  expect(server.opened).toEqual([
    "https://example.com/docs",
    "http://localhost:8080/",
    "http://localhost:8080/",
  ]);
  expect(server.requests).toEqual([]);
});
