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

test("no release job waits for web, so a failed image push never stops a desktop release", () => {
  const { jobs } = workflow("release");
  assert.deepEqual(jobs.web.needs, ["verify", "ci"]);
  for (const [name, job] of Object.entries(jobs)) {
    assert.ok(![job.needs ?? []].flat().includes("web"), `${name} waits for web`);
  }
  assert.deepEqual(jobs.publish.needs, ["verify", "draft", "build", "sbom"]);
  assert.deepEqual(jobs.store.needs, ["verify", "publish"]);
});

test("the release's web job is off, so a tag pushes no image and no chart", () => {
  assert.equal(workflow("release").jobs.web.if, false);
  const section = read("docs/releasing.md").split("\n## Web image and charts\n")[1];
  assert.ok(section.trimStart().startsWith("**The release's `web` job is off**"), "the section opens with it");
});

test("only the release's web job may write packages, and the workflow's token stays read-only", () => {
  const release = workflow("release");
  assert.deepEqual(release.permissions, { contents: "read" });
  assert.deepEqual(release.jobs.web.permissions, { contents: "read", packages: "write" });
  for (const [name, job] of Object.entries(release.jobs)) {
    if (name !== "web") assert.equal(job.permissions?.packages, undefined, name);
  }
});

test("the web job pushes the tag's version of the image the chart names, for amd64 and arm64, never latest", () => {
  const job = workflow("release").jobs.web;
  const script = runs(job).join("\n");
  const values = YAML.parse(read("deploy/charts/skopos-web/values.yaml"));
  assert.equal(values.image.repository, "ghcr.io/tinyorbitvn/skopos-web");
  assert.equal(values.image.tag, "", "the chart runs the image of its appVersion");
  assert.ok(
    read("deploy/charts/skopos-web/templates/statefulset.yaml").includes(
      'image: "{{ .Values.image.repository }}:{{ default .Chart.AppVersion .Values.image.tag }}"',
    ),
  );
  assert.ok(script.includes('version="${GITHUB_REF_NAME#v}"'));
  assert.ok(script.includes("docker buildx create --name skopos-web --driver docker-container --use"));
  assert.ok(script.includes("docker buildx build --platform linux/amd64,linux/arm64 --file deploy/image/Dockerfile"));
  assert.ok(script.includes(`--tag "${values.image.repository}:$version" --push .`));
  assert.doesNotMatch(JSON.stringify(job), /latest/);
});

test("the web job packages both charts at the tag's version and pushes them to ghcr.io's charts", () => {
  const script = runs(workflow("release").jobs.web).join("\n");
  assert.ok(script.includes("for chart in skopos-web skopos-web-target; do"));
  assert.ok(
    script.includes(
      'helm package "deploy/charts/$chart" --version "$version" --app-version "$version" --destination "$RUNNER_TEMP/charts"',
    ),
  );
  assert.ok(script.includes('helm push "$RUNNER_TEMP/charts/$chart-$version.tgz" oci://ghcr.io/tinyorbitvn/charts'));
  for (const chart of ["skopos-web", "skopos-web-target"]) {
    assert.equal(YAML.parse(read(`deploy/charts/${chart}/Chart.yaml`)).name, chart);
  }
});

test("the web job signs in with the job's token and uses no action but checkout", () => {
  const job = workflow("release").jobs.web;
  assert.equal(job["runs-on"], "ubuntu-24.04");
  assert.equal(job.defaults.run.shell, "bash");
  assert.deepEqual(
    job.steps.filter((step) => step.uses).map((step) => step.uses),
    ["actions/checkout@v4"],
  );
  const signIn = job.steps.find((step) => step.name === "Sign in to ghcr.io");
  assert.deepEqual(signIn.env, { GH_TOKEN: "${{ github.token }}" });
  assert.ok(signIn.run.includes('docker login ghcr.io --username "$GITHUB_ACTOR" --password-stdin'));
  assert.ok(signIn.run.includes('helm registry login ghcr.io --username "$GITHUB_ACTOR" --password-stdin'));
});

test("docs/releasing.md names what the web jobs run and push", () => {
  const docs = read("docs/releasing.md");
  const start = docs.indexOf("\n## Web image and charts\n");
  assert.ok(start >= 0, "the section");
  const section = docs.slice(start, docs.indexOf("\n## ", start + 1));
  for (const name of [
    "`ghcr.io/tinyorbitvn/skopos-web:<version>`",
    "`oci://ghcr.io/tinyorbitvn/charts/skopos-web`",
    "`oci://ghcr.io/tinyorbitvn/charts/skopos-web-target`",
    "`linux/amd64`",
    "`linux/arm64`",
    "`latest`",
    "`make web-image`",
    "`scripts/web-image-smoke.sh`",
  ]) {
    assert.ok(section.includes(name), name);
  }
  assert.ok(docs.includes("| `web` | Linux | `cargo build -p skopos-server --locked`, `make web-image`, `scripts/web-image-smoke.sh` |"));
  assert.ok(docs.indexOf("\n## Web image and charts\n") < docs.indexOf("\n## Project site\n"));
});
