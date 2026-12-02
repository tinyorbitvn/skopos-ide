import assert from "node:assert/strict";
import { test } from "node:test";
import { checkStoreApp, RESOURCE } from "./store-app-check.mjs";

const SECRET = "s3cret~value";
const TOKEN = "eyJ0eXAi.token.value";
const BASE = {
  tenantId: "11111111-2222-3333-4444-555555555555",
  clientId: "f2a13518-3763-41b4-8c9a-c9c7146e7813",
  clientSecret: SECRET,
  storeId: "9PC8GNRRQB5Q",
};

function reply(status, body) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => {
      if (body === undefined) throw new SyntaxError("Unexpected end of JSON input");
      return body;
    },
  };
}

/** A fetch that answers the token request, then the app request, and records both. */
function fakeFetch(tokenReply, appReply) {
  const calls = [];
  const fetch = async (url, init = {}) => {
    calls.push({ url, init });
    return calls.length === 1 ? tokenReply : appReply;
  };
  return { fetch, calls };
}

function assertNoSecrets(result) {
  const text = result.lines.join("\n");
  assert.ok(!text.includes(SECRET), text);
  assert.ok(!text.includes(TOKEN), text);
}

test("asks Entra for a submission API token, then the app with it", async () => {
  const { fetch, calls } = fakeFetch(
    reply(200, { access_token: TOKEN }),
    reply(200, { id: "9PC8GNRRQB5Q", primaryName: "SkoposIDE" }),
  );
  const result = await checkStoreApp({ ...BASE, fetch });
  assert.equal(result.ok, true);
  assert.equal(calls[0].url, `https://login.microsoftonline.com/${BASE.tenantId}/oauth2/token`);
  assert.equal(calls[0].init.method, "POST");
  const form = new URLSearchParams(calls[0].init.body);
  assert.equal(form.get("grant_type"), "client_credentials");
  assert.equal(form.get("client_id"), BASE.clientId);
  assert.equal(form.get("client_secret"), SECRET);
  assert.equal(form.get("resource"), RESOURCE);
  assert.equal(calls[1].url, "https://manage.devcenter.microsoft.com/v1.0/my/applications/9PC8GNRRQB5Q");
  assert.equal(calls[1].init.headers.authorization, `Bearer ${TOKEN}`);
  assert.deepEqual(result.lines, ["GET /v1.0/my/applications/9PC8GNRRQB5Q: HTTP 200, SkoposIDE"]);
  assertNoSecrets(result);
});

test("warns that a pending draft made in Partner Center stops msstore", async () => {
  const { fetch } = fakeFetch(
    reply(200, { access_token: TOKEN }),
    reply(200, { primaryName: "SkoposIDE", pendingApplicationSubmission: { id: "1152921505702522305" } }),
  );
  const result = await checkStoreApp({ ...BASE, fetch });
  assert.equal(result.ok, true);
  assert.match(result.lines[1], /^::warning::Submission 1152921505702522305 is a pending draft\. /);
  assert.match(result.lines[1], /stops at one made in Partner Center/);
  assert.match(result.lines[1], /Delete submission/);
});

test("a refused app request shows its HTTP status, code and message", async () => {
  const { fetch } = fakeFetch(
    reply(200, { access_token: TOKEN }),
    reply(404, { code: "NotFound", message: "The application was not found." }),
  );
  const result = await checkStoreApp({ ...BASE, fetch });
  assert.equal(result.ok, false);
  assert.deepEqual(result.lines, [
    "::error::GET /v1.0/my/applications/9PC8GNRRQB5Q answered HTTP 404 NotFound: The application was not found.",
  ]);
  assertNoSecrets(result);
});

test("a refused token shows Entra's error, never the secret", async () => {
  const { fetch, calls } = fakeFetch(
    reply(401, {
      error: "invalid_client",
      error_description: `AADSTS7000215: Invalid client secret provided: ${SECRET}`,
    }),
  );
  const result = await checkStoreApp({ ...BASE, fetch });
  assert.equal(result.ok, false);
  assert.equal(calls.length, 1);
  assert.match(result.lines[0], /^::error::Microsoft Entra refused the token: HTTP 401 invalid_client: AADSTS7000215/);
  assertNoSecrets(result);
});

test("a body that is not JSON still reports the status", async () => {
  const { fetch } = fakeFetch(reply(200, { access_token: TOKEN }), reply(502, undefined));
  const result = await checkStoreApp({ ...BASE, fetch });
  assert.equal(result.ok, false);
  assert.match(result.lines[0], /answered HTTP 502/);
});

test("a network failure is reported, not thrown", async () => {
  const fetch = async () => {
    throw new TypeError("fetch failed");
  };
  const result = await checkStoreApp({ ...BASE, fetch });
  assert.equal(result.ok, false);
  assert.match(result.lines[0], /^::error::The token request failed: fetch failed/);
});

test("refuses a Store ID that is not 12 letters and digits", async () => {
  const { fetch, calls } = fakeFetch();
  const result = await checkStoreApp({ ...BASE, storeId: "../me", fetch });
  assert.equal(result.ok, false);
  assert.equal(calls.length, 0);
});
