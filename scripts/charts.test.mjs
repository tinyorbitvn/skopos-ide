import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const WEB = path.join(ROOT, "deploy", "charts", "skopos-web");
const TARGET = path.join(ROOT, "deploy", "charts", "skopos-web-target");

// `yaml` is a dependency of ui/ (ui/package.json), not of the repository root.
const YAML = createRequire(path.join(ROOT, "ui", "package.json"))("yaml");

const RELEASE = "demo";
const NS = "ns-test";
const FULL = "demo-skopos-web";
const HELM = process.env.HELM || "helm";

// Helm gets its own cache, config and data folders and an empty kubeconfig, so nothing in the
// home folder is read or written and no real cluster can be reached. The scratch folder lives
// under the git-ignored tmp/ of the checkout, like the other script tests.
const TMP = path.join(ROOT, "tmp");
fs.mkdirSync(TMP, { recursive: true });
const SCRATCH = fs.mkdtempSync(path.join(TMP, "charts-"));
process.on("exit", () => fs.rmSync(SCRATCH, { recursive: true, force: true }));
const HELM_HOME = path.join(SCRATCH, "helm");
fs.mkdirSync(HELM_HOME, { recursive: true });
const EMPTY_KUBECONFIG = path.join(HELM_HOME, "kubeconfig");
fs.writeFileSync(EMPTY_KUBECONFIG, "apiVersion: v1\nkind: Config\n");

function helmEnv() {
  return {
    ...process.env,
    HELM_CACHE_HOME: path.join(HELM_HOME, "cache"),
    HELM_CONFIG_HOME: path.join(HELM_HOME, "config"),
    HELM_DATA_HOME: path.join(HELM_HOME, "data"),
    KUBECONFIG: EMPTY_KUBECONFIG,
  };
}

const probe = spawnSync(HELM, ["version", "--short"], { encoding: "utf8", env: helmEnv() });
const SKIP =
  probe.status === 0
    ? false
    : `no working Helm: set HELM to the program or put helm on PATH (tried "${HELM}")`;

// A test that needs Helm; it is skipped, with the reason above, when there is none.
const t = (name, fn) => test(name, { skip: SKIP }, fn);

let valuesCounter = 0;

// Runs Helm with `args`; `values` (a plain object) is written as a JSON values file.
function helm(args, values) {
  const full = [...args];
  if (values !== undefined) {
    const file = path.join(SCRATCH, `values-${valuesCounter++}.json`);
    fs.writeFileSync(file, JSON.stringify(values));
    full.push("-f", file);
  }
  return spawnSync(HELM, full, { encoding: "utf8", env: helmEnv() });
}

function render(chart, values, extra = []) {
  return helm(["template", RELEASE, chart, "--namespace", NS, ...extra], values);
}

function objects(chart, values, extra = []) {
  const run = render(chart, values, extra);
  assert.equal(run.status, 0, run.stderr);
  return YAML.parseAllDocuments(run.stdout).map((doc) => {
    assert.equal(doc.errors.length, 0, String(doc.errors[0]));
    return doc.toJSON();
  }).filter(Boolean);
}

function fails(chart, values, extra = []) {
  const run = render(chart, values, extra);
  assert.notEqual(run.status, 0, "the render should have failed");
  return run.stderr;
}

function find(objs, kind, name) {
  return objs.find((o) => o.kind === kind && o.metadata.name === name);
}

function names(objs) {
  return objs.map((o) => `${o.kind}/${o.metadata.name}`).sort();
}

const BASE = {
  config: {
    publicUrl: "https://skopos.example.com",
    oidc: { issuerUrl: "https://keycloak.example.com/realms/main", clientId: "skopos-web" },
  },
  oidcClientSecret: "client-secret-value",
};

const DEFAULT_CONFIG = {
  listen: "0.0.0.0:8080",
  publicUrl: "https://skopos.example.com",
  uiDir: "/usr/share/skopos/ui",
  oidc: {
    issuerUrl: "https://keycloak.example.com/realms/main",
    clientId: "skopos-web",
    clientSecretFile: "/etc/skopos/secrets/oidc-client-secret",
    scopes: ["openid", "profile", "email"],
    usernameClaim: "preferred_username",
    usernamePrefix: "oidc:",
    groupsClaim: "groups",
    groupsPrefix: "oidc:",
  },
  access: { signInGroups: [], adminGroups: [] },
  session: { cookieKeyFile: "/etc/skopos/secrets/cookie-key", idleMinutes: 30, maxHours: 10 },
  features: { nodeShell: true, secretValues: true, serviceAccountKubeconfig: false },
  credentials: { tokenLifetimeHours: 24 },
  limits: { clustersPerUser: 10, subscriptionsPerUser: 200, sessionsPerUser: 10 },
};

const unb64 = (text) => Buffer.from(text, "base64").toString("utf8");

// ---------------------------------------------------------------- skopos-web: configuration

t("skopos-web lints with the minimal values", () => {
  const run = helm(["lint", WEB], BASE);
  assert.equal(run.status, 0, run.stdout + run.stderr);
});

t("the ConfigMap is the values under config, with every default of the contract", () => {
  const objs = objects(WEB, BASE);
  const map = find(objs, "ConfigMap", `${FULL}-config`);
  assert.ok(map, names(objs).join(", "));
  assert.deepEqual(Object.keys(map.data), ["config.yaml"]);
  assert.deepEqual(YAML.parse(map.data["config.yaml"]), DEFAULT_CONFIG);
  assert.equal(map.metadata.namespace, NS);
});

t("a changed config value reaches the ConfigMap and the rest keeps its default", () => {
  const values = structuredClone(BASE);
  values.config.session = { idleMinutes: 5 };
  values.config.access = { adminGroups: ["oidc:platform-team"] };
  values.config.features = { serviceAccountKubeconfig: true };
  const map = find(objects(WEB, values), "ConfigMap", `${FULL}-config`);
  const config = YAML.parse(map.data["config.yaml"]);
  assert.equal(config.session.idleMinutes, 5);
  assert.equal(config.session.maxHours, 10);
  assert.deepEqual(config.access, { signInGroups: [], adminGroups: ["oidc:platform-team"] });
  assert.deepEqual(config.features, { nodeShell: true, secretValues: true, serviceAccountKubeconfig: true });
});

t("the three required config values are refused when empty", () => {
  for (const [key, mutate] of [
    ["publicUrl", (v) => { v.config.publicUrl = ""; }],
    ["issuerUrl", (v) => { v.config.oidc.issuerUrl = ""; }],
    ["clientId", (v) => { v.config.oidc.clientId = ""; }],
  ]) {
    const values = structuredClone(BASE);
    mutate(values);
    assert.match(fails(WEB, values), new RegExp(key), key);
  }
  // Nothing set at all: the defaults alone are not a working configuration.
  assert.match(fails(WEB, { oidcClientSecret: "x" }), /publicUrl/);
});

t("unknown keys and wrong types are refused", () => {
  const typo = structuredClone(BASE);
  typo.config.sesion = { idleMinutes: 5 };
  assert.match(fails(WEB, typo), /sesion/);

  const topLevel = structuredClone(BASE);
  topLevel.replicas = 3;
  assert.match(fails(WEB, topLevel), /replicas/);

  const wrongType = structuredClone(BASE);
  wrongType.replicaCount = "two";
  assert.match(fails(WEB, wrongType), /replicaCount/);

  const wrongNested = structuredClone(BASE);
  wrongNested.config.limits = { clustersPerUser: "ten" };
  assert.match(fails(WEB, wrongNested), /clustersPerUser/);

  const movedFile = structuredClone(BASE);
  movedFile.config.session = { cookieKeyFile: "/somewhere/else" };
  assert.match(fails(WEB, movedFile), /cookieKeyFile/);
});

// ---------------------------------------------------------------- skopos-web: the Secret

t("the Secret holds both keys; the client secret comes from the value", () => {
  const secret = find(objects(WEB, BASE), "Secret", `${FULL}-secrets`);
  assert.ok(secret);
  assert.deepEqual(Object.keys(secret.data).sort(), ["cookie-key", "oidc-client-secret"]);
  assert.equal(unb64(secret.data["oidc-client-secret"]), "client-secret-value");
});

t("cookie-key is generated: 64 hex characters, different on each render", () => {
  const first = unb64(find(objects(WEB, BASE), "Secret", `${FULL}-secrets`).data["cookie-key"]);
  const second = unb64(find(objects(WEB, BASE), "Secret", `${FULL}-secrets`).data["cookie-key"]);
  assert.match(first, /^[0-9a-f]{64}$/);
  assert.match(second, /^[0-9a-f]{64}$/);
  assert.notEqual(first, second);
});

t("cookieKey from the values is used as given; a malformed one is refused", () => {
  const key = "ab".repeat(32);
  const values = { ...BASE, cookieKey: key };
  assert.equal(unb64(find(objects(WEB, values), "Secret", `${FULL}-secrets`).data["cookie-key"]), key);
  assert.match(fails(WEB, { ...BASE, cookieKey: "not-hex" }), /cookieKey/);
});

t("the Secret template still looks the old Secret up, so an upgrade keeps the key", () => {
  // helm template has no cluster, so lookup returns nothing here and this cannot prove that
  // the key is kept. It only guards the call against deletion. The session proves the
  // behaviour with an install and an upgrade on the kind cluster.
  const source = fs.readFileSync(path.join(WEB, "templates", "secret.yaml"), "utf8");
  assert.match(source, /lookup "v1" "Secret" \.Release\.Namespace \$name/);
});

t("oidcClientSecret is required unless existingSecret is set, and then no Secret is rendered", () => {
  const { oidcClientSecret: _unused, ...withoutSecret } = BASE;
  assert.match(fails(WEB, withoutSecret), /oidcClientSecret/);
  const objs = objects(WEB, { ...withoutSecret, existingSecret: "my-secret" });
  assert.equal(find(objs, "Secret", `${FULL}-secrets`), undefined);
});

t("a Secret value never appears in the ConfigMap", () => {
  const map = find(objects(WEB, BASE), "ConfigMap", `${FULL}-config`);
  assert.doesNotMatch(JSON.stringify(map), /client-secret-value/);
});
