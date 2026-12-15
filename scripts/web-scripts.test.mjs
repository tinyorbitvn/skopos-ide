import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SCRIPTS = path.join(ROOT, "scripts");
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), "utf8");
// On Windows `bash` may be WSL's; these scripts run on Linux and macOS.
const noBash = process.platform === "win32" && "runs bash on Linux and macOS only";

const YAML = createRequire(path.join(ROOT, "ui", "package.json"))("yaml");

// Helm gets its own folders and an empty kubeconfig, so nothing in the home folder is read
// or written and no cluster can be reached (as in scripts/charts.test.mjs).
fs.mkdirSync(path.join(ROOT, "tmp"), { recursive: true });
const SCRATCH = fs.mkdtempSync(path.join(ROOT, "tmp", "web-scripts-"));
process.on("exit", () => fs.rmSync(SCRATCH, { recursive: true, force: true }));
const HELM = process.env.HELM || "helm";
const EMPTY_KUBECONFIG = path.join(SCRATCH, "kubeconfig");
fs.writeFileSync(EMPTY_KUBECONFIG, "apiVersion: v1\nkind: Config\n");
const HELM_ENV = {
  ...process.env,
  HELM_CACHE_HOME: path.join(SCRATCH, "helm", "cache"),
  HELM_CONFIG_HOME: path.join(SCRATCH, "helm", "config"),
  HELM_DATA_HOME: path.join(SCRATCH, "helm", "data"),
  KUBECONFIG: EMPTY_KUBECONFIG,
};
const noHelm =
  spawnSync(HELM, ["version", "--short"], { encoding: "utf8", env: HELM_ENV }).status === 0
    ? false
    : `no working Helm: set HELM to the program or put helm on PATH (tried "${HELM}")`;

/** The groups scripts/web-kind-up.sh installs the target chart with. */
function kindGroups() {
  const match = read("scripts/web-kind-up.sh").match(/^groups='([^']*)'$/m);
  assert.ok(match, "web-kind-up.sh sets groups");
  return match[1].split(",");
}

/** Every `scripts/web-*.sh`, by file name. */
function webScripts() {
  return fs
    .readdirSync(SCRIPTS)
    .filter((name) => /^web-.+\.sh$/.test(name))
    .sort();
}

/** A script's command lines: comments and blank lines dropped, `\` continuations joined. */
function commandLines(text) {
  const lines = [];
  let current = "";
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) continue;
    if (line.endsWith("\\")) {
      current += `${line.slice(0, -1).trim()} `;
      continue;
    }
    lines.push(current + line);
    current = "";
  }
  return lines;
}

/** The recipe lines of `target` in the Makefile, without their leading tab. */
function makeRecipe(target) {
  const lines = read("Makefile").split("\n");
  const start = lines.findIndex((line) => line === `${target}:` || line.startsWith(`${target}: `));
  assert.ok(start >= 0, `the Makefile has a target ${target}`);
  const recipe = [];
  for (const line of lines.slice(start + 1)) {
    if (!line.startsWith("\t")) break;
    recipe.push(line.slice(1));
  }
  return recipe;
}

/** The commands of one command line, split where a new command starts. */
function commands(line) {
  return line.split(/\|\||&&|[|;]|\$\(|`/).map((part) => part.trim().replace(/^[({]\s*/, "").replace(/^exec\s+/, ""));
}

test("every web script starts with bash's shebang and strict mode, and is executable", () => {
  assert.ok(webScripts().length > 0);
  for (const name of webScripts()) {
    const text = read(`scripts/${name}`);
    assert.ok(text.startsWith("#!/usr/bin/env bash\n"), `${name}: shebang`);
    // commandLines drops the shebang with the comments, so strict mode is the first command.
    assert.equal(commandLines(text)[0], "set -euo pipefail", `${name}: set -euo pipefail comes first`);
    const staged = spawnSync("git", ["ls-files", "-s", "--", `scripts/${name}`], { cwd: ROOT, encoding: "utf8" }).stdout;
    if (staged !== "") assert.match(staged, /^100755 /, `${name}: git records it as executable`);
    if (process.platform !== "win32") {
      assert.ok(fs.statSync(path.join(SCRIPTS, name)).mode & 0o100, `${name} has its exec bit`);
    }
  }
});

test("every web script parses, and only with what bash 3.2 has", { skip: noBash }, () => {
  for (const name of webScripts()) {
    const run = spawnSync("bash", ["-n", path.join(SCRIPTS, name)], { encoding: "utf8" });
    assert.equal(run.status, 0, `${name}: ${run.stderr}`);
    assert.doesNotMatch(read(`scripts/${name}`), /\bwait -n\b|\bmapfile\b|\breadarray\b|declare -A|\$\{[A-Za-z_]+(,,|\^\^)\}/, name);
  }
});

test("web scripts reach a cluster only through e2e/.tmp/kubeconfig", () => {
  for (const name of webScripts()) {
    const text = read(`scripts/${name}`);
    assert.doesNotMatch(text, /\.kube\b|KUBECONFIG/, `${name} names a kubeconfig other than e2e/.tmp/kubeconfig`);
    const calls = commandLines(text)
      .flatMap(commands)
      .filter((command) => /^(kubectl|helm)\s/.test(command));
    for (const call of calls) assert.ok(call.includes('--kubeconfig "$config"'), `${name}: ${call}`);
    if (calls.length > 0) assert.match(text, /^\s*config=e2e\/\.tmp\/kubeconfig$/m, name);
  }
});

test("the smoke check runs the image as the chart does", () => {
  const smoke = read("scripts/web-image-smoke.sh");
  const statefulset = read("deploy/charts/skopos-web/templates/statefulset.yaml");
  const mounts = [...statefulset.matchAll(/^ +mountPath: (\S+)$/gm)].map((match) => match[1]);
  assert.deepEqual(mounts.sort(), ["/etc/skopos/config.yaml", "/etc/skopos/secrets", "/var/lib/skopos"]);
  assert.ok(smoke.includes("dst=/etc/skopos/config.yaml,readonly"), "the config file");
  assert.ok(smoke.includes("dst=/etc/skopos/secrets,readonly"), "the secrets folder");
  assert.ok(smoke.includes("--tmpfs /var/lib/skopos:uid=65532,gid=65532,mode=0700"), "the state folder");
  for (const flag of ["--pull=never", "--read-only", "--cap-drop ALL", "--security-opt no-new-privileges", "-p 127.0.0.1::8080"]) {
    assert.ok(smoke.includes(flag), flag);
  }
  const secrets = [...read("crates/skopos-server/src/config.rs").matchAll(/"\/etc\/skopos\/secrets\/([a-z-]+)"/g)].map((match) => match[1]);
  for (const file of new Set(secrets)) assert.ok(smoke.includes(`"$dir/secrets/${file}"`), `the secret ${file}`);
  assert.match(smoke, /^image="\$\{1:-skopos-web:dev\}"$/m);
  assert.match(smoke, /^trap cleanup EXIT$/m);
  assert.ok(smoke.includes('[ "$user" = "65532:65532" ]'), "the image's user");
  assert.ok(smoke.includes("/etc/ssl/certs/ca-certificates.crt"), "the CA bundle");
});

test("make web-image builds skopos-web:dev from the image's Dockerfile", () => {
  assert.deepEqual(makeRecipe("web-image"), ["docker buildx build --load --file deploy/image/Dockerfile --tag skopos-web:dev ."]);
  assert.match(read("Makefile"), /^\.PHONY: .*\bweb-image\b/m);
});

test("web-kind-up installs the target chart with groups that carry the server's default prefix", () => {
  const prefix = read("crates/skopos-server/src/config.rs").match(/fn default_prefix\(\) -> String \{\s*"([^"]*)"\.to_string\(\)/)[1];
  assert.equal(prefix, "oidc:");
  assert.ok(kindGroups().length > 0);
  for (const group of kindGroups()) {
    assert.ok(group.startsWith(prefix), group);
    assert.doesNotMatch(group.slice(prefix.length), /system:|[\s{}'"]/, group);
  }
  assert.ok(
    commandLines(read("scripts/web-kind-up.sh")).includes(
      'helm upgrade --install skopos-web-target deploy/charts/skopos-web-target --kubeconfig "$config" --namespace default --set "groups={$groups}" >/dev/null',
    ),
  );
});

test("the target chart lets the server impersonate any user and exactly web-kind-up's groups", { skip: noHelm }, () => {
  const run = spawnSync(
    HELM,
    ["template", "skopos-web-target", "deploy/charts/skopos-web-target", "--namespace", "default", "--set", `groups={${kindGroups().join(",")}}`],
    { cwd: ROOT, encoding: "utf8", env: HELM_ENV },
  );
  assert.equal(run.status, 0, run.stderr);
  const objects = YAML.parseAllDocuments(run.stdout).map((doc) => doc.toJSON()).filter(Boolean);
  const role = objects.find((object) => object.kind === "ClusterRole");
  assert.ok(role, "a ClusterRole");
  const groups = role.rules.find((rule) => rule.resources.includes("groups"));
  assert.deepEqual(groups.resourceNames, kindGroups());
  const users = role.rules.find((rule) => rule.resources.includes("users"));
  assert.equal(users.resourceNames, undefined, "any user may be impersonated");
  const account = objects.find((object) => object.kind === "ServiceAccount");
  assert.deepEqual([account.metadata.namespace, account.metadata.name], ["skopos-web", "skopos-web"]);
});

test("make test-kind installs the target chart right after it makes the kind cluster", () => {
  assert.deepEqual(makeRecipe("test-kind").slice(0, 2), ["scripts/kind-up.sh", "scripts/web-kind-up.sh"]);
});

test("the kind tests' groups are web-kind-up's, and the outsider is left out", () => {
  const cluster = read("crates/skopos-server/tests/kind_web/cluster.rs");
  const constant = (name) => {
    const match = cluster.match(new RegExp(`^pub const ${name}: &str = "([^"]+)";$`, "m"));
    assert.ok(match, `cluster.rs has ${name}`);
    return match[1];
  };
  const prefix = constant("PREFIX");
  assert.ok(kindGroups().includes(prefix + constant("VIEWERS")));
  assert.ok(kindGroups().includes(prefix + constant("NOBODY")));
  assert.ok(!kindGroups().includes(prefix + constant("OUTSIDER")));
});

test("make test-kind runs the kind_web tests last, one at a time", () => {
  assert.equal(makeRecipe("test-kind").at(-1), "cargo test -p skopos-server --test kind_web -- --ignored --test-threads=1");
});

/** Runs one function of scripts/web-dev.sh (sourced, so main does not run) and parses its YAML. */
function devConfig(call) {
  const run = spawnSync("bash", ["-c", `source scripts/web-dev.sh && ${call}`], { cwd: ROOT, encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  return YAML.parse(run.stdout);
}

test("web-dev's server config is one origin on localhost, with the fake provider's client", { skip: noBash }, () => {
  const config = devConfig("server_config /dev-dir 18080 http://127.0.0.1:9999 /repo/ui/dist-web");
  assert.equal(config.listen, "127.0.0.1:18080");
  const origin = new URL(config.publicUrl);
  assert.deepEqual([origin.protocol, origin.hostname, origin.port, origin.pathname], ["http:", "localhost", "18080", "/"]);
  const outDir = read("ui/vite.config.ts").match(/outDir: web \? "([^"]+)"/)[1];
  assert.equal(config.uiDir, `/repo/ui/${outDir}`);
  const fake = read("crates/skopos-fakeoidc/src/lib.rs");
  const fakeConstant = (name) => fake.match(new RegExp(`^pub const ${name}: &str = "([^"]+)";$`, "m"))[1];
  assert.deepEqual(config.oidc, {
    issuerUrl: "http://127.0.0.1:9999",
    clientId: fakeConstant("CLIENT_ID"),
    clientSecretFile: "/dev-dir/secrets/oidc-client-secret",
  });
  assert.deepEqual(config.session, { cookieKeyFile: "/dev-dir/secrets/cookie-key" });
  assert.ok(read("scripts/web-dev.sh").includes(`printf '%s\\n' ${fakeConstant("CLIENT_SECRET")} > "$dir/secrets/oidc-client-secret"`));
});

test("web-dev's registry entry is the kind cluster for its group, which web-kind-up lists", { skip: noBash }, () => {
  const entry = devConfig("entry_config https://127.0.0.1:6443");
  assert.deepEqual(entry, {
    displayName: "kind",
    server: "https://127.0.0.1:6443",
    credential: { kind: "serviceAccountToken" },
    groups: [{ name: "skopos-dev" }],
  });
  assert.ok(kindGroups().includes("oidc:skopos-dev"));
  const script = read("scripts/web-dev.sh");
  assert.match(script, /^dev_group=skopos-dev$/m);
  assert.ok(script.includes('--group="oidc:$dev_group"'), "the developer's ClusterRoleBinding names the prefixed group");
  const constants = read("crates/skopos-server/src/config.rs") + read("crates/skopos-server/src/production.rs");
  for (const name of ["CONFIG_ENV", "DEV_REGISTRY_ENV", "USERS_ROOT_ENV"]) {
    const variable = constants.match(new RegExp(`pub const ${name}: &str = "([^"]+)";`))[1];
    assert.ok(script.includes(`${variable}="$dir/`), `${variable} is set`);
  }
});

test("make web-dev and make test-web run what the web edition needs", () => {
  assert.deepEqual(makeRecipe("web-dev"), [
    "pnpm install --frozen-lockfile",
    "scripts/kind-up.sh",
    "scripts/web-kind-up.sh",
    "scripts/web-dev.sh",
  ]);
  assert.deepEqual(makeRecipe("test-web"), [
    "cargo test -p skopos-server",
    "pnpm install --frozen-lockfile",
    "pnpm -C ui build:web",
    "pnpm -C ui exec vitest run src/ipc/transport src/platform",
  ]);
  for (const folder of ["ui/src/ipc/transport", "ui/src/platform"]) assert.ok(fs.statSync(path.join(ROOT, folder)).isDirectory(), folder);
  assert.match(read("Makefile"), /^\.PHONY: .*\bweb-dev\b/m);
  assert.match(read("Makefile"), /^\.PHONY: .*\btest-web\b/m);
});

test("web-dev's cleanup stops what it started and returns only once it has stopped", { skip: noBash }, () => {
  // Scratch folders live under the git-ignored tmp/ of the checkout, not the system temp dir.
  fs.mkdirSync(path.join(ROOT, "tmp"), { recursive: true });
  const dir = fs.mkdtempSync(path.join(ROOT, "tmp", "web-dev-cleanup-"));
  try {
    // The child takes half a second to stop after TERM, as the server takes its own time.
    const script = String.raw`
source scripts/web-dev.sh
bash -c 'trap "sleep 0.5; echo stopped > \"$2\"; exit 0" TERM; : > "$1"; while :; do sleep 0.1; done' child "$1/ready" "$1/stopped" &
pids=("$!")
until [ -f "$1/ready" ]; do sleep 0.05; done
cleanup
cat "$1/stopped"
`;
    const run = spawnSync("bash", ["-c", script, "cleanup-test", dir], { cwd: ROOT, encoding: "utf8", timeout: 20000 });
    assert.equal(run.status, 0, `cleanup returned before the process had stopped: ${run.stderr}`);
    assert.equal(run.stdout, "stopped\n");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
