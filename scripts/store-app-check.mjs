// Asks the Microsoft Store submission API for the app before msstore publishes, so a refusal
// shows the API's HTTP status and error code: msstore prints only "Could not retrieve your
// application" for any of them. The release's store job runs it. It never prints the token or
// the client secret.
import path from "node:path";
import { fileURLToPath } from "node:url";

export const RESOURCE = "https://manage.devcenter.microsoft.com";
const STORE_ID = /^[0-9A-Z]{12}$/;
const USAGE =
  "usage: node scripts/store-app-check.mjs <storeId> (MSSTORE_TENANT_ID, MSSTORE_CLIENT_ID and MSSTORE_CLIENT_SECRET in the environment)";

async function readJson(response) {
  try {
    return await response.json();
  } catch {
    return null;
  }
}

/** One line of at most 300 characters with every secret replaced. */
function clean(text, secrets) {
  let line = String(text ?? "")
    .replace(/\s+/g, " ")
    .trim();
  for (const secret of secrets) {
    if (secret) line = line.split(secret).join("***");
  }
  return line.slice(0, 300);
}

/**
 * Gets a client-credentials token for the submission API, then `GET /v1.0/my/applications/<id>`.
 * Resolves to `{ ok, lines }`; `lines` are workflow log lines, `::error::` when it failed.
 */
export async function checkStoreApp({
  tenantId,
  clientId,
  clientSecret,
  storeId,
  fetch = globalThis.fetch,
}) {
  const secrets = [clientSecret];
  if (!STORE_ID.test(storeId ?? "")) {
    return { ok: false, lines: [`::error::"${clean(storeId, secrets)}" is not a Store ID`] };
  }
  let tokenResponse;
  try {
    tokenResponse = await fetch(
      `https://login.microsoftonline.com/${encodeURIComponent(tenantId)}/oauth2/token`,
      {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded" },
        body: new URLSearchParams({
          grant_type: "client_credentials",
          client_id: clientId,
          client_secret: clientSecret,
          resource: RESOURCE,
        }).toString(),
      },
    );
  } catch (error) {
    return { ok: false, lines: [`::error::The token request failed: ${clean(error?.message, secrets)}`] };
  }
  const tokenBody = await readJson(tokenResponse);
  const token = typeof tokenBody?.access_token === "string" ? tokenBody.access_token : "";
  if (!tokenResponse.ok || token === "") {
    const reason = `${clean(tokenBody?.error, secrets)}: ${clean(tokenBody?.error_description, secrets)}`;
    return {
      ok: false,
      lines: [`::error::Microsoft Entra refused the token: HTTP ${tokenResponse.status} ${reason}`],
    };
  }
  secrets.push(token);
  const where = `/v1.0/my/applications/${storeId}`;
  let appResponse;
  try {
    appResponse = await fetch(`${RESOURCE}${where}`, {
      headers: { authorization: `Bearer ${token}` },
    });
  } catch (error) {
    return { ok: false, lines: [`::error::GET ${where} failed: ${clean(error?.message, secrets)}`] };
  }
  const app = await readJson(appResponse);
  if (!appResponse.ok) {
    const reason = `${clean(app?.code, secrets)}: ${clean(app?.message, secrets)}`;
    return { ok: false, lines: [`::error::GET ${where} answered HTTP ${appResponse.status} ${reason}`] };
  }
  const lines = [`GET ${where}: HTTP ${appResponse.status}, ${clean(app?.primaryName, secrets)}`];
  const pending = clean(app?.pendingApplicationSubmission?.id, secrets);
  if (pending !== "") {
    lines.push(
      `::warning::Submission ${pending} is a pending draft. msstore publish replaces a draft the API made but stops at one made in Partner Center; delete that one there (Application overview › Delete submission).`,
    );
  }
  return { ok: true, lines };
}

export async function cli(argv, env = process.env, fetch = globalThis.fetch) {
  if (argv.length !== 1) {
    return { ok: false, lines: [USAGE] };
  }
  return checkStoreApp({
    tenantId: env.MSSTORE_TENANT_ID ?? "",
    clientId: env.MSSTORE_CLIENT_ID ?? "",
    clientSecret: env.MSSTORE_CLIENT_SECRET ?? "",
    storeId: argv[0],
    fetch,
  });
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const result = await cli(process.argv.slice(2));
  for (const line of result.lines) console.log(line);
  process.exitCode = result.ok ? 0 : 1;
}
