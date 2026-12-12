import { expect, test } from "vitest";
import packageJson from "../../../package.json?raw";
import viteConfig from "../../../vite.config.ts?raw";

/** Every TypeScript source of the UI, by its path from the UI folder (`/src/…`). */
const SOURCES: Record<string, string> = import.meta.glob<string>(
  "/src/**/*.{ts,tsx}",
  { query: "?raw", import: "default", eager: true },
);

const TAURI_FILES = ["/src/ipc/transport/tauri.ts", "/src/platform/tauri.ts"];

/** The files only the web bundle may hold. */
const WEB_ONLY = [
  "/src/ipc/transport/edition.web.ts",
  "/src/ipc/transport/externalUrl.ts",
  "/src/ipc/transport/socket.ts",
  "/src/ipc/transport/streams.ts",
  "/src/ipc/transport/tabId.ts",
  "/src/ipc/transport/web.ts",
  "/src/ipc/transport/wire.ts",
  "/src/platform/edition.web.ts",
  "/src/platform/web.ts",
];

/** How each build resolves a source import without an extension (vite.config.ts). */
const DESKTOP_EXTENSIONS = [".ts", ".tsx"];
const WEB_EXTENSIONS = [".web.ts", ".ts", ".tsx"];

const STATIC_IMPORT =
  /^\s*(?:import|export)\s+(?!type\s)(?:[\w\s{},*$]*?\sfrom\s*)?["']([^"']+)["']/gm;
const DYNAMIC_IMPORT = /\bimport\(\s*["']([^"']+)["']\s*\)/g;

function isTest(path: string): boolean {
  return path.startsWith("/src/test/") || /\.test\.tsx?$/.test(path);
}

/** The modules a source loads at run time; `import type` and `export type` load nothing. */
function importsOf(text: string): string[] {
  const found: string[] = [];
  for (const pattern of [STATIC_IMPORT, DYNAMIC_IMPORT]) {
    for (const match of text.matchAll(pattern)) {
      const spec = match[1];
      if (spec !== undefined) found.push(spec);
    }
  }
  return found;
}

function resolve(
  spec: string,
  from: string,
  extensions: readonly string[],
): string | null {
  const bare = spec.split("?")[0] ?? spec;
  const base = new URL(bare, `file://${from}`).pathname;
  const candidates = [
    base,
    ...extensions.map((extension) => base + extension),
    ...extensions.map((extension) => `${base}/index${extension}`),
  ];
  return candidates.find((path) => path in SOURCES) ?? null;
}

interface Graph {
  files: Set<string>;
  packages: Set<string>;
  /** Imports without an extension that match no source: a gap in this scan. */
  missing: string[];
}

/** Every source and package a build reaches from `main.tsx`. */
function walk(extensions: readonly string[]): Graph {
  const graph: Graph = { files: new Set(), packages: new Set(), missing: [] };
  const queue = ["/src/main.tsx"];
  while (queue.length > 0) {
    const path = queue.pop();
    if (path === undefined || graph.files.has(path)) continue;
    graph.files.add(path);
    for (const spec of importsOf(SOURCES[path] ?? "")) {
      if (!spec.startsWith(".") && !spec.startsWith("/")) {
        graph.packages.add(spec);
        continue;
      }
      const target = resolve(spec, path, extensions);
      if (target !== null) queue.push(target);
      else if (!/\.[a-z]+(\?.*)?$/.test(spec)) {
        graph.missing.push(`${path} imports ${spec}`);
      }
    }
  }
  return graph;
}

test("only the Tauri transport and the Tauri platform name @tauri-apps, apart from tests", () => {
  const naming = Object.entries(SOURCES)
    .filter(([path, text]) => !isTest(path) && /["']@tauri-apps\//.test(text))
    .map(([path]) => path)
    .sort();
  expect(naming).toEqual(TAURI_FILES);
});

test("only the two edition files have a web variant", () => {
  const variants = Object.keys(SOURCES)
    .filter((path) => /\.web\.tsx?$/.test(path))
    .sort();
  expect(variants).toEqual([
    "/src/ipc/transport/edition.web.ts",
    "/src/platform/edition.web.ts",
  ]);
});

test("the desktop build reaches the Tauri files and none of the web edition's", () => {
  const desktop = walk(DESKTOP_EXTENSIONS);
  expect(desktop.missing).toEqual([]);
  expect(desktop.files.has("/src/app/App.tsx")).toBe(true);
  expect(TAURI_FILES.filter((path) => desktop.files.has(path))).toEqual(
    TAURI_FILES,
  );
  expect(WEB_ONLY.filter((path) => desktop.files.has(path))).toEqual([]);
});

test("the web build reaches the web transport and platform, and nothing of Tauri", () => {
  const web = walk(WEB_EXTENSIONS);
  expect(web.missing).toEqual([]);
  expect(web.files.has("/src/app/App.tsx")).toBe(true);
  expect(web.files.has("/src/ipc/transport/web.ts")).toBe(true);
  expect(web.files.has("/src/platform/web.ts")).toBe(true);
  expect(TAURI_FILES.filter((path) => web.files.has(path))).toEqual([]);
  expect(
    [...web.packages].filter((name) => name.startsWith("@tauri-apps/")),
  ).toEqual([]);
});

test("pnpm build is unchanged and pnpm build:web builds the web edition into dist-web", () => {
  const { scripts } = JSON.parse(packageJson) as {
    scripts: Record<string, string>;
  };
  expect(scripts.build).toBe("tsc --noEmit && vite build");
  expect(scripts["build:web"]).toBe("tsc --noEmit && vite build --mode web");
  expect(viteConfig).toContain('".web.ts"');
  expect(viteConfig).toContain('outDir: web ? "dist-web" : "dist"');
});
