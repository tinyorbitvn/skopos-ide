import manrope400 from "@fontsource/manrope/files/manrope-latin-400-normal.woff2?url";
import manrope500 from "@fontsource/manrope/files/manrope-latin-500-normal.woff2?url";
import manrope600 from "@fontsource/manrope/files/manrope-latin-600-normal.woff2?url";
import { FIT_PAD, viaMark } from "./scene";

/**
 * What an export draws: `whole` is the whole drawing at 100% with the fit's room around
 * it, wherever the view is; `view` is the canvas as the user sees it.
 */
export type MapScope = "whole" | "view";

/** The most pixels an exported image holds; skopos-core's `write_map` checks the same (O22). */
export const MAX_PIXELS = 16_777_216;

const SVG_NS = "http://www.w3.org/2000/svg";
const XMLNS_NS = "http://www.w3.org/2000/xmlns/";

/** What the page's stylesheets give each element, written into its `style` (spec O §6.3). */
const INLINED = [
  "fill",
  "fill-opacity",
  "stroke",
  "stroke-width",
  "stroke-opacity",
  "stroke-dasharray",
  "stroke-linecap",
  "stroke-linejoin",
  "opacity",
  "visibility",
  "display",
  "font-family",
  "font-size",
  "font-weight",
  "text-anchor",
  "dominant-baseline",
] as const;

/** The Manrope weights `main.tsx` loads, from the latin files of `@fontsource/manrope`. */
const MANROPE: readonly (readonly [number, string])[] = [
  [400, manrope400],
  [500, manrope500],
  [600, manrope600],
];

export interface Size {
  width: number;
  height: number;
}

/** Image pixels per CSS pixel: 2, or less to stay within MAX_PIXELS (spec O22). */
export function exportScale(width: number, height: number): number {
  return Math.min(2, Math.sqrt(MAX_PIXELS / (width * height)));
}

/**
 * The image's size in pixels: the CSS size times `scale`, rounded. Near the limit,
 * rounding both sides up can pass MAX_PIXELS, which skopos-core refuses, so such a
 * size rounds down instead.
 */
export function imageSize(width: number, height: number, scale: number): Size {
  const rounded = {
    width: Math.round(width * scale),
    height: Math.round(height * scale),
  };
  if (rounded.width * rounded.height <= MAX_PIXELS) return rounded;
  return {
    width: Math.floor(width * scale),
    height: Math.floor(height * scale),
  };
}

let fetchedFonts: Promise<string> | null = null;

/** Forgets the fetched fonts, for a test that serves them again. */
export function resetFontsForTest(): void {
  fetchedFonts = null;
}

async function woff2DataUrl(url: string): Promise<string> {
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`Could not read the font ${url}: HTTP ${response.status}`);
  }
  const bytes = new Uint8Array(await response.arrayBuffer());
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return `data:font/woff2;base64,${btoa(binary)}`;
}

/**
 * `@font-face` rules for Manrope 400, 500 and 600 with each file as a data URL, one per
 * line, since an SVG drawn as an image loads nothing (spec O §6.3 step 4). The files
 * are fetched once per session. A file that cannot be read fails the export rather
 * than drawing its text in another font, and the next export reads the files again.
 */
export function manropeFontFaces(): Promise<string> {
  if (fetchedFonts === null) {
    const pending = Promise.all(
      MANROPE.map(
        async ([weight, url]) =>
          `@font-face { font-family: "Manrope"; font-style: normal; font-weight: ${weight}; ` +
          `src: url(${await woff2DataUrl(url)}) format("woff2"); }`,
      ),
    ).then((rules) => rules.join("\n"));
    pending.catch(() => {
      if (fetchedFonts === pending) fetchedFonts = null;
    });
    fetchedFonts = pending;
  }
  return fetchedFonts;
}

export interface ExportSvg {
  /** A detached copy of the map's SVG that draws alone. */
  svg: SVGSVGElement;
  /** Image pixels per CSS pixel. */
  scale: number;
  /** The image's size in pixels. */
  image: Size;
}

/** The drawing's extent, as MapCanvas writes it on its SVG: `x0 y0 x1 y1`. */
function extentOf(svg: SVGSVGElement): [number, number, number, number] {
  const values = (svg.getAttribute("data-extent") ?? "").split(" ").map(Number);
  if (values.length !== 4 || !values.every(Number.isFinite)) {
    throw new Error("The map is not drawn");
  }
  const [x0, y0, x1, y1] = values;
  return [x0, y0, x1, y1];
}

/**
 * The canvas's SVG as a document of its own (spec O §6.3 steps 1–4): every element
 * carries its computed paint and type in `style` and no `class`; a rect in the canvas's
 * background colour comes first, then `fontFaces` in a `style`. The view box is the
 * CSS size and the width and height are the image's, so the webview draws the vectors
 * at the image's resolution rather than scaling a smaller bitmap. For the whole map, the
 * CSS size is the drawing's extent with the fit's room around it, the drawing is moved
 * there at zoom 1, and the via marks take their size at zoom 1. The path's own edges are
 * left out and its dimming is not written (map layouts spec §10); the search's dimming stays.
 */
export function mapSvgForExport(
  canvas: HTMLElement,
  fontFaces: string,
  scope: MapScope,
): ExportSvg {
  const svg = canvas.querySelector<SVGSVGElement>(":scope > svg");
  if (!svg) throw new Error("The map is not drawn");
  const extent = scope === "whole" ? extentOf(svg) : null;
  const { width, height } = extent
    ? {
        width: extent[2] - extent[0] + 2 * FIT_PAD,
        height: extent[3] - extent[1] + 2 * FIT_PAD,
      }
    : svg.getBoundingClientRect();
  const scale = exportScale(width, height);
  const image = imageSize(width, height, scale);

  const copy = svg.cloneNode(true) as SVGSVGElement;
  const sources = [svg, ...svg.querySelectorAll<SVGElement>("*")];
  const copies = [copy, ...copy.querySelectorAll<SVGElement>("*")];
  // The map is saved at rest (map layouts spec §10): the path's dimming is taken off the page
  // while the styles are read, and put back before anything else runs.
  const offPath = [...svg.querySelectorAll<SVGElement>("[data-off-path]")].map(
    (el) => [el, el.getAttribute("data-off-path") ?? ""] as const,
  );
  for (const [el] of offPath) el.removeAttribute("data-off-path");
  try {
    sources.forEach((source, i) => {
      const computed = getComputedStyle(source);
      const target = copies[i];
      for (const name of INLINED) {
        target.style.setProperty(name, computed.getPropertyValue(name));
      }
      target.removeAttribute("class");
    });
  } finally {
    for (const [el, value] of offPath) el.setAttribute("data-off-path", value);
  }
  // The path's own edges are not drawn at rest, and nothing in the copy marks the path.
  for (const edge of copy.querySelectorAll('[data-rest="false"]'))
    edge.remove();
  for (const el of copy.querySelectorAll("[data-off-path], [data-path]")) {
    el.removeAttribute("data-off-path");
    el.removeAttribute("data-path");
  }
  // The selection's halo is saved at rest, whatever moment of its grow-in or blink the
  // export catches; its group keeps its own opacity, the dim one.
  for (const line of copy.querySelectorAll<SVGElement>(
    '[data-testid="map-halo"] > *',
  )) {
    line.style.removeProperty("opacity");
  }
  if (extent) {
    copy
      .querySelector(":scope > g")
      ?.setAttribute(
        "transform",
        `translate(${FIT_PAD - extent[0]} ${FIT_PAD - extent[1]})`,
      );
    // On the page a lane's name keeps to the view's left edge; the whole map has it in its column.
    for (const name of copy.querySelectorAll<SVGElement>(
      '[data-testid="map-lane-name"]',
    )) {
      name.setAttribute(
        "transform",
        `translate(${name.getAttribute("data-x") ?? "0"} 0)`,
      );
    }
    const { r, width: stroke } = viaMark(1);
    for (const mark of copy.querySelectorAll<SVGElement>(
      '[data-testid="map-via-mark"]',
    )) {
      mark.setAttribute("r", String(r));
      mark.style.setProperty("stroke-width", String(stroke));
    }
  }

  copy.setAttributeNS(XMLNS_NS, "xmlns", SVG_NS);
  copy.setAttribute("width", String(image.width));
  copy.setAttribute("height", String(image.height));
  copy.setAttribute("viewBox", `0 0 ${width} ${height}`);
  copy.setAttribute("preserveAspectRatio", "none");

  const background = document.createElementNS(SVG_NS, "rect");
  background.setAttribute("width", String(width));
  background.setAttribute("height", String(height));
  background.setAttribute("fill", getComputedStyle(canvas).backgroundColor);
  const fonts = document.createElementNS(SVG_NS, "style");
  fonts.textContent = fontFaces;
  copy.prepend(background, fonts);
  return { svg: copy, scale, image };
}

function loadImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () =>
      reject(new Error("The webview could not draw the map as an image"));
    image.src = url;
  });
}

/**
 * SVG text drawn on a canvas of `size` pixels, as a PNG data URL (spec O §6.3). The SVG
 * loads from a data URL, not a Blob URL: the app's CSP allows `data:` images only.
 */
async function drawPng(svg: string, size: Size): Promise<string> {
  const image = await loadImage(
    `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`,
  );
  const canvas = document.createElement("canvas");
  canvas.width = size.width;
  canvas.height = size.height;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("The webview cannot draw on a canvas");
  context.drawImage(image, 0, 0, size.width, size.height);
  return canvas.toDataURL("image/png");
}

/**
 * The whole map, or the canvas as the user sees it, as a PNG (spec O §6.3, O21, O22):
 * `png` is base64 without a `data:` prefix, and `scale` is the image's pixels per CSS
 * pixel.
 */
export async function renderMapPng(
  canvas: HTMLElement,
  scope: MapScope,
): Promise<{ png: string; scale: number }> {
  const { svg, scale, image } = mapSvgForExport(
    canvas,
    await manropeFontFaces(),
    scope,
  );
  const url = await drawPng(new XMLSerializer().serializeToString(svg), image);
  return { png: url.slice(url.indexOf(",") + 1), scale };
}
