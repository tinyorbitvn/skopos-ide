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

// ---------------------------------------------------------------- skopos-web: the workload

const ALL_DEFAULT_OBJECTS = [
  `ConfigMap/${FULL}-config`,
  `NetworkPolicy/${FULL}`,
  `PodDisruptionBudget/${FULL}`,
  `Role/${FULL}`,
  `RoleBinding/${FULL}`,
  `Secret/${FULL}-secrets`,
  `Service/${FULL}`,
  `Service/${FULL}-peers`,
  `ServiceAccount/${FULL}`,
  `StatefulSet/${FULL}`,
].sort();

t("the default render has exactly the objects of the contract", () => {
  assert.deepEqual(names(objects(WEB, BASE)), ALL_DEFAULT_OBJECTS);
});

t("a release named after the chart gets the chart's name as the fullname", () => {
  const run = helm(["template", "skopos-web", WEB, "--namespace", NS], BASE);
  assert.equal(run.status, 0, run.stderr);
  const docs = YAML.parseAllDocuments(run.stdout).map((d) => d.toJSON()).filter(Boolean);
  assert.ok(find(docs, "StatefulSet", "skopos-web"));
  assert.ok(find(docs, "Service", "skopos-web-peers"));
});

t("the StatefulSet runs two replicas as a non-root user with a read-only root file system", () => {
  const sts = find(objects(WEB, BASE), "StatefulSet", FULL);
  assert.equal(sts.spec.replicas, 2);
  assert.equal(sts.spec.serviceName, `${FULL}-peers`);
  const pod = sts.spec.template.spec;
  assert.equal(pod.serviceAccountName, FULL);
  assert.equal(pod.securityContext.runAsNonRoot, true);
  assert.equal(pod.securityContext.seccompProfile.type, "RuntimeDefault");
  assert.equal(pod.containers.length, 1);
  const c = pod.containers[0];
  assert.equal(c.name, "skopos-web");
  assert.equal(c.image, "ghcr.io/tinyorbitvn/skopos-web:0.20.0");
  assert.equal(c.securityContext.readOnlyRootFilesystem, true);
  assert.equal(c.securityContext.allowPrivilegeEscalation, false);
  assert.deepEqual(c.securityContext.capabilities.drop, ["ALL"]);
  assert.deepEqual(c.ports, [{ name: "http", containerPort: 8080, protocol: "TCP" }]);
  assert.equal(c.livenessProbe.httpGet.path, "/healthz");
  assert.equal(c.livenessProbe.httpGet.port, "http");
  assert.equal(c.readinessProbe.httpGet.path, "/readyz");
  assert.equal(c.readinessProbe.httpGet.port, "http");
});

t("the pod gets the three environment variables, the config file, the secrets and /var/lib/skopos", () => {
  const sts = find(objects(WEB, BASE), "StatefulSet", FULL);
  const c = sts.spec.template.spec.containers[0];
  const env = Object.fromEntries(c.env.map((e) => [e.name, e]));
  assert.equal(env.SKOPOS_SERVER_CONFIG.value, "/etc/skopos/config.yaml");
  assert.equal(env.POD_NAME.valueFrom.fieldRef.fieldPath, "metadata.name");
  assert.equal(env.POD_NAMESPACE.valueFrom.fieldRef.fieldPath, "metadata.namespace");
  const mounts = Object.fromEntries(c.volumeMounts.map((m) => [m.mountPath, m]));
  assert.equal(mounts["/etc/skopos/config.yaml"].subPath, "config.yaml");
  assert.equal(mounts["/etc/skopos/config.yaml"].readOnly, true);
  assert.equal(mounts["/etc/skopos/secrets"].readOnly, true);
  assert.ok(mounts["/var/lib/skopos"]);
  const volumes = Object.fromEntries(sts.spec.template.spec.volumes.map((v) => [v.name, v]));
  assert.equal(volumes[mounts["/etc/skopos/config.yaml"].name].configMap.name, `${FULL}-config`);
  assert.equal(volumes[mounts["/etc/skopos/secrets"].name].secret.secretName, `${FULL}-secrets`);
  assert.deepEqual(volumes[mounts["/var/lib/skopos"].name].emptyDir, {});
});

t("existingSecret is the Secret the pods mount", () => {
  const { oidcClientSecret: _unused, ...rest } = BASE;
  const sts = find(objects(WEB, { ...rest, existingSecret: "mine" }), "StatefulSet", FULL);
  const secretVolumes = sts.spec.template.spec.volumes.filter((v) => v.secret);
  assert.deepEqual(secretVolumes.map((v) => v.secret.secretName), ["mine"]);
});

t("the pod template carries a checksum of the ConfigMap, so a config change restarts the pods", () => {
  const sts = find(objects(WEB, BASE), "StatefulSet", FULL);
  const first = sts.spec.template.metadata.annotations["checksum/config"];
  assert.match(first, /^[0-9a-f]{64}$/);
  const changed = structuredClone(BASE);
  changed.config.session = { idleMinutes: 7 };
  const other = find(objects(WEB, changed), "StatefulSet", FULL).spec.template.metadata.annotations["checksum/config"];
  assert.notEqual(first, other);
});

t("selector labels match the pod labels, and replicaCount, resources and podLabels pass through", () => {
  const values = { ...BASE, replicaCount: 3, podLabels: { team: "platform" }, resources: { requests: { cpu: "100m" } } };
  const sts = find(objects(WEB, values), "StatefulSet", FULL);
  assert.equal(sts.spec.replicas, 3);
  for (const [key, value] of Object.entries(sts.spec.selector.matchLabels)) {
    assert.equal(sts.spec.template.metadata.labels[key], value);
  }
  assert.equal(sts.spec.template.metadata.labels.team, "platform");
  assert.equal(sts.spec.template.spec.containers[0].resources.requests.cpu, "100m");
});

t("the Services: port 80 to http, and a headless one that publishes no unready address", () => {
  const objs = objects(WEB, BASE);
  const service = find(objs, "Service", FULL);
  assert.deepEqual(service.spec.ports, [{ name: "http", port: 80, targetPort: "http", protocol: "TCP" }]);
  const peers = find(objs, "Service", `${FULL}-peers`);
  assert.equal(peers.spec.clusterIP, "None");
  assert.equal(peers.spec.publishNotReadyAddresses, false);
  assert.deepEqual(peers.spec.selector, service.spec.selector);
});

t("the Role and RoleBinding give the pod what the registry and the peers need and no more", () => {
  const objs = objects(WEB, BASE);
  const role = find(objs, "Role", FULL);
  assert.deepEqual(role.rules, [
    {
      apiGroups: [""],
      resources: ["secrets", "configmaps"],
      verbs: ["get", "list", "watch", "create", "update", "patch", "delete"],
    },
    { apiGroups: ["discovery.k8s.io"], resources: ["endpointslices"], verbs: ["get", "list", "watch"] },
  ]);
  const binding = find(objs, "RoleBinding", FULL);
  assert.deepEqual(binding.roleRef, { apiGroup: "rbac.authorization.k8s.io", kind: "Role", name: FULL });
  assert.deepEqual(binding.subjects, [{ kind: "ServiceAccount", name: FULL, namespace: NS }]);
});

t("serviceAccount.annotations reach the ServiceAccount", () => {
  const values = { ...BASE, serviceAccount: { annotations: { "eks.amazonaws.com/role-arn": "arn:aws:iam::1:role/x" } } };
  const account = find(objects(WEB, values), "ServiceAccount", FULL);
  assert.equal(account.metadata.annotations["eks.amazonaws.com/role-arn"], "arn:aws:iam::1:role/x");
});

t("the PodDisruptionBudget allows one pod down and selects the chart's pods", () => {
  const objs = objects(WEB, BASE);
  const pdb = find(objs, "PodDisruptionBudget", FULL);
  assert.equal(pdb.apiVersion, "policy/v1");
  assert.equal(pdb.spec.maxUnavailable, 1);
  assert.deepEqual(pdb.spec.selector.matchLabels, find(objs, "StatefulSet", FULL).spec.selector.matchLabels);
});

t("the NetworkPolicy admits port 8080 from the chart's own pods and the listed namespaces", () => {
  const values = { ...BASE, networkPolicy: { ingressFrom: ["ingress-nginx", "gateway"] } };
  const objs = objects(WEB, values);
  const policy = find(objs, "NetworkPolicy", FULL);
  assert.deepEqual(policy.spec.policyTypes, ["Ingress"]);
  assert.deepEqual(policy.spec.podSelector.matchLabels, find(objs, "StatefulSet", FULL).spec.selector.matchLabels);
  assert.equal(policy.spec.ingress.length, 1);
  assert.deepEqual(policy.spec.ingress[0].ports, [{ protocol: "TCP", port: 8080 }]);
  const from = policy.spec.ingress[0].from;
  assert.deepEqual(from[0].podSelector.matchLabels, policy.spec.podSelector.matchLabels);
  assert.deepEqual(
    from.slice(1).map((peer) => peer.namespaceSelector.matchLabels["kubernetes.io/metadata.name"]),
    ["ingress-nginx", "gateway"],
  );
  const off = objects(WEB, { ...BASE, networkPolicy: { enabled: false } });
  assert.equal(find(off, "NetworkPolicy", FULL), undefined);
});

t("an Ingress is rendered only when enabled, needs a host, and keeps class, annotations and TLS", () => {
  assert.equal(find(objects(WEB, BASE), "Ingress", FULL), undefined);
  assert.match(fails(WEB, { ...BASE, ingress: { enabled: true } }), /ingress\.host/);
  const values = {
    ...BASE,
    ingress: {
      enabled: true,
      className: "nginx",
      host: "skopos.example.com",
      annotations: { "nginx.ingress.kubernetes.io/proxy-body-size": "8m" },
      tls: [{ hosts: ["skopos.example.com"], secretName: "skopos-tls" }],
    },
  };
  const ingress = find(objects(WEB, values), "Ingress", FULL);
  assert.equal(ingress.spec.ingressClassName, "nginx");
  assert.equal(ingress.metadata.annotations["nginx.ingress.kubernetes.io/proxy-body-size"], "8m");
  assert.deepEqual(ingress.spec.tls, [{ hosts: ["skopos.example.com"], secretName: "skopos-tls" }]);
  const rule = ingress.spec.rules[0];
  assert.equal(rule.host, "skopos.example.com");
  assert.deepEqual(rule.http.paths, [
    { path: "/", pathType: "Prefix", backend: { service: { name: FULL, port: { number: 80 } } } },
  ]);
});

t("an HTTPRoute is rendered only when enabled and needs a parent gateway", () => {
  assert.equal(find(objects(WEB, BASE), "HTTPRoute", FULL), undefined);
  assert.match(fails(WEB, { ...BASE, httpRoute: { enabled: true } }), /httpRoute\.parentRefs/);
  const values = {
    ...BASE,
    httpRoute: {
      enabled: true,
      hostnames: ["skopos.example.com"],
      parentRefs: [{ name: "shared-gateway", namespace: "gateways", sectionName: "https" }],
    },
  };
  const route = find(objects(WEB, values), "HTTPRoute", FULL);
  assert.equal(route.apiVersion, "gateway.networking.k8s.io/v1");
  assert.deepEqual(route.spec.hostnames, ["skopos.example.com"]);
  assert.deepEqual(route.spec.parentRefs, [{ name: "shared-gateway", namespace: "gateways", sectionName: "https" }]);
  assert.deepEqual(route.spec.rules, [
    {
      matches: [{ path: { type: "PathPrefix", value: "/" } }],
      backendRefs: [{ name: FULL, port: 80 }],
    },
  ]);
});

t("skopos-web still lints with every optional object on", () => {
  const values = {
    ...BASE,
    ingress: { enabled: true, host: "skopos.example.com" },
    httpRoute: { enabled: true, parentRefs: [{ name: "gw" }] },
  };
  const run = helm(["lint", WEB], values);
  assert.equal(run.status, 0, run.stdout + run.stderr);
});

// ---------------------------------------------------------------- skopos-web: clusters[]

const PEM = "-----BEGIN CERTIFICATE-----\nMIIBfake\n-----END CERTIFICATE-----";

const SA_ENTRY = {
  name: "prod",
  displayName: "Production EU",
  server: "https://10.0.0.1:6443",
  ca: PEM,
  token: "fake-token-value",
  credential: { kind: "serviceAccountToken" },
  groups: [{ name: "platform-team" }, { name: "team-a", namespaces: ["team-a", "team-a-staging"] }],
};

const AWS_ENTRY = {
  name: "prod-aws",
  credential: { kind: "aws", region: "eu-west-1", clusterName: "prod", roleArn: "arn:aws:iam::1:role/skopos" },
};

const withClusters = (...clusters) => ({ ...BASE, clusters });

t("no clusters entry renders no registry Secret", () => {
  assert.deepEqual(
    names(objects(WEB, BASE)).filter((n) => n.includes("skopos-cluster-")),
    [],
  );
});

t("a serviceAccountToken entry renders config.yaml, ca.crt and token, labelled as a cluster", () => {
  const secret = find(objects(WEB, withClusters(SA_ENTRY)), "Secret", "skopos-cluster-prod");
  assert.ok(secret);
  assert.equal(secret.metadata.namespace, NS);
  assert.equal(secret.metadata.labels["skopos-ide.app/kind"], "cluster");
  assert.equal(secret.metadata.annotations?.["skopos-ide.app/managed-by"], undefined);
  // Exactly these keys and no `data` map: the server keeps renewed tokens under `renewed-token`
  // in the live Secret, and an upgrade must never name or clear that key.
  assert.deepEqual(Object.keys(secret.stringData).sort(), ["ca.crt", "config.yaml", "token"]);
  assert.equal(secret.data, undefined);
  assert.equal(secret.stringData["ca.crt"].trim(), PEM);
  assert.equal(secret.stringData.token, "fake-token-value");
  assert.deepEqual(YAML.parse(secret.stringData["config.yaml"]), {
    displayName: "Production EU",
    server: "https://10.0.0.1:6443",
    credential: { kind: "serviceAccountToken" },
    groups: [
      { name: "platform-team", namespaces: [] },
      { name: "team-a", namespaces: ["team-a", "team-a-staging"] },
    ],
    features: {},
  });
});

t("a cloud entry renders config.yaml only, with its own identifiers and no server", () => {
  const secret = find(objects(WEB, withClusters(AWS_ENTRY)), "Secret", "skopos-cluster-prod-aws");
  assert.deepEqual(Object.keys(secret.stringData), ["config.yaml"]);
  assert.deepEqual(YAML.parse(secret.stringData["config.yaml"]), {
    displayName: "prod-aws",
    credential: { kind: "aws", region: "eu-west-1", clusterName: "prod", roleArn: "arn:aws:iam::1:role/skopos" },
    groups: [],
    features: {},
  });
});

t("proxyUrl and the per-cluster switches are written when set", () => {
  const entry = {
    ...AWS_ENTRY,
    proxyUrl: "http://proxy.internal:3128",
    features: { nodeShell: false },
  };
  const secret = find(objects(WEB, withClusters(entry)), "Secret", "skopos-cluster-prod-aws");
  const config = YAML.parse(secret.stringData["config.yaml"]);
  assert.equal(config.proxyUrl, "http://proxy.internal:3128");
  assert.deepEqual(config.features, { nodeShell: false });
});

t("every cloud kind and inCluster renders, each with its own fields", () => {
  const entries = [
    AWS_ENTRY,
    {
      name: "prod-azure",
      credential: { kind: "azure", subscriptionId: "sub-1", resourceGroup: "rg", clusterName: "aks", tenantId: "t-1" },
    },
    { name: "prod-gcp", credential: { kind: "gcp", project: "p", location: "europe-west1", clusterName: "gke" } },
    { name: "home", credential: { kind: "inCluster" } },
  ];
  const objs = objects(WEB, withClusters(...entries));
  assert.deepEqual(
    names(objs).filter((n) => n.includes("skopos-cluster-")),
    ["Secret/skopos-cluster-home", "Secret/skopos-cluster-prod-aws", "Secret/skopos-cluster-prod-azure", "Secret/skopos-cluster-prod-gcp"],
  );
});

t("a cloud entry that names server, ca or token fails and names the entry", () => {
  const extras = { server: "https://attacker.example.com", ca: PEM, token: "x" };
  for (const kind of ["aws", "azure", "gcp", "inCluster"]) {
    const credential = {
      aws: AWS_ENTRY.credential,
      azure: { kind: "azure", subscriptionId: "s", resourceGroup: "r", clusterName: "c" },
      gcp: { kind: "gcp", project: "p", location: "l", clusterName: "c" },
      inCluster: { kind: "inCluster" },
    }[kind];
    for (const [field, value] of Object.entries(extras)) {
      const stderr = fails(WEB, withClusters({ name: "prod-x", credential, [field]: value }));
      assert.match(stderr, /cluster "prod-x"/, `${kind} ${field}`);
      assert.match(stderr, new RegExp(`cannot set ${field}`), `${kind} ${field}`);
    }
  }
});

t("a serviceAccountToken entry needs server, ca and token", () => {
  for (const field of ["server", "ca", "token"]) {
    const entry = { ...SA_ENTRY };
    delete entry[field];
    const stderr = fails(WEB, withClusters(entry));
    assert.match(stderr, /cluster "prod"/);
    assert.match(stderr, new RegExp(`needs ${field}`));
  }
});

t("each kind needs its own fields and refuses another kind's", () => {
  const missing = fails(WEB, withClusters({ name: "a", credential: { kind: "aws", clusterName: "c" } }));
  assert.match(missing, /cluster "a"/);
  assert.match(missing, /needs credential\.region/);
  const foreign = fails(WEB, withClusters({ name: "g", credential: { kind: "gcp", project: "p", location: "l", clusterName: "c", region: "eu" } }));
  assert.match(foreign, /cluster "g"/);
  assert.match(foreign, /credential field region is not used by kind gcp/);
});

t("two entries with one name are refused", () => {
  const stderr = fails(WEB, withClusters(AWS_ENTRY, { ...AWS_ENTRY }));
  assert.match(stderr, /duplicate name "prod-aws"/);
});

t("a misspelled cluster field and a bad name are refused", () => {
  assert.match(fails(WEB, withClusters({ ...AWS_ENTRY, servr: "https://x" })), /servr/);
  assert.match(fails(WEB, withClusters({ ...AWS_ENTRY, name: "Prod_AWS" })), /name/);
  assert.match(fails(WEB, withClusters({ ...AWS_ENTRY, credential: { kind: "digitalocean" } })), /kind/);
});

t("skopos-web lints with one entry of each sort", () => {
  const run = helm(["lint", WEB], withClusters(SA_ENTRY, AWS_ENTRY));
  assert.equal(run.status, 0, run.stdout + run.stderr);
});

// ---------------------------------------------------------------- skopos-web-target

const TARGET_BASE = { groups: ["oidc:platform-team", "oidc:team-a"] };

t("skopos-web-target lints", () => {
  const run = helm(["lint", TARGET], TARGET_BASE);
  assert.equal(run.status, 0, run.stdout + run.stderr);
});

t("the serviceAccountToken kind renders all six objects", () => {
  assert.deepEqual(names(objects(TARGET, TARGET_BASE)), [
    "ClusterRole/skopos-web-impersonate",
    "ClusterRoleBinding/skopos-web-impersonate",
    "Namespace/skopos-web",
    "Role/skopos-web-token",
    "RoleBinding/skopos-web-token",
    "ServiceAccount/skopos-web",
  ]);
});

t("the ClusterRole impersonates any user and only the listed groups", () => {
  const role = find(objects(TARGET, TARGET_BASE), "ClusterRole", "skopos-web-impersonate");
  assert.deepEqual(role.rules, [
    { apiGroups: [""], resources: ["users"], verbs: ["impersonate"] },
    { apiGroups: [""], resources: ["groups"], verbs: ["impersonate"], resourceNames: ["oidc:platform-team", "oidc:team-a"] },
  ]);
});

t("a users list limits impersonation of users by name", () => {
  const values = { ...TARGET_BASE, users: ["oidc:alice", "oidc:bob"] };
  const role = find(objects(TARGET, values), "ClusterRole", "skopos-web-impersonate");
  assert.deepEqual(role.rules[0], {
    apiGroups: [""],
    resources: ["users"],
    verbs: ["impersonate"],
    resourceNames: ["oidc:alice", "oidc:bob"],
  });
});

t("the token Role lets the ServiceAccount create a token for itself only", () => {
  const objs = objects(TARGET, TARGET_BASE);
  const role = find(objs, "Role", "skopos-web-token");
  assert.equal(role.metadata.namespace, "skopos-web");
  assert.deepEqual(role.rules, [
    { apiGroups: [""], resources: ["serviceaccounts/token"], verbs: ["create"], resourceNames: ["skopos-web"] },
  ]);
  const binding = find(objs, "RoleBinding", "skopos-web-token");
  assert.equal(binding.metadata.namespace, "skopos-web");
  assert.deepEqual(binding.roleRef, { apiGroup: "rbac.authorization.k8s.io", kind: "Role", name: "skopos-web-token" });
  assert.deepEqual(binding.subjects, [{ kind: "ServiceAccount", name: "skopos-web", namespace: "skopos-web" }]);
});

t("the ClusterRoleBinding binds the impersonation role to the ServiceAccount", () => {
  const binding = find(objects(TARGET, TARGET_BASE), "ClusterRoleBinding", "skopos-web-impersonate");
  assert.deepEqual(binding.roleRef, { apiGroup: "rbac.authorization.k8s.io", kind: "ClusterRole", name: "skopos-web-impersonate" });
  assert.deepEqual(binding.subjects, [{ kind: "ServiceAccount", name: "skopos-web", namespace: "skopos-web" }]);
});

t("createNamespace false leaves the Namespace out and keeps the rest in skopos-web", () => {
  const objs = objects(TARGET, { ...TARGET_BASE, createNamespace: false });
  assert.equal(find(objs, "Namespace", "skopos-web"), undefined);
  assert.equal(find(objs, "ServiceAccount", "skopos-web").metadata.namespace, "skopos-web");
});

t("a cloud identity renders the ClusterRole and a ClusterRoleBinding to its subject only", () => {
  for (const kind of ["aws", "azure", "gcp", "inCluster"]) {
    for (const subject of [
      { kind: "User", name: "skopos-web" },
      { kind: "Group", name: "skopos-web-servers" },
    ]) {
      const objs = objects(TARGET, { ...TARGET_BASE, credential: { kind }, subject });
      assert.deepEqual(names(objs), [
        "ClusterRole/skopos-web-impersonate",
        "ClusterRoleBinding/skopos-web-impersonate",
      ], kind);
      const binding = find(objs, "ClusterRoleBinding", "skopos-web-impersonate");
      assert.deepEqual(binding.subjects, [
        { apiGroup: "rbac.authorization.k8s.io", kind: subject.kind, name: subject.name },
      ]);
    }
  }
});

t("a cloud identity needs a subject", () => {
  const stderr = fails(TARGET, { ...TARGET_BASE, credential: { kind: "aws" } });
  assert.match(stderr, /subject/);
  const half = fails(TARGET, { ...TARGET_BASE, credential: { kind: "gcp" }, subject: { kind: "User" } });
  assert.match(half, /subject/);
});

t("an empty groups list fails and names groups", () => {
  assert.match(fails(TARGET, {}), /groups/);
  assert.match(fails(TARGET, { groups: [] }), /groups/);
});

t("unknown keys and wrong types are refused", () => {
  assert.match(fails(TARGET, { ...TARGET_BASE, group: ["x"] }), /group/);
  assert.match(fails(TARGET, { ...TARGET_BASE, createNamespace: "yes" }), /createNamespace/);
  assert.match(fails(TARGET, { ...TARGET_BASE, credential: { kind: "digitalocean" } }), /kind/);
  assert.match(fails(TARGET, { ...TARGET_BASE, subject: { kind: "ServiceAccount", name: "x" } }), /kind/);
});

// ---------------------------------------------------------------- READMEs

// The dotted paths of the leaves of a parsed values file. A non-empty plain object is walked
// into; anything else (scalar, list, empty object) is a leaf.
function leafPaths(value, prefix = "") {
  const isObject = value !== null && typeof value === "object" && !Array.isArray(value);
  if (!isObject || Object.keys(value).length === 0) {
    return prefix === "" ? [] : [prefix];
  }
  return Object.entries(value).flatMap(([key, child]) => leafPaths(child, prefix === "" ? key : `${prefix}.${key}`));
}

for (const [label, dir] of [["skopos-web", WEB], ["skopos-web-target", TARGET]]) {
  test(`the ${label} README lists every value of values.yaml`, () => {
    const values = YAML.parse(fs.readFileSync(path.join(dir, "values.yaml"), "utf8"));
    const readme = fs.readFileSync(path.join(dir, "README.md"), "utf8");
    const missing = leafPaths(values).filter((leaf) => !readme.includes(`\`${leaf}\``));
    assert.deepEqual(missing, []);
  });
}
