import assert from "node:assert/strict";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), "utf8");
const YAML = createRequire(path.join(ROOT, "ui", "package.json"))("yaml");
const workflow = (name) => YAML.parse(read(`.github/workflows/${name}.yml`));

/** The `run` scripts of a job's steps, in order. */
function runs(job) {
  return job.steps.filter((step) => step.run).map((step) => step.run.trim());
}

test("CI builds the server alone, then the image, and runs it as the chart does", () => {
  const job = workflow("ci").jobs.web;
  assert.ok(job, "ci.yml has a job web");
  assert.equal(job["runs-on"], "ubuntu-24.04");
  assert.equal(job.defaults.run.shell, "bash");
  assert.equal(job.steps[0].uses, "actions/checkout@v4");
  const setup = job.steps.find((step) => step.uses === "./.github/actions/setup");
  assert.deepEqual(setup.with, { "linux-libraries": "false", "cache-key": "web" });
  assert.deepEqual(runs(job), ["cargo build -p skopos-server --locked", "make web-image", "scripts/web-image-smoke.sh"]);
});

test("the CI web job keeps the workflow's read-only token and runs on every CI trigger", () => {
  const ci = workflow("ci");
  assert.deepEqual(ci.permissions, { contents: "read" });
  assert.equal(ci.jobs.web.permissions, undefined);
  assert.equal(ci.jobs.web.if, undefined);
});
