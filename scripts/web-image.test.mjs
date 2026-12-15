import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const YAML = createRequire(path.join(ROOT, "ui", "package.json"))("yaml");
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), "utf8");

const DOCKERFILE = read("deploy/image/Dockerfile");
const IGNORE = read("deploy/image/Dockerfile.dockerignore");
const VALUES = YAML.parse(read("deploy/charts/skopos-web/values.yaml"));
const STATEFULSET = read("deploy/charts/skopos-web/templates/statefulset.yaml");
// Debian 13 everywhere (ruling of 2026-12-15): the builders' release is the final stage's, so
// the binary's glibc is there.
const DEBIAN = { trixie: "debian13" };

/** The Dockerfile's instructions, comments dropped and `\` continuations joined. */
function instructions(text) {
  const list = [];
  let current = "";
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) continue;
    if (line.endsWith("\\")) {
      current += `${line.slice(0, -1).trim()} `;
      continue;
    }
    current += line;
    const [keyword, ...rest] = current.split(/\s+/);
    list.push({ keyword: keyword.toUpperCase(), args: rest.join(" ") });
    current = "";
  }
  return list;
}

/** The stages, in order: `{ platform, image, name, body }`. */
function stages() {
  const result = [];
  for (const item of instructions(DOCKERFILE)) {
    if (item.keyword === "FROM") {
      const match = item.args.match(/^(?:--platform=(\S+) )?(\S+)(?: AS (\S+))?$/);
      assert.ok(match, `FROM ${item.args}`);
      result.push({ platform: match[1] ?? null, image: match[2], name: match[3] ?? null, body: [] });
    } else {
      assert.ok(result.length > 0, `${item.keyword} comes before the first FROM`);
      result.at(-1).body.push(item);
    }
  }
  return result;
}

/** A COPY's flags, sources and destination. */
function copyOf(item) {
  const words = item.args.split(" ");
  const flags = Object.fromEntries(
    words.filter((word) => word.startsWith("--")).map((word) => word.slice(2).split("=")),
  );
  const paths = words.filter((word) => !word.startsWith("--"));
  return { from: flags.from ?? null, chown: flags.chown ?? null, sources: paths.slice(0, -1), dest: paths.at(-1) };
}

function finalSuite() {
  const match = stages().at(-1).image.match(/^gcr\.io\/distroless\/cc-(debian\d+)@sha256:[0-9a-f]{64}$/);
  assert.ok(match, `the final stage is distroless cc, pinned by digest: ${stages().at(-1).image}`);
  return match[1];
}

/** The ignore file's rules, in order. */
function ignoreRules() {
  return IGNORE.split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "" && !line.startsWith("#"))
    .map((line) => (line.startsWith("!") ? { keep: true, pattern: line.slice(1) } : { keep: false, pattern: line }));
}

/** One path segment against one pattern segment, where `*` is any run within the segment. */
function segmentMatches(pattern, segment) {
  const source = pattern
    .split("*")
    .map((part) => part.replace(/[.+^${}()|\\]/g, "\\$&"))
    .join("[^/]*");
  return new RegExp(`^${source}$`).test(segment);
}

/** Docker's rule: a pattern matches a path when it matches the path or one of its parents. */
function patternMatches(pattern, file) {
  const parts = pattern.split("/");
  const segments = file.split("/");
  return segments.length >= parts.length && parts.every((part, index) => segmentMatches(part, segments[index]));
}

/** Whether the build context holds `file`: the last rule that matches decides. */
function inContext(file) {
  let keep = true;
  for (const rule of ignoreRules()) {
    if (patternMatches(rule.pattern, file)) keep = rule.keep;
  }
  return keep;
}

function trackedFiles() {
  const run = spawnSync("git", ["ls-files", "-z"], { cwd: ROOT, encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  return run.stdout.split("\0").filter(Boolean);
}

/** The sources of the COPY lines that read the build context (no `--from`). */
function contextSources() {
  return stages()
    .flatMap((stage) => stage.body)
    .filter((item) => item.keyword === "COPY")
    .map(copyOf)
    .filter((copy) => copy.from === null)
    .flatMap((copy) => copy.sources);
}

test("the final stage is distroless cc, pinned by digest, with its tag named above it", () => {
  const suite = finalSuite();
  const lines = DOCKERFILE.split("\n");
  const at = lines.findIndex((line) => line.startsWith("FROM gcr.io/distroless/"));
  assert.ok(lines[at - 1].startsWith(`# gcr.io/distroless/cc-${suite}:nonroot`), lines[at - 1]);
  assert.equal(stages().at(-1).platform, null, "the final stage takes the target's platform");
});

test("the builders run on the build platform, on the final stage's Debian release, never latest", () => {
  const builders = stages().slice(0, -1);
  assert.deepEqual(
    builders.map((stage) => stage.name),
    ["ui", "server"],
  );
  for (const stage of builders) assert.equal(stage.platform, "$BUILDPLATFORM", stage.name);
  const node = builders[0].image.match(/^node:22-([a-z]+)-slim$/);
  const rust = builders[1].image.match(/^rust:\d+\.\d+\.\d+-([a-z]+)$/);
  assert.ok(node, builders[0].image);
  assert.ok(rust, builders[1].image);
  assert.equal(finalSuite(), "debian13", "the final stage is Debian 13");
  assert.equal(DEBIAN[node[1]], finalSuite());
  assert.equal(DEBIAN[rust[1]], finalSuite());
  assert.doesNotMatch(DOCKERFILE, /latest/);
});

test("the ui stage installs from the lockfile with every workspace manifest, then builds the web mode", () => {
  const ui = stages()[0].body;
  const copied = ui.filter((item) => item.keyword === "COPY").flatMap((item) => copyOf(item).sources);
  const packages = YAML.parse(read("pnpm-workspace.yaml")).packages;
  for (const file of ["package.json", "pnpm-lock.yaml", "pnpm-workspace.yaml", ...packages.map((dir) => `${dir}/package.json`)]) {
    assert.ok(copied.includes(file), `the ui stage copies ${file}`);
  }
  const runs = ui.filter((item) => item.keyword === "RUN").map((item) => item.args);
  assert.ok(runs.includes("corepack enable && pnpm install --frozen-lockfile"), runs.join("\n"));
  assert.ok(runs.includes("pnpm -C ui build:web"), runs.join("\n"));
  assert.match(JSON.parse(read("ui/package.json")).scripts["build:web"], /vite build --mode web/);
  assert.match(JSON.parse(read("package.json")).packageManager, /^pnpm@\d+\.\d+\.\d+$/);
});

test("the server is built alone, locked and released, with a cross toolchain only for another architecture", () => {
  const server = stages()[1].body;
  const args = server.filter((item) => item.keyword === "ARG").map((item) => item.args);
  assert.deepEqual(args.sort(), ["BUILDARCH", "TARGETARCH"]);
  const runs = server.filter((item) => item.keyword === "RUN").map((item) => item.args);
  assert.equal(runs.length, 2, runs.join("\n"));
  assert.match(runs[0], /^if \[ "\$TARGETARCH" != "\$BUILDARCH" \]; then .*apt-get install -y --no-install-recommends .*fi$/);
  assert.match(runs[1], /cargo build -p skopos-server --release --locked --target "\$triple";/);
  assert.match(runs[1], /if \[ "\$TARGETARCH" != "\$BUILDARCH" \]; then rustup target add "\$triple";/);
  assert.doesNotMatch(DOCKERFILE, /--workspace|--features|--all-features/);
});

test("the final stage holds the binary, the page and the state folder, and runs as 65532 like the chart", () => {
  const body = stages().at(-1).body;
  assert.deepEqual(
    body.map((item) => item.keyword),
    ["LABEL", "COPY", "COPY", "COPY", "USER", "EXPOSE", "ENTRYPOINT"],
  );
  assert.equal(body[0].args, 'org.opencontainers.image.source="https://github.com/tinyorbitvn/skopos-ide"');
  const [binary, page, state] = body.slice(1, 4).map(copyOf);
  assert.deepEqual(binary, { from: "server", chown: null, sources: ["/out/skopos-server"], dest: "/usr/local/bin/skopos-server" });
  const outDir = read("ui/vite.config.ts").match(/outDir: web \? "([^"]+)"/)[1];
  assert.deepEqual(page, { from: "ui", chown: null, sources: [`/src/ui/${outDir}`], dest: VALUES.config.uiDir });
  assert.deepEqual(state, { from: "server", chown: "65532:65532", sources: ["/out/state"], dest: "/var/lib/skopos" });
  assert.match(STATEFULSET, /^ +mountPath: \/var\/lib\/skopos$/m);
  const usersRoot = read("crates/skopos-server/src/users/mod.rs").match(/pub const DEFAULT_USERS_ROOT: &str = "([^"]+)";/)[1];
  assert.ok(usersRoot.startsWith(`${state.dest}/`), usersRoot);
  const configPath = read("crates/skopos-server/src/config.rs").match(/pub const DEFAULT_CONFIG_PATH: &str = "([^"]+)";/)[1];
  assert.match(STATEFULSET, new RegExp(`^ +mountPath: ${configPath}$`, "m"));
  assert.equal(body[4].args, "65532:65532");
  assert.match(STATEFULSET, /^ +runAsUser: 65532$/m);
  assert.match(STATEFULSET, /^ +runAsGroup: 65532$/m);
  assert.equal(body[5].args, "8080");
  assert.match(STATEFULSET, /^ +containerPort: 8080$/m);
  assert.ok(VALUES.config.listen.endsWith(":8080"), VALUES.config.listen);
  assert.equal(body[6].args, '["/usr/local/bin/skopos-server"]');
  assert.doesNotMatch(STATEFULSET, /^ +(command|args):/m, "the chart runs the image's entrypoint");
});

test("the ignore file uses only the patterns this test understands", () => {
  const rules = ignoreRules();
  assert.equal(rules[0].pattern, "*");
  assert.equal(rules[0].keep, false, "everything is left out unless let in");
  for (const rule of rules) assert.doesNotMatch(rule.pattern, /\*\*|\?|\[|^\/|\/$/, rule.pattern);
});

test("the build context holds every file a COPY reads and every workspace member", () => {
  const files = trackedFiles();
  for (const source of contextSources()) {
    const under = files.filter((file) => file === source || file.startsWith(`${source}/`));
    assert.ok(under.length > 0, `${source} is tracked`);
    const needed = source === "crates" ? under.filter((file) => /^crates\/[^/]+\/(Cargo\.toml$|src\/)/.test(file)) : under;
    for (const file of needed) assert.ok(inContext(file), `the context holds ${file}`);
  }
  const members = read("Cargo.toml").match(/^members = \[([^\]]*)\]/m)[1].match(/"([^"]+)"/g).map((name) => name.slice(1, -1));
  for (const member of members) {
    assert.ok(inContext(`${member}/Cargo.toml`), member);
    assert.ok(files.some((file) => file.startsWith(`${member}/src/`) && inContext(file)), member);
  }
});

test("the build context holds nothing that no COPY reads, and none of the heavy or private paths", () => {
  const sources = contextSources();
  for (const file of trackedFiles().filter(inContext)) {
    assert.ok(sources.some((source) => file === source || file.startsWith(`${source}/`)), `${file} is let in but never copied`);
  }
  for (const file of [
    "node_modules/yaml/package.json",
    "ui/node_modules/vite/package.json",
    "ui/dist-web/index.html",
    "ui/dist/index.html",
    "target/release/skopos-server",
    "tmp/logs/x.log",
    ".git/HEAD",
    "e2e/.tmp/kubeconfig",
    "e2e/specs/smoke.e2e.ts",
    "crates/skopos-core/tests/kind_watch.rs",
    "crates/skopos-app/build.rs",
    "docs/superpowers/plans/x.md",
    "site/index.html",
    ".env",
  ]) {
    assert.equal(inContext(file), false, file);
  }
});
