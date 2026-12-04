import assert from "node:assert/strict";
import { test } from "node:test";
import { compareVersions, helmUrl, kubectlUrl, parseSha256, rustTable } from "./pin-tool-versions.mjs";

const HEX = "ab".repeat(32);

test("parseSha256 takes the first word, lower case, and refuses anything else", () => {
  assert.equal(parseSha256(`${HEX.toUpperCase()}  helm-v3.18.6-linux-amd64.tar.gz\n`), HEX);
  assert.equal(parseSha256(`${HEX}\n`), HEX);
  assert.equal(parseSha256("not a digest"), null);
  assert.equal(parseSha256(""), null);
});

test("urls follow the official layout", () => {
  assert.equal(
    kubectlUrl("v1.29.15", "windows", "arm64"),
    "https://dl.k8s.io/release/v1.29.15/bin/windows/arm64/kubectl.exe",
  );
  assert.equal(helmUrl("v3.15.4", "linux", "amd64"), "https://get.helm.sh/helm-v3.15.4-linux-amd64.tar.gz");
  assert.equal(helmUrl("v3.15.4", "windows", "amd64"), "https://get.helm.sh/helm-v3.15.4-windows-amd64.zip");
});

test("rustTable lists the newest version first, each digest under its source", () => {
  const table = rustTable("KUBECTL_EXTRA", [
    { version: "v1.9.11", entries: [{ os: "linux", arch: "amd64", sha256: HEX, url: "https://x/a" }] },
    { version: "v1.27.16", entries: [{ os: "linux", arch: "arm64", sha256: HEX, url: "https://x/b" }] },
  ]);
  assert.ok(table.startsWith("pub(crate) const KUBECTL_EXTRA: &[(&str, &[(&str, &str, &str)])] = &["));
  assert.ok(table.indexOf('"v1.27.16"') < table.indexOf('"v1.9.11"'));
  assert.ok(table.includes(`            // https://x/b.sha256\n            ("linux", "arm64", "${HEX}"),`));
  assert.ok(table.endsWith("];"));
  assert.ok(compareVersions("v1.9.11", "v1.27.16") > 0);
});
