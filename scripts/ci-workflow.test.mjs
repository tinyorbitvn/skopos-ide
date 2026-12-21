import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ci = fs.readFileSync(path.join(ROOT, ".github", "workflows", "ci.yml"), "utf8");

/** One job's text, from its key to the next job's key. */
function job(name) {
  const start = ci.indexOf(`\n  ${name}:\n`);
  assert.ok(start >= 0, `no job ${name}`);
  const rest = ci.slice(start + 1);
  const next = rest.search(/\n {2}[a-z-]+:\n/);
  return next < 0 ? rest : rest.slice(0, next);
}

test("the Intel Mac and the arm64 runners run the smoke set, except on pull requests", () => {
  const smoke = job("smoke-arch");
  assert.match(smoke, /^ {4}if: github\.event_name != 'pull_request'$/m);
  assert.match(smoke, /^ {8}os: \[macos-15-intel, ubuntu-24\.04-arm, windows-11-arm\]$/m);
  assert.match(smoke, /^ {8}run: make e2e-smoke$/m);
});

test("smoke-arch checks that Rust builds for the runner's own arch before the smoke set", () => {
  const smoke = job("smoke-arch");
  const check = smoke.indexOf("- name: Rust builds for the runner's own arch");
  assert.ok(check > 0, "no arch check");
  assert.ok(check < smoke.indexOf("make e2e-smoke"), "the check must come first");
  assert.ok(smoke.includes('case "$RUNNER_ARCH" in'));
  assert.ok(smoke.includes("ARM64) want=aarch64 ;;"));
});

test("smoke-arch installs GNU make on Windows when the image has none, before the smoke set", () => {
  const smoke = job("smoke-arch");
  const install = smoke.indexOf("- name: GNU make is installed\n        if: runner.os == 'Windows'\n");
  assert.ok(install > 0, "no make step for Windows");
  assert.ok(install < smoke.indexOf("run: make e2e-smoke"), "make must be there before the smoke set");
  assert.ok(smoke.includes("command -v make >/dev/null || choco install make --no-progress -y"));
});

test("smoke-arch packs no MSIX: the Store package is x64 only", () => {
  assert.doesNotMatch(job("smoke-arch"), /msix/i);
});

test("the arm64 runners that run the smoke set also make the release builds", () => {
  const release = fs.readFileSync(path.join(ROOT, ".github", "workflows", "release.yml"), "utf8");
  for (const os of ["ubuntu-24.04-arm", "windows-11-arm"]) {
    assert.match(release, new RegExp(`^ {10}- os: ${os}$`, "m"), os);
  }
});
