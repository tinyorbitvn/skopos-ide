// Prints the Rust tables of the extra pinned versions for crates/skopos-core/src/tools/pinned.rs
// (cluster tools spec §5.3) from the official files: kubectl's patch per minor from
// https://dl.k8s.io/release/stable-1.<minor>.txt, and every SHA-256 from the .sha256 file beside
// each download. Run by hand to refresh the list; review its output in the commit:
//   node scripts/pin-tool-versions.mjs --kubectl 27-36 --helm v3.15.4,v3.18.6,v3.22.1
import { parseArgs } from "node:util";

export const PLATFORMS = [
  ["linux", "amd64"],
  ["linux", "arm64"],
  ["darwin", "amd64"],
  ["darwin", "arm64"],
  ["windows", "amd64"],
  ["windows", "arm64"],
];

/** The digest in a `.sha256` file (`<hex>` or `<hex>  <name>`), lower case, or null. */
export function parseSha256(text) {
  const first = String(text).trim().split(/\s+/)[0]?.toLowerCase() ?? "";
  return /^[0-9a-f]{64}$/.test(first) ? first : null;
}

export function kubectlUrl(version, os, arch) {
  const binary = os === "windows" ? "kubectl.exe" : "kubectl";
  return `https://dl.k8s.io/release/${version}/bin/${os}/${arch}/${binary}`;
}

export function helmUrl(version, os, arch) {
  const extension = os === "windows" ? "zip" : "tar.gz";
  return `https://get.helm.sh/helm-${version}-${os}-${arch}.${extension}`;
}

/** Newest first, by the numbers of `vX.Y.Z`. */
export function compareVersions(a, b) {
  const parts = (v) => v.replace(/^v/, "").split(".").map(Number);
  const [x, y] = [parts(a), parts(b)];
  for (let i = 0; i < 3; i += 1) if (x[i] !== y[i]) return y[i] - x[i];
  return 0;
}

/** `versions`: [{ version, entries: [{ os, arch, sha256, url }] }]. */
export function rustTable(name, versions) {
  const lines = [`pub(crate) const ${name}: &[(&str, &[(&str, &str, &str)])] = &[`];
  for (const { version, entries } of [...versions].sort((a, b) =>
    compareVersions(a.version, b.version),
  )) {
    lines.push("    (", `        "${version}",`, "        &[");
    for (const { os, arch, sha256, url } of entries) {
      lines.push(`            // ${url}.sha256`, `            ("${os}", "${arch}", "${sha256}"),`);
    }
    lines.push("        ],", "    ),");
  }
  lines.push("];");
  return lines.join("\n");
}

async function text(url) {
  const response = await fetch(url);
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
  return response.text();
}

async function versionEntries(version, urlOf) {
  const entries = [];
  for (const [os, arch] of PLATFORMS) {
    const url = urlOf(version, os, arch);
    const body = await text(`${url}.sha256`);
    if (body === null) continue; // no build for this platform
    const sha256 = parseSha256(body);
    if (sha256 === null) throw new Error(`${url}.sha256 holds no SHA-256`);
    entries.push({ os, arch, sha256, url });
  }
  return { version, entries };
}

async function main() {
  const { values } = parseArgs({
    options: { kubectl: { type: "string" }, helm: { type: "string" } },
  });
  const [from, to] = (values.kubectl ?? "").split("-").map(Number);
  if (!Number.isInteger(from) || !Number.isInteger(to) || from > to || !values.helm) {
    throw new Error(
      "usage: node scripts/pin-tool-versions.mjs --kubectl <from>-<to> --helm <v,v,...>",
    );
  }
  const kubectl = [];
  for (let minor = from; minor <= to; minor += 1) {
    const version = (await text(`https://dl.k8s.io/release/stable-1.${minor}.txt`))?.trim();
    if (!version) throw new Error(`no stable kubectl for 1.${minor}`);
    kubectl.push(await versionEntries(version, kubectlUrl));
  }
  const helm = [];
  for (const version of values.helm.split(",")) {
    helm.push(await versionEntries(version.trim(), helmUrl));
  }
  console.log(`${rustTable("KUBECTL_EXTRA", kubectl)}\n\n${rustTable("HELM_EXTRA", helm)}`);
}

if (import.meta.url === `file://${process.argv[1]}`) {
  main().catch((error) => {
    console.error(error.message);
    process.exit(1);
  });
}
