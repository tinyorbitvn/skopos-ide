import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const GATE = path.join(ROOT, "scripts", "web-desktop-gate.sh");
// On Windows `bash` may be WSL's; the gate runs in make check on Linux and macOS.
const noBash = process.platform === "win32" && "runs bash on Linux and macOS only";

fs.mkdirSync(path.join(ROOT, "tmp"), { recursive: true });
const SCRATCH = fs.mkdtempSync(path.join(ROOT, "tmp", "web-desktop-gate-"));
process.on("exit", () => fs.rmSync(SCRATCH, { recursive: true, force: true }));

// What `cargo tree -p skopos-server -e normal --prefix none` prints, one crate per line. The
// names that only look like desktop-only crates must pass.
const CLEAN = [
  "skopos-server v0.20.0 (/work/crates/skopos-server)",
  "axum v0.8.4",
  "skopos-core v0.20.0 (/work/crates/skopos-core)",
  "tar-stream v1.0.0",
  "zipf v7.0.0",
  "tokio v1.54.0 (*)",
].join("\n");

let fixtures = 0;

function runGate(tree) {
  const file = path.join(SCRATCH, `tree-${fixtures++}.txt`);
  fs.writeFileSync(file, `${tree}\n`);
  return spawnSync("bash", [GATE, file], { encoding: "utf8" });
}

/** The `dep:` names of skopos-core's `desktop` feature, sorted. */
function desktopDeps() {
  const manifest = fs.readFileSync(path.join(ROOT, "crates", "skopos-core", "Cargo.toml"), "utf8");
  const block = manifest.match(/^desktop = \[([^\]]*)\]/m);
  assert.ok(block, "crates/skopos-core/Cargo.toml has a desktop feature");
  return [...block[1].matchAll(/"dep:([a-z0-9_-]+)"/g)].map((match) => match[1]).sort();
}

test("the gate's list is the dep: list of skopos-core's desktop feature", () => {
  const listed = fs.readFileSync(GATE, "utf8").match(/^desktop_only='([^']*)'$/m);
  assert.ok(listed, "web-desktop-gate.sh sets desktop_only");
  assert.deepEqual(listed[1].split("|").sort(), desktopDeps());
});

test("the gate passes a tree without the desktop-only crates", { skip: noBash }, () => {
  const run = runGate(CLEAN);
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /^web-desktop-gate: no desktop-only crate in skopos-server's tree$/m);
});

test("the gate fails on a tree that holds a desktop-only crate, and names it", { skip: noBash }, () => {
  for (const crate of desktopDeps()) {
    const run = runGate(`${CLEAN}\n${crate} v1.2.3\n${crate} v1.2.3 (*)`);
    assert.equal(run.status, 1, `${crate}: ${run.stdout}`);
    assert.match(run.stderr, new RegExp(`^${crate} v1\\.2\\.3$`, "m"));
    assert.match(run.stderr, /^web-desktop-gate: skopos-server depends on the desktop-only crates above$/m);
  }
});

test("the gate fails when it cannot read the tree", { skip: noBash }, () => {
  const run = spawnSync("bash", [GATE, path.join(SCRATCH, "missing.txt")], { encoding: "utf8" });
  assert.notEqual(run.status, 0);
  assert.doesNotMatch(run.stdout, /no desktop-only crate/);
});
