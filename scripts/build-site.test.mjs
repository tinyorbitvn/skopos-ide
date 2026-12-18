import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import {
  ASSET_SUFFIXES,
  OPTIONAL_ASSETS,
  assertSafeOut,
  build,
  cli,
  fillDrawing,
  formatDate,
  formatSize,
  inlineIcons,
  parseRelease,
  pngSize,
  render,
} from "./build-site.mjs";
import { CARD, MAX_BYTES, cardFiles } from "./social-image.mjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const REPO_URL = "https://github.com/tinyorbitvn/skopos-ide";
// Where GitHub Pages serves the site; link previews need absolute addresses.
const SITE_URL = "https://skopos-ide.app/";
// The pages link only to the repository and the maintainer's GitHub Sponsors page.
const SITE_LINK =
  /^https:\/\/(github\.com\/(tinyorbitvn\/skopos-ide($|[/#])|sponsors\/vanlongme$)|apps\.microsoft\.com\/detail\/[0-9A-Z]{12}$|www\.producthunt\.com\/products\/skoposide\?embed=true&amp;utm_source=badge-featured&amp;utm_medium=badge&amp;utm_campaign=badge-skoposide$|api\.producthunt\.com\/widgets\/embed-image\/v1\/featured\.svg\?post_id=1362506&amp;theme=light$)/;
const SIZES = {
  "amd64.AppImage": 93891064,
  "amd64.deb": 16582772,
  "aarch64.dmg": 13970570,
  "x64.dmg": 14640351,
  "x64-setup.exe": 9762270,
};

const RPM = "SkoposIDE-0.6.1-1.x86_64.rpm";

// The same release with the rpm, which releases after 0.16.0 publish.
function withRpm(json) {
  json.assets.push({
    name: RPM,
    size: 17031524,
    browser_download_url: `${REPO_URL}/releases/download/v0.6.1/${RPM}`,
  });
  return json;
}

// The arm64 Linux and Windows installers, which releases after 0.21.0 publish.
const ARM64 = {
  "aarch64.AppImage": ["SkoposIDE_0.6.1_aarch64.AppImage", 94512640],
  "arm64.deb": ["SkoposIDE_0.6.1_arm64.deb", 15990784],
  "aarch64.rpm": ["SkoposIDE-0.6.1-1.aarch64.rpm", 16384000],
  "arm64-setup.exe": ["SkoposIDE_0.6.1_arm64-setup.exe", 9437184],
};

function withArm64(json) {
  for (const [name, size] of Object.values(ARM64)) {
    json.assets.push({
      name,
      size,
      browser_download_url: `${REPO_URL}/releases/download/v0.6.1/${name}`,
    });
  }
  return json;
}

// Shaped like the answer of GET /repos/{owner}/{repo}/releases/latest.
function releaseJson(overrides = {}) {
  const download = (name) => `${REPO_URL}/releases/download/v0.6.1/${name}`;
  return {
    tag_name: "v0.6.1",
    draft: false,
    prerelease: false,
    published_at: "2026-11-16T08:01:16Z",
    html_url: `${REPO_URL}/releases/tag/v0.6.1`,
    assets: [
      ...Object.entries(SIZES).map(([suffix, size]) => ({
        name: `SkoposIDE_0.6.1_${suffix}`,
        size,
        browser_download_url: download(`SkoposIDE_0.6.1_${suffix}`),
      })),
      {
        name: "SkoposIDE_0.6.1_amd64.AppImage.sig",
        size: 420,
        browser_download_url: download("SkoposIDE_0.6.1_amd64.AppImage.sig"),
      },
    ],
    ...overrides,
  };
}

describe("formatSize", () => {
  test("writes decimal megabytes with one decimal", () => {
    assert.equal(formatSize(13970570), "14.0 MB");
    assert.equal(formatSize(9762270), "9.8 MB");
    assert.equal(formatSize(93891064), "93.9 MB");
    assert.equal(formatSize(0), "0.0 MB");
  });

  test("rejects a size that is not a non-negative number", () => {
    for (const bad of [-1, Number.NaN, Number.POSITIVE_INFINITY, "14", undefined]) {
      assert.throws(() => formatSize(bad), /size/);
    }
  });
});

describe("formatDate", () => {
  test("writes the UTC day with an English month name", () => {
    assert.equal(formatDate("2026-11-16T08:01:16Z"), "16 November 2026");
  });

  test("keeps the UTC day near midnight whatever the local time zone", () => {
    const saved = process.env.TZ;
    try {
      process.env.TZ = "Pacific/Kiritimati"; // UTC+14
      assert.equal(formatDate("2026-11-16T23:30:00Z"), "16 November 2026");
      process.env.TZ = "Etc/GMT+12"; // UTC-12
      assert.equal(formatDate("2026-11-16T00:30:00Z"), "16 November 2026");
    } finally {
      if (saved === undefined) delete process.env.TZ;
      else process.env.TZ = saved;
    }
  });

  test("rejects a missing or invalid date", () => {
    for (const bad of [null, undefined, "", "yesterday"]) {
      assert.throws(() => formatDate(bad), /date/);
    }
  });
});

describe("parseRelease", () => {
  test("reads the version, the dates, the page and the five installers", () => {
    const release = parseRelease(releaseJson());
    assert.equal(release.version, "0.6.1");
    assert.equal(release.tag, "v0.6.1");
    assert.equal(release.date, "16 November 2026");
    assert.equal(release.isoDate, "2026-11-16");
    assert.equal(release.url, `${REPO_URL}/releases/tag/v0.6.1`);
    assert.deepEqual(Object.keys(release.assets).sort(), [...ASSET_SUFFIXES].sort());
    assert.deepEqual(release.assets["aarch64.dmg"], {
      name: "SkoposIDE_0.6.1_aarch64.dmg",
      url: `${REPO_URL}/releases/download/v0.6.1/SkoposIDE_0.6.1_aarch64.dmg`,
      size: "14.0 MB",
    });
    assert.equal(release.assets["x64-setup.exe"].size, "9.8 MB");
  });

  test("reads the rpm when the release has it, and leaves it out otherwise", () => {
    assert.deepEqual(parseRelease(withRpm(releaseJson())).assets["x86_64.rpm"], {
      name: RPM,
      url: `${REPO_URL}/releases/download/v0.6.1/${RPM}`,
      size: "17.0 MB",
    });
    assert.equal(Object.hasOwn(parseRelease(releaseJson()).assets, "x86_64.rpm"), false);
  });

  test("reads the arm64 installers when the release has them, and leaves them out otherwise", () => {
    const withThem = parseRelease(withArm64(releaseJson())).assets;
    for (const [suffix, [name]] of Object.entries(ARM64)) {
      assert.equal(withThem[suffix].name, name);
      assert.equal(withThem[suffix].url, `${REPO_URL}/releases/download/v0.6.1/${name}`);
    }
    assert.equal(withThem["arm64-setup.exe"].size, "9.4 MB");
    const without = parseRelease(releaseJson()).assets;
    for (const suffix of Object.keys(ARM64)) assert.equal(Object.hasOwn(without, suffix), false);
    assert.deepEqual(Object.keys(OPTIONAL_ASSETS), ["x86_64.rpm", ...Object.keys(ARM64)]);
  });

  test("names every missing installer", () => {
    const gone = ["SkoposIDE_0.6.1_x64.dmg", "SkoposIDE_0.6.1_amd64.deb"];
    const json = releaseJson();
    json.assets = json.assets.filter((asset) => !gone.includes(asset.name));
    assert.throws(
      () => parseRelease(json),
      (err) => gone.every((name) => err.message.includes(name)),
    );
  });

  test("rejects drafts, pre-releases and answers that are not a release", () => {
    assert.throws(() => parseRelease(releaseJson({ draft: true })), /draft/);
    assert.throws(() => parseRelease(releaseJson({ prerelease: true })), /pre-release/);
    for (const bad of [null, [], "v0.6.1", {}]) {
      assert.throws(() => parseRelease(bad), /release/);
    }
  });

  test("rejects a tag that is not vX.Y.Z", () => {
    assert.throws(() => parseRelease(releaseJson({ tag_name: "nightly" })), /tag/);
  });

  test("rejects a download or page address that is not https", () => {
    const json = releaseJson();
    json.assets[0].browser_download_url = "http://downloads.test/file";
    assert.throws(() => parseRelease(json), /https/);
    assert.throws(() => parseRelease(releaseJson({ html_url: "javascript:void(0)" })), /https/);
  });

  test("the updater files beside the installers do not change what the site offers", () => {
    const json = releaseJson();
    const download = (name) => `${REPO_URL}/releases/download/v0.6.1/${name}`;
    for (const name of [
      "SkoposIDE_0.6.1_amd64.deb.sig",
      `${RPM}.sig`,
      "SkoposIDE_0.6.1_x64-setup.exe.sig",
      "SkoposIDE_aarch64.app.tar.gz",
      "SkoposIDE_aarch64.app.tar.gz.sig",
      "SkoposIDE_x64.app.tar.gz",
      "SkoposIDE_x64.app.tar.gz.sig",
      "latest.json",
    ]) {
      json.assets.push({ name, size: 420, browser_download_url: download(name) });
    }
    assert.deepEqual(parseRelease(json), parseRelease(releaseJson()));
  });
});

test("the release workflow checks every installer the site offers, the arm64 ones too", () => {
  const yml = fs.readFileSync(path.join(ROOT, ".github", "workflows", "release.yml"), "utf8");
  const match = /for suffix in ([^;]+); do/.exec(yml);
  assert.ok(match, "release.yml has no 'for suffix in …; do' loop");
  // The arm64 installers stay optional on the site while the latest release predates them.
  const arm64 = Object.keys(ARM64).filter((suffix) => !suffix.endsWith(".rpm"));
  assert.deepEqual(match[1].trim().split(/\s+/).sort(), [...ASSET_SUFFIXES, ...arm64].sort());
  for (const suffix of arm64) {
    assert.equal(OPTIONAL_ASSETS[suffix]("1.2.3"), `SkoposIDE_1.2.3_${suffix}`, suffix);
  }
  assert.ok(yml.includes('"SkoposIDE-${version}-1.aarch64.rpm"'));
  assert.equal(OPTIONAL_ASSETS["aarch64.rpm"]("1.2.3"), "SkoposIDE-1.2.3-1.aarch64.rpm");
});

describe("render", () => {
  const release = parseRelease(releaseJson());
  const images = { "shot.png": { width: 1440, height: 900 } };

  test("fills every kind of placeholder", () => {
    const html = render(
      "{{release.version}}|{{release.tag}}|{{release.date}}|{{release.isoDate}}|{{release.url}}|" +
        "{{asset:x64-setup.exe:name}}|{{asset:x64-setup.exe:url}}|{{asset:x64-setup.exe:size}}|" +
        "<img {{image:shot.png}}>",
      { release, images },
    );
    assert.equal(
      html,
      [
        "0.6.1",
        "v0.6.1",
        "16 November 2026",
        "2026-11-16",
        `${REPO_URL}/releases/tag/v0.6.1`,
        "SkoposIDE_0.6.1_x64-setup.exe",
        `${REPO_URL}/releases/download/v0.6.1/SkoposIDE_0.6.1_x64-setup.exe`,
        "9.8 MB",
        '<img src="images/shot.png" width="1440" height="900">',
      ].join("|"),
    );
  });

  test("keeps an optional installer's block only while the release has the file", () => {
    const page = "a{{#asset:x86_64.rpm}}[{{asset:x86_64.rpm:name}}]{{/asset:x86_64.rpm}}b";
    assert.equal(render(page, { release, images }), "ab");
    const withIt = parseRelease(withRpm(releaseJson()));
    assert.equal(render(page, { release: withIt, images }), `a[${RPM}]b`);
  });

  test("stops on a block of an installer that is not optional, or one left open", () => {
    assert.throws(
      () => render("{{#asset:x64.dmg}}x{{/asset:x64.dmg}}", { release, images }),
      /\{\{#asset:x64\.dmg\}\} is not an optional installer/,
    );
    assert.throws(
      () => render("{{#asset:x86_64.rpm}}x", { release, images }),
      /unknown placeholder \{\{#asset:x86_64\.rpm\}\}/,
    );
  });

  test("takes image sizes from the images it is given", () => {
    const html = render("<img {{image:shot.png}}>", {
      release,
      images: { "shot.png": { width: 800, height: 600 } },
    });
    assert.equal(html, '<img src="images/shot.png" width="800" height="600">');
  });

  test("leads image paths back to the root from a page in a folder", () => {
    const html = render("<img {{image:shot.png}}>", { release, images, base: "../" });
    assert.equal(html, '<img src="../images/shot.png" width="1440" height="900">');
  });

  test("names the page in its errors", () => {
    assert.throws(
      () => render("{{nope}}", { release, images, page: "docs/metrics.html" }),
      /site\/docs\/metrics\.html: unknown placeholder \{\{nope\}\}/,
    );
  });

  test("escapes release values for HTML", () => {
    const html = render("{{release.date}}", {
      release: { ...release, date: `<b>&"'` },
      images,
    });
    assert.equal(html, "&lt;b&gt;&amp;&quot;&#39;");
  });

  test("stops on a key it does not know", () => {
    const keys = [
      "release.name",
      "release.toString",
      "asset:x86.msi:url",
      "asset:constructor:name",
      "asset:x64.dmg:path",
      "image:missing.png",
      " release.version ",
      "toString",
    ];
    for (const key of keys) {
      assert.throws(
        () => render(`<p>{{${key}}}</p>`, { release, images }),
        (err) => err.message.includes(key),
        key,
      );
    }
  });

  test("stops on a placeholder left open", () => {
    assert.throws(
      () => render("<p>{{release.version</p>", { release, images }),
      /\{\{/,
    );
  });
});

describe("pngSize", () => {
  function pngHeader(width, height) {
    const buf = Buffer.alloc(33);
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(buf, 0);
    buf.writeUInt32BE(13, 8);
    buf.write("IHDR", 12, "latin1");
    buf.writeUInt32BE(width, 16);
    buf.writeUInt32BE(height, 20);
    return buf;
  }

  test("reads the width and height from the IHDR chunk", () => {
    assert.deepEqual(pngSize(pngHeader(2880, 1800)), { width: 2880, height: 1800 });
  });

  test("rejects a file that is not a PNG", () => {
    assert.throws(() => pngSize(Buffer.from("GIF89a, not a PNG file, padded to length")), /PNG/);
    assert.throws(() => pngSize(Buffer.alloc(10)), /PNG/);
  });
});
const THESVG_ICONS = path.join(ROOT, "ui", "node_modules", "@thesvg", "ui-react", "dist");
const FONT_FILES = [
  "jetbrains-mono-latin-400-normal.woff2",
  "jetbrains-mono-latin-500-normal.woff2",
  "manrope-latin-400-normal.woff2",
  "manrope-latin-500-normal.woff2",
  "manrope-latin-600-normal.woff2",
];

// A fresh empty folder in the repository's git-ignored tmp/, one of the places
// assertSafeOut lets the build replace.
function tempOut() {
  const base = path.join(ROOT, "tmp");
  fs.mkdirSync(base, { recursive: true });
  return fs.mkdtempSync(path.join(base, "site-test-"));
}

function readIcon(name) {
  const file = path.join(THESVG_ICONS, `${name}.js`);
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null;
}

// The ids an HTML text defines, and the ids its url(#…) references name.
function idsOf(html) {
  return {
    defined: [...html.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1]),
    referenced: [...html.matchAll(/url\(#([^)]+)\)/g)].map((m) => m[1]),
  };
}

describe("icons", () => {
  test("fillDrawing reads the fill look of a theSVG UI icon and the ids of its masks", () => {
    const { html, ids } = fillDrawing(readIcon("download"));
    assert.deepEqual(ids, ["download-fill-h0", "download-fill-h1", "download-fill-h2"]);
    assert.deepEqual(idsOf(html).defined, ids);
    assert.match(html, /^<defs><mask id="download-fill-h0"/);
    assert.ok(!html.includes("download-outline"), "not the outline look");
  });

  test("fillDrawing refuses a module with no fill look, and markup other than shapes", () => {
    const module = (markup) =>
      `export const XFillIcon = /* @__PURE__ */ make(${JSON.stringify(markup)}, "XFillIcon", []);`;
    assert.deepEqual(fillDrawing(module('<path d="M0 0L24 24"/>')), {
      html: '<path d="M0 0L24 24"/>',
      ids: [],
    });
    assert.throws(() => fillDrawing("export {};"), /no fill drawing/);
    assert.throws(() => fillDrawing(module("<script>alert(1)</script>")), /<script> is not allowed/);
    assert.throws(() => fillDrawing(module('<path d="M0 0" onclick="x()"/>')), /onclick is not allowed/);
    assert.throws(() => fillDrawing(module('<image href="https://example.com/x.png"/>')), /<image> is not allowed/);
  });

  test("inlineIcons draws each icon in place, each copy with mask ids of its own", () => {
    const html = inlineIcons(
      '<a><svg class="icon icon--sm" aria-hidden="true"><use href="#i-download"/></svg></a>' +
        '<svg class="icon" aria-hidden="true"><use href="#i-download"/></svg>' +
        '<svg class="icon icon--md" aria-hidden="true"><use href="#i-chevron-right"/></svg>',
      { readIcon },
    );
    assert.ok(!html.includes("<use"));
    assert.deepEqual(
      [
        ...html.matchAll(
          /<svg class="([^"]+)" viewBox="0 0 24 24" overflow="visible" aria-hidden="true" data-icon="([a-z-]+)">/g,
        ),
      ].map((m) => [m[1], m[2]]),
      [
        ["icon icon--sm", "download"],
        ["icon", "download"],
        ["icon icon--md", "chevron-right"],
      ],
    );
    const { defined, referenced } = idsOf(html);
    assert.equal(new Set(defined).size, defined.length, "ids are unique");
    assert.ok(referenced.length > 0);
    for (const id of referenced) assert.ok(defined.includes(id), id);
  });

  test("inlineIcons names the page and the icon it cannot draw", () => {
    assert.throws(
      () =>
        inlineIcons('<svg class="icon" aria-hidden="true"><use href="#i-no-such-icon"/></svg>', {
          readIcon,
          page: "docs/metrics.html",
        }),
      /site\/docs\/metrics\.html: icon "no-such-icon" is not a theSVG UI icon/,
    );
    assert.throws(
      () => inlineIcons('<svg class="icon"><use href="#i-download"/></svg>', { readIcon }),
      /site\/index\.html: <use href="#i-download"\/> is not in the form/,
    );
  });
});

describe("assertSafeOut", () => {
  test("accepts tmp/site, the tests' folders and new folders outside the repository", () => {
    for (const out of [
      path.join(ROOT, "tmp", "site"),
      path.join(ROOT, "tmp", "site-test-abc"),
      path.join(os.tmpdir(), "skopos-site-no-such-folder"),
    ]) {
      assert.equal(assertSafeOut(out, ROOT), out);
    }
  });

  test("refuses the repository, its ancestors and other folders inside it", () => {
    for (const out of [
      ROOT,
      path.dirname(ROOT),
      path.parse(ROOT).root,
      path.join(ROOT, "site"),
      path.join(ROOT, "tmp"),
      path.join(ROOT, "tmp", "worktrees"),
      path.join(ROOT, "tmp", "site-canvas"),
      path.join(ROOT, "tmp", "site", "nested"),
      path.join(ROOT, "ui", "dist"),
    ]) {
      assert.throws(() => assertSafeOut(out, ROOT), /^Error: refusing/, out);
    }
  });

  test("refuses a folder that is not empty and holds no previous build", (t) => {
    const dir = tempOut();
    t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
    fs.writeFileSync(path.join(dir, "notes.txt"), "keep me");
    assert.throws(() => assertSafeOut(dir, ROOT), /refusing/);
    fs.writeFileSync(path.join(dir, "index.html"), "previous build");
    fs.writeFileSync(path.join(dir, "tokens.css"), "previous build");
    assert.equal(assertSafeOut(dir, ROOT), dir);
  });
});

describe("build", () => {
  const release = parseRelease(releaseJson());
  let out;
  let html;

  before(() => {
    out = tempOut();
    build({ release, out, root: ROOT });
    html = fs.readFileSync(path.join(out, "index.html"), "utf8");
  });
  after(() => fs.rmSync(out, { recursive: true, force: true }));

  test("leaves no placeholder", () => {
    assert.ok(!html.includes("{{"));
  });

  test("every relative link and source exists in the output", () => {
    const css = fs.readFileSync(path.join(out, "site.css"), "utf8");
    const refs = [
      ...[...html.matchAll(/\s(?:href|src)="([^"]+)"/g)].map((m) => m[1]),
      ...[...css.matchAll(/url\("?([^")]+)"?\)/g)].map((m) => m[1]),
    ].filter((ref) => !ref.startsWith("#") && !/^[a-z]+:/.test(ref));
    assert.ok(refs.length > 0);
    for (const ref of refs) assert.ok(fs.existsSync(path.join(out, ...ref.split("/"))), ref);
  });

  test("links each installer once, with its address, name and size", () => {
    const links = [...html.matchAll(/<a\s[^>]*data-asset="([^"]+)"[^>]*>/g)];
    assert.deepEqual(links.map((m) => m[1]).sort(), [...ASSET_SUFFIXES].sort());
    for (const [tag, suffix] of links) {
      const asset = release.assets[suffix];
      assert.ok(tag.includes(`href="${asset.url}"`), tag);
      assert.ok(tag.includes(`data-name="${asset.name}"`), tag);
      assert.ok(tag.includes(`data-size="${asset.size}"`), tag);
    }
  });

  test("offers the rpm in the Linux card only once the release has it", (t) => {
    assert.ok(!html.includes("x86_64.rpm"));
    const rpmOut = tempOut();
    t.after(() => fs.rmSync(rpmOut, { recursive: true, force: true }));
    const withIt = parseRelease(withRpm(releaseJson()));
    build({ release: withIt, out: rpmOut, root: ROOT });
    const page = fs.readFileSync(path.join(rpmOut, "index.html"), "utf8");
    const links = [...page.matchAll(/<a\s[^>]*data-asset="([^"]+)"[^>]*>/g)].map((m) => m[1]);
    assert.deepEqual(links.sort(), [...ASSET_SUFFIXES, "x86_64.rpm"].sort());
    const linux = /<article class="platform" data-os="linux">[\s\S]*?<\/article>/.exec(page)[0];
    assert.ok(linux.includes(`href="${withIt.assets["x86_64.rpm"].url}"`), linux);
    assert.ok(linux.includes("Fedora and RHEL package"), linux);
    assert.ok(linux.includes("EPEL"), linux);
  });

  test("offers the arm64 installers in the Linux and Windows cards only once the release has them", (t) => {
    for (const suffix of Object.keys(ARM64)) assert.ok(!html.includes(suffix), suffix);
    const armOut = tempOut();
    t.after(() => fs.rmSync(armOut, { recursive: true, force: true }));
    const withThem = parseRelease(withArm64(withRpm(releaseJson())));
    build({ release: withThem, out: armOut, root: ROOT });
    const page = fs.readFileSync(path.join(armOut, "index.html"), "utf8");
    const links = [...page.matchAll(/<a\s[^>]*data-asset="([^"]+)"[^>]*>/g)].map((m) => m[1]);
    assert.deepEqual(links.sort(), [...ASSET_SUFFIXES, "x86_64.rpm", ...Object.keys(ARM64)].sort());
    const card = (os) =>
      new RegExp(`<article class="platform" data-os="${os}">[\\s\\S]*?</article>`).exec(page)[0];
    const linux = card("linux");
    for (const suffix of ["aarch64.AppImage", "arm64.deb", "aarch64.rpm"]) {
      assert.ok(linux.includes(`href="${withThem.assets[suffix].url}"`), suffix);
    }
    assert.ok(linux.includes("Arm64 AppImage"), linux);
    const windows = card("windows");
    assert.ok(windows.includes(`href="${withThem.assets["arm64-setup.exe"].url}"`), windows);
    assert.ok(windows.includes("Arm64 installer"), windows);
  });

  test("every image has alt text and the size of its file", () => {
    const imgs = [...html.matchAll(/<img\s[^>]*>/g)].map((m) => m[0]);
    assert.ok(imgs.length > 0);
    for (const img of imgs) {
      assert.match(img, /\salt="[^"]*"/, img);
      const width = /\swidth="(\d+)"/.exec(img)?.[1];
      const height = /\sheight="(\d+)"/.exec(img)?.[1];
      assert.ok(width && height, img);
      const src = /\ssrc="(images\/[^"]+\.png)"/.exec(img)?.[1];
      if (src) {
        const file = fs.readFileSync(path.join(out, ...src.split("/")));
        assert.deepEqual({ width: Number(width), height: Number(height) }, pngSize(file), src);
      }
    }
  });

  test("draws every icon inline as theSVG's fill drawing, with ids unique on its page", () => {
    for (const page of ["index.html", "docs/metrics.html", "docs/privacy.html"]) {
      const text = fs.readFileSync(path.join(out, ...page.split("/")), "utf8");
      assert.ok(!text.includes("#i-"), page);
      assert.ok(text.includes(' data-icon="'), page);
      assert.match(
        text,
        /<!-- Icons: theSVG UI icons [^>]*\(MIT License, Copyright \(c\) 2025 thesvg\.org\)[^>]*-->/,
        page,
      );
      const { defined, referenced } = idsOf(text);
      assert.equal(new Set(defined).size, defined.length, `${page}: ids are unique`);
      for (const id of referenced) assert.ok(defined.includes(id), `${page}: ${id}`);
    }
  });

  test("names the social card in each page's head, with absolute addresses, and ships it", () => {
    const card = fs.readFileSync(path.join(out, "social-card.png"));
    assert.deepEqual(pngSize(card), CARD);
    assert.ok(card.length <= MAX_BYTES, `social-card.png has ${card.length} bytes`);
    for (const page of ["index.html", "docs/metrics.html", "docs/privacy.html"]) {
      const text = fs.readFileSync(path.join(out, ...page.split("/")), "utf8");
      const head = text.slice(0, text.indexOf("</head>"));
      const meta = {};
      for (const [, key, content] of head.matchAll(/<meta (?:property|name)="([^"]+)" content="([^"]*)">/g)) {
        assert.ok(!Object.hasOwn(meta, key), `${page}: ${key} twice`);
        meta[key] = content;
      }
      assert.equal(meta["og:type"], "website", page);
      assert.equal(meta["og:site_name"], "SkoposIDE", page);
      assert.equal(meta["og:url"], page === "index.html" ? SITE_URL : SITE_URL + page, page);
      assert.equal(meta["og:title"], /<title>([^<]+)<\/title>/.exec(head)?.[1], page);
      assert.equal(meta["og:description"], meta.description, page);
      assert.equal(meta["og:image"], `${SITE_URL}social-card.png`, page);
      assert.equal(meta["og:image:type"], "image/png", page);
      assert.equal(meta["og:image:width"], String(CARD.width), page);
      assert.equal(meta["og:image:height"], String(CARD.height), page);
      assert.match(meta["og:image:alt"] ?? "", /^SkoposIDE, .{40,}[a-z]$/, page);
      assert.equal(meta["twitter:card"], "summary_large_image", page);
    }
  });

  test("the social card loads the site's own files, from the paths the site serves them at", () => {
    const files = [...cardFiles(ROOT)].filter(([rel]) => rel !== "card.html");
    assert.ok(files.some(([rel]) => rel.startsWith("fonts/")));
    assert.ok(files.some(([rel]) => rel.startsWith("images/")));
    for (const [rel, source] of files) {
      assert.deepEqual(fs.readFileSync(path.join(out, ...rel.split("/"))), fs.readFileSync(source), rel);
    }
  });

  test("copies the tokens, the five fonts, the icon and the two scripts, and writes no links", () => {
    assert.deepEqual(
      fs.readFileSync(path.join(out, "tokens.css")),
      fs.readFileSync(path.join(ROOT, "ui", "src", "design", "tinyorbit.css")),
    );
    assert.deepEqual(fs.readdirSync(path.join(out, "fonts")).sort(), FONT_FILES);
    assert.ok(fs.existsSync(path.join(out, "icon.svg")));
    for (const script of ["site.js", "ribbon.js"]) {
      assert.deepEqual(
        fs.readFileSync(path.join(out, script)),
        fs.readFileSync(path.join(ROOT, "site", script)),
        script,
      );
    }
    for (const entry of fs.readdirSync(out, { recursive: true })) {
      assert.ok(!fs.lstatSync(path.join(out, entry)).isSymbolicLink(), entry);
    }
  });
});

describe("cli", () => {
  function releaseFile(t, json) {
    const dir = tempOut();
    t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
    const file = path.join(dir, "release.json");
    fs.writeFileSync(file, JSON.stringify(json));
    return file;
  }

  test("an invalid release leaves the previous build as it was", (t) => {
    const out = tempOut();
    t.after(() => fs.rmSync(out, { recursive: true, force: true }));
    fs.writeFileSync(path.join(out, "index.html"), "previous build");
    fs.writeFileSync(path.join(out, "tokens.css"), "previous build");
    const json = releaseJson();
    json.assets = json.assets.filter((asset) => asset.name !== "SkoposIDE_0.6.1_x64-setup.exe");
    const file = releaseFile(t, json);
    assert.throws(() => cli(["--out", out, "--release-json", file], { root: ROOT }), /x64-setup\.exe/);
    assert.deepEqual(fs.readdirSync(out).sort(), ["index.html", "tokens.css"]);
    assert.equal(fs.readFileSync(path.join(out, "index.html"), "utf8"), "previous build");
  });

  test("builds from a release file without asking GitHub", (t) => {
    const out = tempOut();
    t.after(() => fs.rmSync(out, { recursive: true, force: true }));
    const file = releaseFile(t, releaseJson());
    const fetchRelease = () => {
      throw new Error("must not fetch when --release-json is given");
    };
    const result = cli(["--out", out, "--release-json", file], { root: ROOT, fetchRelease });
    assert.equal(result.release.tag, "v0.6.1");
    assert.equal(result.out, out);
    assert.ok(fs.readFileSync(path.join(out, "index.html"), "utf8").includes("SkoposIDE_0.6.1_x64-setup.exe"));
  });

  test("rejects unknown arguments and a missing --out", () => {
    assert.throws(() => cli([], { root: ROOT }), /usage/);
    assert.throws(() => cli(["--out"], { root: ROOT }), /usage/);
    assert.throws(() => cli(["--out", "tmp/site", "--publish"], { root: ROOT }), /unknown argument/);
  });
});
// TinyOrbit colors as sRGB channels from 0 to 1, following var() references. A dark token falls
// back to the palette in the first block.
const TOKENS_CSS = fs.readFileSync(path.join(ROOT, "ui", "src", "design", "tinyorbit.css"), "utf8");
function tokenRgb(name, theme = "light") {
  const blocks = [...TOKENS_CSS.matchAll(/([^{}]+)\{([^{}]*)\}/g)];
  const light = blocks.filter((m) => /:root\b|\[data-theme="light"\]/.test(m[1]));
  const dark = blocks.filter((m) => /\[data-theme="dark"\]/.test(m[1]));
  for (const [, , body] of theme === "dark" ? [...dark, ...light] : light) {
    const found = new RegExp(`(?:^|[\\s;])${name}:\\s*([^;]+);`).exec(body);
    if (!found) continue;
    const value = found[1].trim();
    const ref = /^var\((--[\w-]+)\)$/.exec(value);
    if (ref) return tokenRgb(ref[1], theme);
    assert.match(value, /^#[0-9a-f]{6}$/i, name);
    return [1, 3, 5].map((i) => parseInt(value.slice(i, i + 2), 16) / 255);
  }
  throw new Error(`no token ${name}`);
}

function over(top, alpha, bottom) {
  return top.map((channel, i) => alpha * channel + (1 - alpha) * bottom[i]);
}

function contrast(a, b) {
  const linear = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  const luminance = ([r, g, bl]) => 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(bl);
  const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (high + 0.05) / (low + 0.05);
}

// The length of an MP4 in seconds, from its movie header (mvhd): duration over timescale.
function mp4Seconds(file) {
  const data = fs.readFileSync(file);
  const at = data.indexOf("mvhd", 0, "latin1");
  assert.ok(at > 0, `${file}: no movie header`);
  const [timescale, duration] =
    data[at + 4] === 1
      ? [data.readUInt32BE(at + 24), Number(data.readBigUInt64BE(at + 28))]
      : [data.readUInt32BE(at + 16), data.readUInt32BE(at + 20)];
  return duration / timescale;
}

// Budget of the landing page's clips, in bytes: the MP4 files of all twenty (10.3 MB as
// rendered), which only a visitor who plays every one fetches.
const ALL_CLIPS_MP4 = 11_000_000;

describe("page", () => {
  const release = parseRelease(releaseJson());
  const template = fs.readFileSync(path.join(ROOT, "site", "index.html"), "utf8");
  const css = fs.readFileSync(path.join(ROOT, "site", "site.css"), "utf8");
  let out;
  let html;

  before(() => {
    out = tempOut();
    build({ release, out, root: ROOT });
    html = fs.readFileSync(path.join(out, "index.html"), "utf8");
  });
  after(() => fs.rmSync(out, { recursive: true, force: true }));

  test("shows Microsoft's own Store badge, served by the site, linking to the Store listing", () => {
    const { storeId } = JSON.parse(
      fs.readFileSync(path.join(ROOT, "crates", "skopos-app", "msix", "store.json"), "utf8"),
    );
    const href = `href="https://apps.microsoft.com/detail/${storeId}"`;
    const img = '<img src="images/ms-store-badge.svg" alt="Download from the Microsoft Store" width="161" height="44">';
    assert.ok(html.includes(`<a class="store-badge store-badge--sm" ${href}>${img}</a>`), "the Windows row");
    for (const id of ["hero-store", "cta-store"]) {
      // Hidden until site.js sees a Windows visitor.
      assert.ok(html.includes(`<a class="store-badge" id="${id}" ${href} hidden>${img}</a>`), id);
    }
    const badge = fs.readFileSync(path.join(out, "images", "ms-store-badge.svg"), "utf8");
    assert.match(badge, /^<svg width="161" height="44" viewBox="0 0 161 44"/);
    assert.doesNotMatch(badge, /<script|<foreignObject|\son[a-z]+=/i);
    assert.doesNotMatch(html, /get\.microsoft\.com/, "no request to Microsoft's servers");
  });

  test("has one h1, the landmarks and a skip link", () => {
    assert.equal(html.match(/<h1[\s>]/g)?.length, 1);
    for (const part of ['<header class="nav">', '<main id="main">', '<footer class="footer">']) {
      assert.ok(html.includes(part), part);
    }
    assert.ok(html.includes('<a class="skip" href="#main">Skip to content</a>'));
  });

  test("is dark, with one screenshot in the light theme", () => {
    assert.ok(html.includes('<html lang="en" data-theme="dark">'));
    assert.equal(html.match(/data-theme="light"/g)?.length, 1);
    assert.ok(html.includes('<figure class="shot themes__shot" data-theme="light">'));
  });

  test("draws two ribbons, each over its glow and hidden from assistive technology", () => {
    assert.equal(html.match(/<canvas[\s>]/g)?.length, 2);
    const ribbons = [
      ...html.matchAll(
        /<div class="glow" aria-hidden="true"><\/div>\s*<canvas class="ribbon" data-ribbon data-ribbon-angle="([0-9.]+)" data-ribbon-offset="([0-9.]+)" aria-hidden="true"><\/canvas>/g,
      ),
    ];
    assert.deepEqual(
      ribbons.map((m) => [m[1], m[2]]),
      [
        ["0.74", "4"],
        ["0.32", "11"],
      ],
    );
    assert.ok(html.includes('<script src="ribbon.js" defer></script>'));
  });

  test("gives each tab's panel and each feature the icon the app shows for its subject", () => {
    const panels = [
      ...template.matchAll(
        /<article class="panel" id="panel-[a-z]+">[\s\S]*?<span class="chip"><svg class="icon icon--md" aria-hidden="true"><use href="#i-([a-z0-9-]+)"\/><\/svg><\/span>\s*<h3 class="panel__title">([^<]+)<\/h3>/g,
      ),
    ];
    assert.deepEqual(Object.fromEntries(panels.map((m) => [m[2], m[1]])), {
      "A cluster at a glance": "layout-dashboard", // the Overview tab
      "Node topology": "layout-grid", // the Node topology tab
      "Live resource tables": "list", // a resource list's tab
      "Filter by any column": "search", // the filter box above a list
      "YAML beside the API docs": "pen", // the dock's edit tab
      "Tabs, splits and windows": "columns-2", // Split right
      "Keyboard first": "command", // the Command palette
    });
    const features = [
      ...template.matchAll(
        /<p class="overline overline--accent feature__over"><svg class="icon icon--sm" aria-hidden="true"><use href="#i-([a-z0-9-]+)"\/><\/svg>([^<]+)<\/p>/g,
      ),
    ];
    assert.deepEqual(Object.fromEntries(features.map((m) => [m[2], m[1]])), {
      Catalog: "layout-grid", // the Catalog's hotbar button and tab
      "Cloud accounts": "plus", // the Add clusters from a cloud account command
      Resources: "scroll-text", // the dock's logs tab
      "Resource map": "network", // the Resource map command
      "Apps and metrics": "package", // the Helm section
      Network: "arrow-left-right", // the Port Forwarding page
      "AI agents": "sparkles", // the agent panel
      "Under the hood": "cpu",
    });
  });

  test("lays the window's parts out as seven panels with a tab each, six with a clip and one with a canvas picture", () => {
    const tabs = /<div class="tabs" id="window-tabs">([\s\S]*?)\n    <\/div>\n  <\/section>/.exec(html)?.[1] ?? "";
    // The tab row is hidden until site.js turns the stacked panels into tabs.
    assert.ok(tabs.includes('<div class="tabs__list" role="tablist" aria-label="Parts of the window" hidden>'));
    const buttons = [
      ...tabs.matchAll(
        /<button class="tabs__tab" type="button" role="tab" id="tab-([a-z]+)" aria-controls="panel-([a-z]+)">([^<]+)<span class="tabs__fill" aria-hidden="true"><\/span><\/button>/g,
      ),
    ];
    assert.deepEqual(
      buttons.map((m) => m[3]),
      ["Overview", "Topology", "Tables", "Filter", "YAML", "Splits", "Palette"],
    );
    for (const [, tab, panel] of buttons) assert.equal(tab, panel);
    const panels = [...tabs.matchAll(/<article class="panel" id="panel-([a-z]+)">([\s\S]*?)<\/article>/g)];
    assert.deepEqual(
      panels.map((m) => m[1]),
      buttons.map((m) => m[1]),
    );
    for (const [, id, body] of panels) {
      assert.match(body, /<h3 class="panel__title">[^<]+<\/h3>/, id);
      assert.match(body, /<ul class="ticks ticks--rows">/, id);
      if (id === "tables") {
        // The one picture among the tabs, and not the first tab's: it waits for its tab.
        assert.match(body, /<figure class="panel__media">\s*<img src="images\/canvas-pods\.png" [^>]*class="panel__later" loading="lazy"/, id);
        continue;
      }
      // The panel's clip: site.js plays it while its tab shows and takes the tab's time from it.
      const video = /<figure class="clip">\s*(<video\s[^>]*>)/.exec(body)?.[1] ?? "";
      const name = /\sdata-poster="video\/clip-(view-[a-z]+)\.webp"/.exec(video)?.[1];
      assert.equal(name, `view-${id}`, id);
      const seconds = Number(/\sdata-seconds="([0-9.]+)"/.exec(video)?.[1]);
      const real = mp4Seconds(path.join(out, "video", `clip-${name}.mp4`));
      assert.ok(Math.abs(seconds - real) < 0.15, `${id}: data-seconds ${seconds} against a clip of ${real} s`);
      assert.doesNotMatch(body, /<img /, id);
    }
    // Nothing is selected or hidden in the markup: without the script every panel shows.
    assert.doesNotMatch(tabs, /aria-selected|panel--off|role="tabpanel"/);
    // With the tabs on, every picture has one frame, so a tab change moves nothing below it.
    assert.match(css, /\n\.tabs--on \.tabs__panels \{\s*display: grid;\s*\}/);
    assert.match(css, /\n\.tabs--on \.panel \{\s*grid-area: 1 \/ 1;/);
    // The picture's frame has a clip's shape and the room of a clip's bar under it.
    assert.match(css, /\n\.tabs--on \.panel__media \{\s*aspect-ratio: 1280 \/ 708;\s*margin-bottom: 50px;\s*\}/);
    assert.match(css, /\n\.clip__bar \{\s*display: flex;\s*gap: 6px;\s*margin-top: 14px;\s*\}/);
    assert.match(css, /\n\.clip__button \{[^}]*\bheight: 36px;/);
    // A panel is one column: its clip or picture first, at the width of the page, then its
    // text, which comes first in the markup. Under 980 px the text is first again.
    assert.match(css, /\n\.panel \{\s*display: grid;\s*grid-template-columns: minmax\(0, 1fr\);\s*align-content: start;\s*gap: 32px;/);
    assert.match(css, /\n\.panel > \.clip,\s*\.panel > \.panel__media \{\s*order: -1;\s*\}/);
    assert.match(css, /@media \(max-width: 980px\) \{[\s\S]*?\n  \.panel > \.clip,\s*\.panel > \.panel__media \{\s*order: 0;\s*\}/);
    // A lazy picture that is not drawn is not fetched: the picture of a tab that does not show
    // first is drawn once its tab shows, or by the page's no-script style.
    assert.match(css, /\n\.panel__media img\.panel__later \{\s*display: none;\s*\}/);
    assert.match(css, /\n\.tabs--on \.panel:not\(\.panel--off\) \.panel__media img\.panel__later \{\s*display: block;\s*\}/);
    assert.equal(html.match(/class="panel__later"/g)?.length, 1);
    assert.match(html.slice(0, html.indexOf("</head>")), /<noscript>\s*<style>[\s\S]*\n\.panel__media img\.panel__later \{ display: block; \}\n<\/style>\s*<\/noscript>/);
  });

  test("sets the hero's copy beside a picture of the app, with a title whose second line takes turns", () => {
    const hero = /<section class="hero"[\s\S]*?<\/section>/.exec(html)?.[0] ?? "";
    assert.doesNotMatch(hero, /<video/);
    const picture = /<figure class="shot hero__shot">\s*(<img [^>]*>)\s*<\/figure>/.exec(hero)?.[1] ?? "";
    assert.match(picture, /^<img src="video\/tour-hero\.webp" alt="[^"]{40,}" width="2000" height="1104" /);
    // Above the fold and the largest thing shown first: fetched at once, ahead of the rest, and
    // light enough for that. A phone or a 1x desktop takes the copy that is half as wide.
    assert.doesNotMatch(picture, /loading="lazy"/);
    assert.match(picture, / fetchpriority="high" /);
    assert.match(picture, / srcset="video\/tour-hero-1000\.webp 1000w, video\/tour-hero\.webp 2000w" sizes="\(max-width: 980px\) 100vw, 920px" /);
    assert.match(css, /\n\.hero__shot \{[^}]*\bwidth: 920px;/);
    assert.match(css, /@media \(max-width: 980px\) \{[\s\S]*?\n  \.hero__shot \{\s*width: 100%;\s*\}/);
    const size = fs.statSync(path.join(out, "video", "tour-hero.webp")).size;
    assert.ok(size > 0 && size < 200_000, "the hero picture stays under 200 kB");
    const small = fs.statSync(path.join(out, "video", "tour-hero-1000.webp")).size;
    assert.ok(small > 0 && small < 70_000, "its smaller copy stays under 70 kB");
    const title = /<h1 class="hero__title" id="hero-title">A desktop IDE for <span class="grad grad--move hero__turn" id="hero-turn" data-turn="([^"]+)">the clusters you already run\.<\/span><\/h1>/.exec(hero);
    assert.ok(title, "the title and its first wording, which is what shows without the script");
    const phrases = title[1].split("|");
    assert.ok(phrases.length >= 2);
    for (const phrase of phrases) {
      assert.match(phrase, /^[a-zA-Z][^|!]*\.$/, phrase);
      assert.doesNotMatch(phrase, /\b(we|our|us)\b/i, phrase);
    }
    // The line keeps the height of two lines, so a shorter phrase moves nothing under it, and
    // has room under its last line for the descenders of the gradient text.
    assert.match(css, /\n\.hero__turn \{\s*min-height: 2\.26em;\s*padding-bottom: 0\.14em;\s*margin-bottom: -0\.14em;/);
  });

  test("shows a clip or a set of clips over each feature's three points", () => {
    const features = [...html.matchAll(/<section class="feature" aria-labelledby="feature-([a-z]+)-title">([\s\S]*?)<\/section>/g)].map((m) => [m[0], undefined, m[1], m[2]]);
    assert.deepEqual(
      features.map((m) => m[2]),
      ["catalog", "cloud", "resources", "map", "apps", "network", "agents"],
    );
    // The clip takes the width of the page, so the app in it is large enough to read, and the
    // points sit in a row under it; under 980 px they are one column again. No feature is flipped.
    assert.doesNotMatch(html + css, /feature--flip/);
    assert.match(css, /\n\.feature__body \{\s*margin-top: 48px;\s*display: grid;\s*grid-template-columns: minmax\(0, 1fr\);\s*gap: 40px;\s*\}/);
    assert.match(css, /\n\.points \{[^}]*grid-template-columns: repeat\(3, minmax\(0, 1fr\)\);/);
    assert.match(css, /@media \(max-width: 980px\) \{\s*\.hero__grid,\s*\.panel__text,\s*\.points \{\s*grid-template-columns: minmax\(0, 1fr\);\s*\}/);
    // A clip is never taller than the window.
    assert.match(
      css,
      /\n\.feature__body > \.clip,\s*\.feature__body > \.clipset,\s*\.panel > \.clip,\s*\.panel > \.panel__media \{\s*width: 100%;\s*max-width: max\(480px, calc\(\(100vh - 180px\) \* 1280 \/ 708\)\);\s*margin-inline: auto;\s*\}/,
    );
    // A feature with several clips shows them as a set: a row of names that site.js turns into
    // tabs, then one item per clip, each with a line that says what it shows.
    const sets = {
      cloud: [
        ["cloud-aws", "AWS"],
        ["cloud-azure", "Azure"],
        ["cloud-gcp", "Google Cloud"],
        ["cloud-signin", "Sign in again"],
      ],
      apps: [
        ["apps", "Lists and metrics"],
        ["apps-helm", "Upgrade and roll back"],
        ["apps-tools", "Managed tools"],
      ],
      network: [
        ["network", "Port forwards"],
        ["network-tunnel", "Add a tunnel"],
        ["network-reach", "Reachability"],
      ],
    };
    for (const [, , id, body] of features) {
      assert.match(body, new RegExp(`<h2 class="section__title" id="feature-${id}-title">[^<]+</h2>`), id);
      assert.equal(body.match(/<li class="point">/g)?.length, 3, `${id}: three points`);
      const names = [...body.matchAll(/<video\s[^>]*\sdata-poster="video\/clip-([a-z-]+)\.webp"/g)].map((m) => m[1]);
      if (!sets[id]) {
        assert.deepEqual(names, [id]);
        assert.doesNotMatch(body, /clipset|<figcaption/, id);
        continue;
      }
      assert.deepEqual(names, sets[id].map(([name]) => name), id);
      const row = /<div class="clipset">\s*<div class="clipset__list" role="tablist" aria-label="Clips of [^"]+" hidden>([\s\S]*?)<\/div>/.exec(body)?.[1] ?? "";
      assert.deepEqual(
        [...row.matchAll(/<button class="clipset__tab" type="button" role="tab" id="cliptab-([a-z-]+)" aria-controls="clipitem-([a-z-]+)">([^<]+)<\/button>/g)].map((m) => [m[1], m[2], m[3]]),
        sets[id].map(([name, text]) => [name, name, text]),
        id,
      );
      const items = [...body.matchAll(/<div class="clipset__item" id="clipitem-([a-z-]+)">\s*<figure class="clip">([\s\S]*?)<\/figure>\s*<\/div>/g)];
      assert.deepEqual(items.map((m) => m[1]), names, id);
      for (const [, name, item] of items) {
        assert.match(item, new RegExp(`\\sdata-poster="video/clip-${name}\\.webp"`), name);
        assert.match(item, /<figcaption class="clip__caption">[^<]{30,}\.<\/figcaption>/, name);
      }
      // Nothing is selected or hidden in the markup: without the script the clips follow one another.
      assert.doesNotMatch(body, /aria-selected|role="tabpanel"|clipset--on/, id);
    }
    // With the names on, a set's clips share one cell, so picking another moves nothing below.
    assert.match(css, /\n\.clipset--on \{\s*display: grid;\s*grid-template-columns: minmax\(0, 1fr\);\s*\}/);
    assert.match(css, /\n\.clipset--on \.clipset__item \{\s*grid-area: 2 \/ 1;\s*\}/);
    assert.match(css, /\n\.clipset--on \.clipset__item--off \{\s*visibility: hidden;\s*\}/);
  });

  test("keeps every clip silent, looping and unfetched until it is played", () => {
    const videos = [...html.matchAll(/<figure class="clip">\s*(<video\s[^>]*>)([\s\S]*?)<\/figure>/g)];
    assert.equal(videos.length, 20);
    // Every video is a clip, and each clip has one more: its copy for a browser with scripts off.
    assert.equal(html.match(/<video[\s>]/g)?.length, 40);
    assert.equal(html.match(/<noscript><video[\s>]/g)?.length, 20);
    const size = (rel) => fs.statSync(path.join(out, ...rel.split("/"))).size;
    let mp4 = 0;
    const seen = new Set();
    for (const [, video, all] of videos) {
      const name = /\sdata-poster="video\/clip-([a-z-]+)\.webp"/.exec(video)?.[1];
      assert.ok(name && !seen.has(name), `a clip of its own: ${video}`);
      seen.add(name);
      // With scripts off nothing turns data-poster into a poster, and a video with the browser's
      // controls and no poster draws a grey box. The copy in <noscript>, which a browser reads
      // only then, is the same clip with its poster; the page's no-script style swaps the two.
      const copy = /<\/video>\s*<noscript>(<video\s[^>]*>)<source src="([^"]+)" type="video\/mp4"><source src="([^"]+)" type="video\/webm"><\/video><\/noscript>/.exec(all);
      assert.ok(copy, `${name}: a no-script copy`);
      assert.equal(copy[1], video.replace(` data-poster="video/clip-${name}.webp"`, ` poster="video/clip-${name}.webp"`).replace(/ data-seconds="[0-9.]+"/, ""), name);
      assert.deepEqual([copy[2], copy[3]], [`video/clip-${name}.mp4`, `video/clip-${name}.webm`], name);
      const rest = all.replace(/<noscript>[\s\S]*?<\/noscript>/, "");
      // The browser's controls serve without the script; site.js swaps them for the bar.
      for (const word of ["controls", "muted", "loop", "playsinline", 'preload="none"', 'width="1280"', 'height="708"']) {
        assert.ok(video.includes(` ${word}`), `${name}: ${word}`);
      }
      // No clip starts from the markup: site.js starts the one in view, unless less motion is asked for.
      assert.doesNotMatch(video, /\sautoplay\b/, name);
      assert.match(video, /\saria-label="A clip of [^"]{40,}"/, name);
      const sources = [...rest.matchAll(/<source src="([^"]+)" type="([^"]+)">/g)].map((m) => [m[1], m[2]]);
      assert.deepEqual(sources, [
        [`video/clip-${name}.mp4`, "video/mp4"],
        [`video/clip-${name}.webm`, "video/webm"],
      ]);
      assert.doesNotMatch(rest, /<track/, `${name}: nothing is said in a clip, so it has no captions`);
      for (const [src] of sources) assert.ok(size(src) > 0 && size(src) < 1_200_000, src);
      assert.ok(size(`video/clip-${name}.webp`) < 120_000, `${name}: the poster stays under 120 kB`);
      const seconds = mp4Seconds(path.join(out, "video", `clip-${name}.mp4`));
      assert.ok(seconds >= 4 && seconds <= 10, `${name}: ${seconds} s`);
      mp4 += size(`video/clip-${name}.mp4`);
      const bar = /<div class="clip__bar" hidden>([\s\S]*?)<\/div>/.exec(rest)?.[1] ?? "";
      assert.match(bar, /<button class="clip__button" type="button" data-clip="toggle" aria-label="Play the clip">/, name);
      assert.match(bar, /<button class="clip__button" type="button" data-clip="restart" aria-label="Play the clip from its start">/, name);
    }
    // The markup makes a browser with scripts on fetch nothing of a clip: outside <noscript> no
    // video has a poster. Each names its first frame in data-poster, which site.js fetches when
    // the clip is close to the window.
    assert.doesNotMatch(html.replace(/<noscript>[\s\S]*?<\/noscript>/g, ""), /<video\s[^>]*\sposter="/);
    assert.equal(html.match(/\sdata-poster="/g)?.length, 20);
    const bare = /<noscript>\s*<style>([\s\S]*?)<\/style>\s*<\/noscript>/.exec(html.slice(0, html.indexOf("</head>")))?.[1] ?? "";
    assert.deepEqual(bare.trim().split("\n"), [
      ".clip > .clip__video { display: none; }",
      ".clip > noscript > .clip__video { display: block; }",
      ".panel__media img.panel__later { display: block; }",
    ]);
    // A visitor who watches every clip fetches one format of each.
    assert.ok(mp4 < ALL_CLIPS_MP4, `the twenty clips together: ${mp4} bytes`);
    assert.match(html, /<p class="features__note">[^<]*design canvas[^<]*no sound[^<]*<\/p>/);
    assert.ok(!fs.existsSync(path.join(out, "video", "launch.mp4")), "the 45-second tour is gone");
  });

  test("hides the orbit frame, its stars and the wordmark from assistive technology", () => {
    assert.ok(html.includes('<div class="frame" aria-hidden="true"></div>'));
    const rules = html.match(/<div class="rule"[^>]*>/g) ?? [];
    assert.equal(rules.length, 9);
    for (const rule of rules) assert.equal(rule, '<div class="rule" aria-hidden="true">');
    assert.equal(html.match(/class="rule__star /g)?.length, 18);
    assert.ok(html.includes('<div class="wordmark" aria-hidden="true">SkoposIDE</div>'));
  });

  test("marks no download card without the script", () => {
    assert.ok(!html.includes("platform--mine"));
    for (const os of ["mac", "windows", "linux"]) {
      assert.ok(html.includes(`<article class="platform" data-os="${os}">`), os);
    }
    assert.equal(html.match(/<span class="tag platform__tag" hidden>Your system<\/span>/g)?.length, 3);
    // Every installer starts as a line pill; site.js turns the visitor's into the white pill.
    for (const [tag] of html.matchAll(/<a\s[^>]*data-asset="[^"]+"[^>]*>/g)) {
      assert.ok(tag.includes('class="button button--line button--sm"'), tag);
    }
  });

  test("every in-page link has its target", () => {
    for (const [, id] of html.matchAll(/href="#([a-z][a-z0-9-]*)"/g)) {
      if (!id.startsWith("i-")) assert.ok(html.includes(`id="${id}"`), id);
    }
  });

  test("links only to the repository, its files, its releases and the sponsor page", () => {
    const urls = [...html.matchAll(/(?:href|src)="([a-z]+:[^"]*)"/g)].map((m) => m[1]);
    assert.ok(urls.length > 0);
    for (const url of urls) assert.match(url, SITE_LINK, url);
    assert.doesNotMatch(css, /https?:|@import/);
  });

  test("the hero and the call to action work without the script", () => {
    for (const id of ["hero-download", "cta-download"]) {
      assert.match(
        html,
        new RegExp(`<a class="button button--primary" id="${id}" href="#download">[^\\n]*<span data-label>Download</span>[^\\n]*</a>`),
        id,
      );
    }
    assert.ok(html.includes('v0.6.1<span id="hero-file"></span>'));
    assert.ok(html.includes('<p class="hero__alt" id="hero-alt" hidden></p>'));
  });

  test("shows the release in the hero, the stats, the cards, the downloads and the footer", () => {
    for (const text of [
      "Released 16 November 2026",
      "Everything here is in release 0.6.1",
      '<span class="stats__value">9.8 MB</span>',
      "The Windows installer is 9.8 MB.",
      'SkoposIDE <span class="grad">0.6.1</span></h2>',
      'Download <span class="grad">SkoposIDE 0.6.1</span></h2>',
      "chmod +x SkoposIDE_0.6.1_amd64.AppImage",
      "latest: v0.6.1 · 2026-11-16",
    ]) {
      assert.ok(html.includes(text), text);
    }
  });

  test("follows the copy rules outside code: no exclamation marks and no we", () => {
    const text = template
      .replace(/<!--[\s\S]*?-->/g, "")
      .replace(/<code>[\s\S]*?<\/code>/g, " ")
      .replace(/<!doctype html>/i, "")
      .replace(/<[^>]+>/g, " ");
    assert.doesNotMatch(text, /!/);
    assert.doesNotMatch(text, /\b(we|our|us)\b/i);
  });

  test("keeps every color in the tokens", () => {
    assert.doesNotMatch(template, /\sstyle="/);
    assert.doesNotMatch(css, /#[0-9a-f]{3,8}\b|rgba?\(|hsla?\(/i);
  });

  test("describes each canvas picture in its alt text", () => {
    const imgs = [...template.matchAll(/<img \{\{image:(canvas-[a-z-]+\.png)\}\} alt="([^"]*)"/g)];
    // The Tables tab, the Themes picture and the About dialog. Clips show the rest.
    assert.equal(imgs.length, 3);
    for (const [, name, alt] of imgs) assert.ok(alt.length >= 40, name);
  });

  test("takes every picture, the Themes one too, from the design canvas", () => {
    const names = [...template.matchAll(/\{\{image:([^}]+)\}\}/g)].map((m) => m[1]);
    assert.ok(names.includes("canvas-pods-drawer-light.png"));
    for (const name of names) assert.match(name, /^canvas-[a-z-]+\.png$/);
  });

  test("holds a closed lightbox dialog with a named close button for site.js", () => {
    const dialog = /<dialog class="lightbox" id="lightbox" aria-label="Enlarged picture">([\s\S]*?)<\/dialog>/.exec(template);
    assert.ok(dialog, "the dialog");
    assert.doesNotMatch(dialog[0], /\sopen[\s>]/);
    assert.match(dialog[1], /<button class="lightbox__close" type="button" aria-label="Close"><svg class="icon" aria-hidden="true"><use href="#i-x"\/><\/svg><\/button>/);
    assert.match(dialog[1], /<figcaption class="lightbox__caption" aria-hidden="true"><\/figcaption>/);
    assert.match(
      html,
      /<button class="lightbox__close" type="button" aria-label="Close"><svg class="icon" viewBox="0 0 24 24" overflow="visible" aria-hidden="true" data-icon="x">/,
      "the close icon is drawn inline",
    );
  });

  test("links the metrics docs from the menu, the metrics point and the footer", () => {
    assert.equal(html.match(/href="docs\/metrics\.html"/g)?.length, 3);
    assert.ok(html.includes('<a class="point__link" href="docs/metrics.html">'));
  });

  test("sets page text in colors with at least 4.5:1 contrast", () => {
    // --text-tertiary (gray-500) measures 4.37:1 on white, below the spec's 4.5:1 for text.
    const rules = [...css.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)];
    const pageText = rules
      .filter((m) => /(^|[;\s])color:\s*var\(--text-tertiary\)/.test(m[2]))
      .map((m) => m[1].trim().replace(/\s+/g, " "));
    assert.deepEqual(pageText, []);
  });

  test("keeps a focus outline that forced-colors mode can show", () => {
    // Forced colors drop box shadows, so the ring needs an outline; a transparent one shows there.
    const rules = [...css.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)];
    const removed = rules.flatMap((m) =>
      [...m[2].matchAll(/(?:^|;)\s*(outline(?:-style|-width)?)\s*:\s*([^;]*)/g)]
        .filter(([, , value]) => value.split(/\s+/).some((word) => /^(none|hidden|0[a-z%]*)$/i.test(word)))
        .map(([, property, value]) => `${m[1].trim()} { ${property}: ${value.trim()} }`),
    );
    assert.deepEqual(removed, []);
    assert.match(css, /\n:focus-visible \{[^}]*outline: 2px solid var\(--orbit-300\);/);
  });

  test("fills no control with orbit: the primary action is the white pill", () => {
    const rules = [...css.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)];
    const filled = rules
      .filter((m) => /\.button/.test(m[1]))
      .filter((m) => /background(-color)?:[^;]*var\(--(orbit-500|orbit-600|surface-accent)\)/.test(m[2]))
      .map((m) => m[1].trim());
    assert.deepEqual(filled, []);
    assert.match(css, /\n\.button--primary \{[^}]*background: var\(--surface-inverse\);[^}]*color: var\(--text-inverse\);/);
  });

  test("stops the gradient drift, the tabs' own advance and the transitions under reduced motion", () => {
    const block = /@media \(prefers-reduced-motion: reduce\) \{\n([\s\S]*?)\n\}/.exec(css)?.[1] ?? "";
    assert.match(block, /\.grad--move \{\s*animation: none;\s*\}/);
    assert.match(block, /\.button,[^{]*\.hero__turn,[^{]*\{\s*transition: none;\s*\}/);
    // site.js moves to the next tab when the line under the current one has filled: no line, no move.
    assert.match(block, /\.tabs--auto \.tabs__tab\[aria-selected="true"\] \.tabs__fill \{\s*animation: none;\s*\}/);
  });

  test("keeps the gradient text readable in forced colors", () => {
    const block = /@media \(forced-colors: active\) \{\n([\s\S]*?)\n\}/.exec(css)?.[1] ?? "";
    assert.match(block, /\.grad \{\s*background: none;\s*color: CanvasText;\s*\}/);
  });

  test("drops the ribbons in forced colors, so the text sits on the system background", () => {
    // Forced colors repaint text in CanvasText but leave a canvas as drawn: dark under a light theme.
    const block = /@media \(forced-colors: active\) \{\n([\s\S]*?)\n\}/.exec(css)?.[1] ?? "";
    assert.match(block, /\.ribbon \{\s*display: none;\s*\}/);
  });

  test("backs the copy over each ribbon with a scrim that grows with it", () => {
    // A fixed-size scrim left the copy's last lines on the bare ribbon once the copy grew taller.
    assert.ok(!/class="scrim/.test(html), "no fixed-size scrim in the page");
    for (const copy of ["hero__copy", "cta__copy"]) {
      assert.match(css, new RegExp(`\\n\\.${copy} \\{[^}]*width: fit-content;`), copy);
    }
    const plate = /\n\.hero__copy::before,\n\.cta__copy::before \{([^}]*)\}/.exec(css)?.[1] ?? "";
    assert.match(plate, /position: absolute;/);
    assert.match(plate, /z-index: -1;/);
    const [, top, side] = /inset: -(\d+)px -(\d+)px;/.exec(plate) ?? [];
    const [, blur] = /filter: blur\((\d+)px\);/.exec(plate) ?? [];
    assert.ok(blur, "the plate has soft edges");
    // Two blur radii in from both edges the plate keeps 97.7% of its color on each axis.
    assert.ok(Number(top) >= 2 * blur && Number(side) >= 2 * blur, "the plate reaches past the copy");
    // Opacity rather than color-mix(), which browsers before 2023 lack.
    assert.match(plate, /background: var\(--gray-950\);/, "the plate is gray-950");
    const [, share] = /opacity: (0\.\d+);/.exec(plate) ?? [];
    assert.ok(share, "the plate lets the ribbon through");
    // The ribbon's brightest pixels reach white.
    const behind = over(tokenRgb("--gray-950"), Number(share) * 0.977 ** 2, [1, 1, 1]);
    for (const name of ["--text-secondary", "--text-link"]) {
      const ratio = contrast(tokenRgb(name, "dark"), behind);
      assert.ok(ratio >= 4.5, `${name} at ${ratio.toFixed(2)}:1`);
    }
  });

  test("mentions the Next release mark only when something on the page carries it", () => {
    const marks = html.match(/class="badge next-release"/g)?.length ?? 0;
    assert.equal(/marked Next release/.test(html), marks > 0);
  });

  test("lets the call to action grow with its copy, so zoomed text is not cut off", () => {
    const rules = [...css.matchAll(/\n\s*\.cta \{([^}]*)\}/g)].map((m) => m[1]);
    assert.ok(rules.length > 0);
    assert.match(rules[0], /min-height: 540px;/);
    for (const rule of rules) assert.doesNotMatch(rule, /(^|[;\s])height:/);
  });

  test("gives each color-mix() a fallback for browsers without it, except shadows", () => {
    // A var() inside color-mix() defers the check to computed time, so a browser without it
    // resets the property instead of keeping an earlier declaration: the fallbacks sit in an
    // @supports block. A shadow or a filter that drops only loses its glow.
    const condition = "@supports not (color: color-mix(in srgb, red 50%, transparent)) {";
    const start = css.indexOf(condition);
    assert.ok(start >= 0, "the fallback block");
    let end = -1;
    for (let i = start + condition.length - 1, depth = 0; i < css.length; i++) {
      if (css[i] === "{") depth += 1;
      if (css[i] === "}" && --depth === 0) {
        end = i + 1;
        break;
      }
    }
    const rulesOf = (text) =>
      [...text.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((m) => ({
        selectors: m[1].split(",").map((s) => s.trim().replace(/\s+/g, " ")),
        declarations: m[2]
          .split(";")
          .map((d) => d.trim())
          .filter(Boolean)
          .map((d) => [d.slice(0, d.indexOf(":")).trim(), d.slice(d.indexOf(":") + 1).trim()]),
      }));
    const fallbacks = rulesOf(css.slice(start + condition.length, end - 1));
    const missing = [];
    for (const rule of rulesOf(css.slice(0, start) + css.slice(end))) {
      for (const [property, value] of rule.declarations) {
        if (!value.includes("color-mix(") || /^(box-shadow|filter)$/.test(property)) continue;
        for (const selector of rule.selectors) {
          const covered = fallbacks.some(
            (f) =>
              f.selectors.includes(selector) &&
              f.declarations.some(([p, v]) => p === property && !v.includes("color-mix(")),
          );
          if (!covered) missing.push(`${selector} { ${property} }`);
        }
      }
    }
    assert.deepEqual(missing, []);
  });

  test("hides the orbit frame and its stars on narrow screens", () => {
    const block = /@media \(max-width: 760px\) \{\n([\s\S]*?)\n\}/.exec(css)?.[1] ?? "";
    assert.match(block, /\.frame,\s*\.rule__star,\s*\.nav__links \{\s*display: none;\s*\}/);
  });
});

describe("privacy page", () => {
  const release = parseRelease(releaseJson());
  let out;
  let html;

  before(() => {
    out = tempOut();
    build({ release, out, root: ROOT });
    html = fs.readFileSync(path.join(out, "docs", "privacy.html"), "utf8");
  });
  after(() => fs.rmSync(out, { recursive: true, force: true }));

  test("renders with its title, no placeholder left and no telemetry", () => {
    assert.ok(!html.includes("{{"));
    assert.ok(html.includes("<title>Privacy · SkoposIDE docs</title>"));
    assert.match(html, /no telemetry/);
  });

  test("every relative link and source exists, from the page's folder", () => {
    const refs = [...html.matchAll(/\s(?:href|src)="([^"#]+)(?:#[^"]*)?"/g)]
      .map((m) => m[1])
      .filter((ref) => !/^[a-z]+:/.test(ref));
    assert.ok(refs.length > 0);
    for (const ref of refs) {
      assert.ok(fs.existsSync(path.join(out, "docs", ...ref.split("/"))), ref);
    }
  });

  test("the home page's Legal links lead to it", () => {
    const index = fs.readFileSync(path.join(out, "index.html"), "utf8");
    const legal = index.slice(index.indexOf('<nav aria-label="Legal">'));
    assert.ok(legal.includes('<li><a href="docs/privacy.html">Privacy</a></li>'));
  });
});

describe("docs pages", () => {
  const release = parseRelease(releaseJson());
  const template = fs.readFileSync(path.join(ROOT, "site", "docs", "metrics.html"), "utf8");
  let out;
  let html;

  before(() => {
    out = tempOut();
    build({ release, out, root: ROOT });
    html = fs.readFileSync(path.join(out, "docs", "metrics.html"), "utf8");
  });
  after(() => fs.rmSync(out, { recursive: true, force: true }));

  test("renders the metrics page with no placeholder left", () => {
    assert.ok(!html.includes("{{"));
    assert.ok(html.includes("latest: v0.6.1 · 2026-11-16"));
  });

  test("every relative link and source exists, from the page's folder", () => {
    const refs = [...html.matchAll(/\s(?:href|src)="([^"#]+)(?:#[^"]*)?"/g)]
      .map((m) => m[1])
      .filter((ref) => !/^[a-z]+:/.test(ref));
    assert.ok(refs.length > 0);
    for (const ref of refs) {
      assert.ok(fs.existsSync(path.join(out, "docs", ...ref.split("/"))), ref);
    }
  });

  test("every image has alt text and the size of its file", () => {
    const imgs = [...html.matchAll(/<img\s[^>]*>/g)].map((m) => m[0]);
    assert.ok(imgs.some((img) => img.includes("../images/canvas-settings-metrics.png")));
    for (const img of imgs) {
      assert.match(img, /\salt="[^"]*"/, img);
      const src = /\ssrc="\.\.\/(images\/[^"]+\.png)"/.exec(img)?.[1];
      if (!src) continue;
      const file = fs.readFileSync(path.join(out, ...src.split("/")));
      const width = Number(/\swidth="(\d+)"/.exec(img)?.[1]);
      const height = Number(/\sheight="(\d+)"/.exec(img)?.[1]);
      assert.deepEqual({ width, height }, pngSize(file), src);
    }
  });

  test("every icon it uses has its symbol, and every in-page link its target", () => {
    for (const [, id] of html.matchAll(/href="#(i-[a-z0-9-]+)"/g)) {
      assert.ok(html.includes(`<symbol id="${id}"`), id);
    }
    for (const [, id] of html.matchAll(/href="#([a-z][a-z0-9-]*)"/g)) {
      if (!id.startsWith("i-")) assert.ok(html.includes(`id="${id}"`), id);
    }
  });

  test("has one h1, the landmarks, a skip link and the dark theme", () => {
    assert.equal(html.match(/<h1[\s>]/g)?.length, 1);
    for (const part of ['<header class="nav">', '<main id="main"', '<footer class="footer">']) {
      assert.ok(html.includes(part), part);
    }
    assert.ok(html.includes('<a class="skip" href="#main">Skip to content</a>'));
    assert.ok(html.includes('<html lang="en" data-theme="dark">'));
    assert.ok(html.includes('<a href="metrics.html" aria-current="page">Docs</a>'));
  });

  test("links only to the repository, its files, its releases and the sponsor page", () => {
    const urls = [...html.matchAll(/(?:href|src)="([a-z]+:[^"]*)"/g)].map((m) => m[1]);
    for (const url of urls) assert.match(url, SITE_LINK, url);
  });

  test("follows the copy rules outside code: no exclamation marks and no we", () => {
    const text = template
      .replace(/<code>[\s\S]*?<\/code>/g, " ")
      .replace(/<!doctype html>/i, "")
      .replace(/<[^>]+>/g, " ");
    assert.doesNotMatch(text, /!/);
    assert.doesNotMatch(text, /\b(we|our|us)\b/i);
    assert.doesNotMatch(template, /\sstyle="/);
  });

  test("names the settings the app shows and the series its queries read", () => {
    const settings = fs.readFileSync(
      path.join(ROOT, "ui", "src", "features", "settings", "ClusterSettingsScreen.tsx"),
      "utf8",
    );
    for (const label of [
      "Detect",
      "Prometheus or Mimir in the cluster",
      "Prometheus-compatible URL",
      "metrics-server only",
      "Namespace",
      "Service",
      "Port",
      "Scheme",
      "Path prefix",
      "Tenant",
      "URL",
      "Authentication",
    ]) {
      assert.ok(settings.includes(`label: "${label}"`) || settings.includes(`label="${label}"`), label);
      assert.ok(template.includes(label), label);
    }
    const metrics = path.join(ROOT, "crates", "skopos-core", "src", "metrics");
    const queries = fs.readFileSync(path.join(metrics, "templates.rs"), "utf8");
    const series = new Set([...template.matchAll(/<code>([a-z_]+_(?:total|bytes|bucket|info|phase|requests|limits|allocatable|capacity))<\/code>/g)].map((m) => m[1]));
    assert.ok(series.size >= 20, `${series.size} series`);
    for (const name of series) assert.ok(queries.includes(`"${name}"`), name);
    const detect = fs.readFileSync(path.join(metrics, "detect.rs"), "utf8");
    for (const value of ["kube-prometheus-stack-prometheus", "operated-prometheus", "http-web", "monitoring"]) {
      assert.ok(detect.includes(`"${value}"`) && template.includes(value), value);
    }
  });
});
