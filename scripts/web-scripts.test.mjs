import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SCRIPTS = path.join(ROOT, "scripts");
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), "utf8");
// On Windows `bash` may be WSL's; these scripts run on Linux and macOS.
const noBash = process.platform === "win32" && "runs bash on Linux and macOS only";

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
