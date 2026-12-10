import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { startFakeKube } from "./fakekube";

const REPO = path.resolve(__dirname, "..", "..");
const EXE = process.platform === "win32" ? ".exe" : "";
const BINARY = path.join(REPO, "target", "debug", `skopos-fakecloud${EXE}`);

/** What the fake portal and the fake `aws` know. */
export const CLOUD = {
  session: "corp",
  startUrl: "https://corp.awsapps.com/start",
  region: "us-east-1",
  accountId: "111122223333",
  accountName: "Prod",
  role: "ReadOnly",
  /** The name the wizard suggests for that account and role. */
  profile: "Prod-ReadOnly",
  cluster: "web",
  context: "Prod-ReadOnly/web",
};

/** What the fake `az` knows. */
export const AZURE = {
  subscription: "0b1f6471-1bf0-4dda-aec3-111122223333",
  subscriptionName: "Prod Subscription",
  tenant: "00000000-0000-0000-0000-0000000000cc",
  account: "dev@example.com",
  resourceGroup: "rg-web",
  cluster: "aks-web",
  location: "eastus",
  /** The cluster's identity in core: its resource id in lowercase. */
  identity:
    "/subscriptions/0b1f6471-1bf0-4dda-aec3-111122223333/resourcegroups/rg-web/providers/microsoft.containerservice/managedclusters/aks-web",
  /** The default context name: the subscription's segment, then the cluster. */
  context: "Prod-Subscription/aks-web",
};

/** What the fake `gcloud` knows. */
export const GCP = {
  /** The configuration the wizard picks; `default` is the active one. */
  configuration: "work",
  account: "dev@example.com",
  project: "my-proj",
  projectName: "My project",
  cluster: "gke-web",
  location: "us-central1",
  /** The cluster's identity in core. */
  identity: "projects/my-proj/locations/us-central1/clusters/gke-web",
  /** The default context name: the configuration, then the cluster. */
  context: "work/gke-web",
};

const ACCESS_TOKEN = "fake-access-token";

/** The folder of the fake `aws`, which the spec reads from the inherited environment. */
export function cloudDir(): string {
  return process.env.SKOPOS_E2E_CLOUD_PATH as string;
}

/** Present while the fake `aws` is signed in: `aws eks get-token` fails without it. */
export function signedInMarker(): string {
  return path.join(cloudDir(), "signed-in");
}

/** Present while the fake `gcloud` is signed in: the plugin's token fails without it. */
export function gcloudSignedInMarker(): string {
  return path.join(cloudDir(), "gcloud-signed-in");
}

/** The IAM Identity Center portal API, as much as the wizard asks of it. */
async function startFakePortal(): Promise<{ url: string; stop(): Promise<void> }> {
  const server = http.createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const send = (status: number, body: unknown) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(body));
    };
    if (req.headers["x-amz-sso_bearer_token"] !== ACCESS_TOKEN) {
      send(401, { message: "Session token not found or invalid" });
    } else if (url.pathname === "/assignment/accounts") {
      send(200, {
        accountList: [
          {
            accountId: CLOUD.accountId,
            accountName: CLOUD.accountName,
            emailAddress: "prod@example.com",
          },
        ],
      });
    } else if (
      url.pathname === "/assignment/roles" &&
      url.searchParams.get("account_id") === CLOUD.accountId
    ) {
      send(200, { roleList: [{ roleName: CLOUD.role, accountId: CLOUD.accountId }] });
    } else {
      send(404, { message: "Not found" });
    }
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as AddressInfo;
  return {
    url: `http://127.0.0.1:${port}`,
    stop: () => new Promise<void>((resolve) => server.close(() => resolve())),
  };
}

/** The fake `aws`'s rules (Task 2's format). `server` is the fakekube the clusters point at. */
function rules(server: string, marker: string): unknown[] {
  const key = crypto.createHash("sha1").update(CLOUD.session).digest("hex");
  const token = JSON.stringify({
    startUrl: CLOUD.startUrl,
    region: CLOUD.region,
    accessToken: ACCESS_TOKEN,
    expiresAt: "2099-01-01T00:00:00Z",
  });
  const arn = "arn:aws:eks:{{arg:--region}}:111122223333:cluster/{{arg:--name}}";
  const kubeconfig = [
    "apiVersion: v1",
    "kind: Config",
    "clusters:",
    `- name: '${arn}'`,
    "  cluster:",
    `    server: ${server}`,
    "contexts:",
    "- name: '{{arg:--alias}}'",
    "  context:",
    `    cluster: '${arn}'`,
    `    user: '${arn}'`,
    "current-context: '{{arg:--alias}}'",
    "users:",
    `- name: '${arn}'`,
    "  user:",
    "    exec:",
    "      apiVersion: client.authentication.k8s.io/v1beta1",
    "      command: '{{self}}'",
    "      args: [--region, '{{arg:--region}}', eks, get-token, --cluster-name, '{{arg:--name}}', --output, json]",
    "      env:",
    "      - name: AWS_PROFILE",
    "        value: '{{arg:--profile}}'",
    "",
  ].join("\n");
  const credential = JSON.stringify({
    apiVersion: "client.authentication.k8s.io/v1beta1",
    kind: "ExecCredential",
    status: { token: "fake-token", expirationTimestamp: "2099-01-01T00:00:00Z" },
  });
  return [
    { tool: "aws", args: ["--version"], stdout: "aws-cli/2.34.13 Python/3.14.3 Linux/6.8.0\n" },
    { tool: "aws", args: ["configure", "set"], builtin: "awsConfigureSet" },
    {
      tool: "aws",
      args: ["sso", "login"],
      stdout: `Successfully logged into Start URL: ${CLOUD.startUrl}\n`,
      writeFiles: [
        { path: `~/.aws/sso/cache/${key}.json`, content: token },
        { path: marker, content: "" },
      ],
    },
    {
      tool: "aws",
      args: ["ec2", "describe-regions"],
      stdout: JSON.stringify({ Regions: [{ RegionName: "eu-west-1" }, { RegionName: "us-east-1" }] }),
    },
    {
      tool: "aws",
      args: ["eks", "list-clusters", "--profile", CLOUD.profile, "--region", CLOUD.region],
      stdout: JSON.stringify({ clusters: [CLOUD.cluster] }),
    },
    { tool: "aws", args: ["eks", "list-clusters"], stdout: JSON.stringify({ clusters: [] }) },
    {
      tool: "aws",
      args: ["eks", "update-kubeconfig"],
      kubeconfig,
      stdout: "Added new context {{arg:--alias}}\n",
    },
    { tool: "aws", args: ["--region"], ifFile: marker, stdout: `${credential}\n` },
    {
      tool: "aws",
      args: ["--region"],
      stderr: "Error when retrieving token from sso: Token has expired and refresh failed\n",
      exit: 255,
    },
  ];
}

/**
 * The fake `az` and `kubelogin`'s rules. `marker` appears once `az login` ran. The AKS user is
 * a device-code kubelogin entry, which the fake `kubelogin convert-kubeconfig` turns into an
 * `azurecli` entry that runs the fake itself.
 */
function azureRules(server: string, marker: string): unknown[] {
  const user = { name: AZURE.account, type: "user" };
  const subscription = {
    id: AZURE.subscription,
    name: AZURE.subscriptionName,
    tenantId: AZURE.tenant,
    isDefault: true,
    state: "Enabled",
    user,
  };
  const cluster = {
    name: AZURE.cluster,
    resourceGroup: AZURE.resourceGroup,
    location: AZURE.location,
    id: `/subscriptions/${AZURE.subscription}/resourceGroups/${AZURE.resourceGroup}/providers/Microsoft.ContainerService/managedClusters/${AZURE.cluster}`,
  };
  const kubeconfig = (command: string, login: string) =>
    [
      "apiVersion: v1",
      "kind: Config",
      "clusters:",
      `- name: ${AZURE.cluster}`,
      "  cluster:",
      `    server: ${server}`,
      "contexts:",
      `- name: ${AZURE.cluster}`,
      "  context:",
      `    cluster: ${AZURE.cluster}`,
      "    user: u",
      `current-context: ${AZURE.cluster}`,
      "users:",
      "- name: u",
      "  user:",
      "    exec:",
      "      apiVersion: client.authentication.k8s.io/v1beta1",
      `      command: '${command}'`,
      `      args: [get-token, --login, ${login}, --server-id, 00000000-0000-0000-0000-0000000000aa]`,
      "",
    ].join("\n");
  const credential = JSON.stringify({
    apiVersion: "client.authentication.k8s.io/v1beta1",
    kind: "ExecCredential",
    status: { token: "fake-token", expirationTimestamp: "2099-01-01T00:00:00Z" },
  });
  const version = {
    "azure-cli": "2.80.0",
    "azure-cli-core": "2.80.0",
    "azure-cli-telemetry": "1.1.0",
    extensions: {},
  };
  return [
    { tool: "az", args: ["version"], stdout: `${JSON.stringify(version)}\n` },
    {
      tool: "az",
      args: ["account", "show"],
      ifFile: marker,
      stdout: `${JSON.stringify({ id: AZURE.subscription, user })}\n`,
    },
    {
      tool: "az",
      args: ["account", "show"],
      stderr: "Please run 'az login' to setup account.\n",
      exit: 1,
    },
    {
      tool: "az",
      args: ["login"],
      stdout: "Signed in to the fake tenant.\n",
      writeFiles: [{ path: marker, content: "" }],
    },
    { tool: "az", args: ["account", "list"], stdout: `${JSON.stringify([subscription])}\n` },
    { tool: "az", args: ["aks", "list"], stdout: `${JSON.stringify([cluster])}\n` },
    {
      tool: "az",
      args: ["aks", "get-credentials"],
      kubeconfig: kubeconfig("kubelogin", "devicecode"),
    },
    {
      tool: "kubelogin",
      args: ["--version"],
      stdout: "kubelogin version \ngit hash: v0.2.10/0123abc\nGo version: go1.24.0\n",
    },
    {
      tool: "kubelogin",
      args: ["convert-kubeconfig"],
      kubeconfig: kubeconfig("{{self}}", "azurecli"),
    },
    { tool: "kubelogin", args: ["get-token"], stdout: `${credential}\n` },
  ];
}

/**
 * The fake `gcloud` and `gke-gcloud-auth-plugin`'s rules. `marker` appears once
 * `gcloud auth login` ran. get-credentials writes the user as gcloud does, with the plugin by
 * absolute path; the plugin (the `gkePlugin` builtin) asks the fake `gcloud` for the pinned
 * account's token, which it gives only while signed in.
 */
function gcpRules(server: string, plugin: string, marker: string): unknown[] {
  const user = `gke_${GCP.project}_${GCP.location}_${GCP.cluster}`;
  const configurations = [
    {
      is_active: true,
      name: "default",
      properties: { core: { account: null, project: null } },
    },
    {
      is_active: false,
      name: GCP.configuration,
      properties: { core: { account: GCP.account, project: GCP.project } },
    },
  ];
  const kubeconfig = [
    "apiVersion: v1",
    "kind: Config",
    "clusters:",
    `- name: ${user}`,
    "  cluster:",
    `    server: ${server}`,
    "contexts:",
    `- name: ${user}`,
    "  context:",
    `    cluster: ${user}`,
    `    user: ${user}`,
    `current-context: ${user}`,
    "users:",
    `- name: ${user}`,
    "  user:",
    "    exec:",
    "      apiVersion: client.authentication.k8s.io/v1beta1",
    `      command: '${plugin}'`,
    "      installHint: Install gke-gcloud-auth-plugin for use with kubectl",
    "      provideClusterInfo: true",
    "",
  ].join("\n");
  const token = {
    credential: { access_token: "fake-token", token_expiry: "2099-01-01T00:00:00Z" },
  };
  return [
    {
      tool: "gcloud",
      args: ["version", "--format=json"],
      stdout: `${JSON.stringify({ "Google Cloud SDK": "589.0.0", core: "2026.10.09" })}\n`,
    },
    {
      tool: "gcloud",
      args: ["config", "configurations", "list"],
      stdout: `${JSON.stringify(configurations)}\n`,
    },
    {
      tool: "gcloud",
      args: ["auth", "login"],
      stderr: `You are now logged in as [${GCP.account}].\n`,
      writeFiles: [{ path: marker, content: "" }],
    },
    {
      tool: "gcloud",
      args: ["auth", "list"],
      ifFile: marker,
      stdout: `${JSON.stringify([{ account: GCP.account, status: "ACTIVE" }])}\n`,
    },
    { tool: "gcloud", args: ["auth", "list"], stdout: "[]\n" },
    {
      tool: "gcloud",
      args: ["projects", "list"],
      stdout: `${JSON.stringify([
        { projectId: GCP.project, name: GCP.projectName, lifecycleState: "ACTIVE" },
      ])}\n`,
    },
    {
      tool: "gcloud",
      args: ["container", "clusters", "list"],
      stdout: `${JSON.stringify([
        { name: GCP.cluster, location: GCP.location, zone: GCP.location, status: "RUNNING" },
      ])}\n`,
    },
    { tool: "gcloud", args: ["container", "clusters", "get-credentials"], kubeconfig },
    {
      tool: "gcloud",
      args: ["config", "config-helper", "--format=json", `--account=${GCP.account}`],
      ifFile: marker,
      stdout: `${JSON.stringify(token)}\n`,
    },
    {
      tool: "gcloud",
      args: ["config", "config-helper"],
      stderr:
        "ERROR: (gcloud.config.config-helper) There was a problem refreshing your current auth tokens: Reauthentication failed. cannot prompt during non-interactive execution.\n",
      exit: 1,
    },
    {
      tool: "gke-gcloud-auth-plugin",
      args: ["--version"],
      stdout: "Kubernetes v0.5.10\n",
    },
    { tool: "gke-gcloud-auth-plugin", builtin: "gkePlugin" },
  ];
}

/** The developer's own cloud settings, which must not reach the app. */
const FOREIGN_ENV = [
  "AWS_CONFIG_FILE",
  "AWS_PROFILE",
  "AWS_DEFAULT_PROFILE",
  "AZURE_CONFIG_DIR",
  "CLOUDSDK_CONFIG",
  "CLOUDSDK_ACTIVE_CONFIG_NAME",
  "CLOUDSDK_CORE_ACCOUNT",
  "CLOUDSDK_CORE_PROJECT",
  "CLOUDSDK_AUTH_ACCESS_TOKEN",
];

/**
 * A fake `aws`, `az`, `kubelogin`, `gcloud` and `gke-gcloud-auth-plugin` (copies of skopos-fakecloud)
 * in their own folder, a fake portal and a fakekube for the clusters. The app finds them through the e2e hooks it reads
 * from the environment.
 */
export async function startCloudFixture() {
  if (!fs.existsSync(BINARY)) {
    throw new Error(
      `${BINARY} is missing; run cargo build -p skopos-core --bin skopos-fakecloud`,
    );
  }
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "skopos-e2e-cloud-"));
  const bin = path.join(root, "bin");
  fs.mkdirSync(bin);
  for (const tool of ["aws", "az", "kubelogin", "gcloud", "gke-gcloud-auth-plugin"]) {
    const copy = path.join(bin, `${tool}${EXE}`);
    fs.copyFileSync(BINARY, copy);
    fs.chmodSync(copy, 0o755);
  }
  const azure = path.join(root, "azure");
  const gcloud = path.join(root, "gcloud");
  const kube = await startFakeKube({ kubeconfigPath: path.join(root, "fake"), context: "fake" });
  const portal = await startFakePortal();
  fs.writeFileSync(
    path.join(bin, "fakecloud.json"),
    JSON.stringify({
      rules: [
        ...rules(kube.url, path.join(bin, "signed-in")),
        ...azureRules(kube.url, path.join(bin, "az-signed-in")),
        ...gcpRules(
          kube.url,
          path.join(bin, `gke-gcloud-auth-plugin${EXE}`),
          path.join(bin, "gcloud-signed-in"),
        ),
      ],
    }),
  );
  // The developer's own cloud settings must not reach the app.
  for (const name of FOREIGN_ENV) delete process.env[name];
  // The app inherits these from the launcher, which starts it next, and so does the spec.
  process.env.SKOPOS_E2E_CLOUD_PATH = bin;
  process.env.SKOPOS_E2E_AWS_PORTAL = portal.url;
  process.env.SKOPOS_E2E_AZURE_CONFIG_DIR = azure;
  process.env.SKOPOS_E2E_GCLOUD_CONFIG_DIR = gcloud;
  return {
    kubeconfigs: {},
    async stop() {
      delete process.env.SKOPOS_E2E_CLOUD_PATH;
      delete process.env.SKOPOS_E2E_AWS_PORTAL;
      delete process.env.SKOPOS_E2E_AZURE_CONFIG_DIR;
      delete process.env.SKOPOS_E2E_GCLOUD_CONFIG_DIR;
      await portal.stop();
      await kube.stop();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
    },
  };
}
