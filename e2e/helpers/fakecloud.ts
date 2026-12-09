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

const ACCESS_TOKEN = "fake-access-token";

/** The folder of the fake `aws`, which the spec reads from the inherited environment. */
export function cloudDir(): string {
  return process.env.SKOPOS_E2E_CLOUD_PATH as string;
}

/** Present while the fake `aws` is signed in: `aws eks get-token` fails without it. */
export function signedInMarker(): string {
  return path.join(cloudDir(), "signed-in");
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
 * A fake `aws` (a copy of skopos-fakecloud) in its own folder, a fake portal and a fakekube
 * for the clusters. The app finds them through the e2e hooks it reads from the environment.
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
  const aws = path.join(bin, `aws${EXE}`);
  fs.copyFileSync(BINARY, aws);
  fs.chmodSync(aws, 0o755);
  const kube = await startFakeKube({ kubeconfigPath: path.join(root, "fake"), context: "fake" });
  const portal = await startFakePortal();
  fs.writeFileSync(
    path.join(bin, "fakecloud.json"),
    JSON.stringify({ rules: rules(kube.url, path.join(bin, "signed-in")) }),
  );
  // The developer's own AWS settings must not reach the app.
  for (const name of ["AWS_CONFIG_FILE", "AWS_PROFILE", "AWS_DEFAULT_PROFILE"]) {
    delete process.env[name];
  }
  // The app inherits these from the launcher, which starts it next, and so does the spec.
  process.env.SKOPOS_E2E_CLOUD_PATH = bin;
  process.env.SKOPOS_E2E_AWS_PORTAL = portal.url;
  return {
    kubeconfigs: {},
    async stop() {
      delete process.env.SKOPOS_E2E_CLOUD_PATH;
      delete process.env.SKOPOS_E2E_AWS_PORTAL;
      await portal.stop();
      await kube.stop();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
    },
  };
}
