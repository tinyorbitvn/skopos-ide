import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import mapExportRs from "../../../../crates/skopos-core/src/map_export.rs?raw";
import {
  exportScale,
  imageSize,
  MAX_PIXELS,
  manropeFontFaces,
  mapSvgForExport,
  renderMapPng,
  resetFontsForTest,
} from "./exportMap";

/** The properties spec O §6.3 step 2 copies, in its order. */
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
];

const CSS = `
.canvas { background-color: rgb(240, 241, 243); }
.svg { display: block; font-family: sans-serif; }
.line {
  fill: none;
  stroke: rgb(90, 100, 110);
  stroke-width: 1.5;
  stroke-dasharray: 4 3;
  stroke-linecap: round;
}
.dim { opacity: 0.25; }
.svg [data-off-path="true"] { opacity: 0.25; }
.label {
  fill: rgb(20, 22, 24);
  font-family: "Manrope", sans-serif;
  font-size: 12px;
  font-weight: 600;
  text-anchor: middle;
}
`;

/**
 * A canvas as MapCanvas draws it at zoom 0.5: an edge with its via mark, and a node dimmed
 * by the search, in a drawing that spans (-50, -20) to (950, 580).
 */
const MARKUP = `
<div class="canvas" data-testid="map-canvas">
  <svg class="svg" aria-hidden="true" data-extent="-50 -20 950 580">
    <g transform="translate(10 20) scale(0.5)">
      <g class="edge use"><path class="line" d="M0 0L10 10"/></g>
      <g><circle data-testid="map-via-mark" cx="5" cy="5" r="8" stroke-width="3"/></g>
      <g class="node dim" data-id="Pod/shop/web">
        <circle r="5"/><text class="label">web</text>
      </g>
    </g>
  </svg>
</div>`;

let sheet: HTMLStyleElement;

function canvasOf(width: number, height: number): HTMLElement {
  document.body.innerHTML = MARKUP;
  const canvas = document.querySelector<HTMLElement>(".canvas");
  const svg = canvas?.querySelector("svg");
  if (!canvas || !svg) throw new Error("no canvas");
  vi.spyOn(svg, "getBoundingClientRect").mockReturnValue(
    new DOMRect(0, 0, width, height),
  );
  return canvas;
}

/** Answers each font with the woff2 signature and its weight, as text. */
function serveFonts(status = 200) {
  const fetch = vi.fn(async (url: string) => {
    const weight = /latin-(\d00)-normal\.woff2$/.exec(url)?.[1] ?? "?";
    return new Response(`wOF2-${weight}`, { status });
  });
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

beforeEach(() => {
  sheet = document.createElement("style");
  sheet.textContent = CSS;
  document.head.append(sheet);
});

afterEach(() => {
  sheet.remove();
  document.body.innerHTML = "";
  resetFontsForTest();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("exportScale and imageSize", () => {
  it("draws a small canvas at twice its CSS size", () => {
    expect(exportScale(1000, 600)).toBe(2);
    expect(imageSize(1000, 600, 2)).toEqual({ width: 2000, height: 1200 });
  });

  it("clamps a 5000 × 5000 canvas to MAX_PIXELS", () => {
    const scale = exportScale(5000, 5000);
    expect(scale).toBeCloseTo(0.8192, 10);
    expect(imageSize(5000, 5000, scale)).toEqual({ width: 4096, height: 4096 });
    expect(MAX_PIXELS).toBe(4096 * 4096);
  });

  it("keeps MAX_PIXELS equal to the limit skopos-core checks", () => {
    const core = /pub const MAX_PIXELS: u64 = ([\d_]+);/.exec(mapExportRs);
    expect(Number(core?.[1].replaceAll("_", ""))).toBe(MAX_PIXELS);
  });

  it("rounds down when rounding would pass MAX_PIXELS", () => {
    const scale = exportScale(4000, 5000);
    // Rounded, 3664 × 4579 would be 240 pixels over the limit.
    expect(imageSize(4000, 5000, scale)).toEqual({ width: 3663, height: 4579 });
  });
});

describe("mapSvgForExport", () => {
  it("writes each element's computed paint and type into its style and drops its class", () => {
    const canvas = canvasOf(1000, 600);
    const page = canvas.querySelector("svg") as SVGSVGElement;
    const { svg } = mapSvgForExport(canvas, "", "view");
    const originals = [page, ...page.querySelectorAll<SVGElement>("*")];
    const copies = [
      svg,
      ...svg.querySelectorAll<SVGElement>(":scope > g, :scope > g *"),
    ];
    expect(copies).toHaveLength(originals.length);
    copies.forEach((copy, i) => {
      const computed = getComputedStyle(originals[i]);
      expect(copy.getAttribute("class")).toBeNull();
      expect([...copy.style].sort()).toEqual([...INLINED].sort());
      for (const name of INLINED) {
        expect([name, copy.style.getPropertyValue(name)]).toEqual([
          name,
          computed.getPropertyValue(name),
        ]);
      }
    });
    const line = svg.querySelector<SVGElement>("path");
    expect(line?.style.stroke).toBe("rgb(90, 100, 110)");
    expect(line?.style.getPropertyValue("stroke-width")).toBe("1.5");
    expect(line?.style.getPropertyValue("stroke-dasharray")).toBe("4 3");
    expect(line?.style.getPropertyValue("stroke-linecap")).toBe("round");
    const node = svg.querySelector<SVGElement>('[data-id="Pod/shop/web"]');
    expect(node?.style.opacity).toBe("0.25");
    const label = svg.querySelector<SVGElement>("text");
    expect(label?.style.fill).toBe("rgb(20, 22, 24)");
    expect(label?.style.getPropertyValue("font-family")).toBe(
      '"Manrope", sans-serif',
    );
    expect(label?.style.getPropertyValue("font-size")).toBe("12px");
    expect(label?.style.getPropertyValue("font-weight")).toBe("600");
    expect(label?.style.getPropertyValue("text-anchor")).toBe("middle");
    expect(svg.style.display).toBe("block");
    expect(svg.querySelector("g")?.getAttribute("transform")).toBe(
      "translate(10 20) scale(0.5)",
    );
  });

  it("saves the selection's halo at rest, whatever moment of its blink it catches", () => {
    const canvas = canvasOf(1000, 600);
    // Mid-blink, the halo's line has an opacity of its own; a dim halo's group keeps its own.
    canvas
      .querySelector("svg > g")
      ?.insertAdjacentHTML(
        "beforeend",
        '<g data-testid="map-halo" class="dim"><circle class="halo" r="31" style="opacity: 0.4"/></g>',
      );
    const { svg } = mapSvgForExport(canvas, "", "view");
    const halo = svg.querySelector<SVGElement>('[data-testid="map-halo"]');
    expect(halo?.style.opacity).toBe("0.25");
    expect(halo?.querySelector<SVGElement>("circle")?.style.opacity).toBe("");
  });

  it("saves the map at rest: no path edges and no path dimming, the search's dimming kept", () => {
    const canvas = canvasOf(1000, 600);
    // A path shows: one edge drawn only on it, one rest edge and a node off it, and a node off it
    // that the search dims too.
    canvas
      .querySelector("svg > g")
      ?.insertAdjacentHTML(
        "beforeend",
        '<g data-testid="map-edge" data-rest="false" data-path="true"><path class="line" d="M0 0L5 5"/></g>' +
          '<g data-testid="map-edge" data-rest="true" data-path="false" data-off-path="true"><path class="line" d="M0 9L5 9"/></g>' +
          '<g data-testid="map-line" data-path="true"><path class="line" d="M0 20L5 20"/></g>' +
          '<g class="node" data-id="Pod/shop/db" data-off-path="true"><circle r="5"/></g>' +
          '<g class="node dim" data-id="Pod/shop/api" data-off-path="true"><circle r="5"/></g>',
      );
    const before = canvas.innerHTML;
    const { svg } = mapSvgForExport(canvas, "", "view");
    expect(canvas.innerHTML).toBe(before);
    expect(svg.querySelectorAll('[data-rest="false"]')).toHaveLength(0);
    expect(svg.querySelectorAll('[data-testid="map-edge"]')).toHaveLength(1);
    expect(svg.querySelectorAll('[data-testid="map-line"]')).toHaveLength(1);
    expect(svg.querySelectorAll("[data-off-path], [data-path]")).toHaveLength(
      0,
    );
    const opacity = (sel: string) =>
      svg.querySelector<SVGElement>(sel)?.style.opacity;
    expect(opacity('[data-rest="true"]')).not.toBe("0.25");
    expect(opacity('[data-id="Pod/shop/db"]')).not.toBe("0.25");
    expect(opacity('[data-id="Pod/shop/api"]')).toBe("0.25");
  });

  it("puts the path's dimming back on the page even when reading a style fails", () => {
    const canvas = canvasOf(1000, 600);
    canvas
      .querySelector("svg > g")
      ?.insertAdjacentHTML(
        "beforeend",
        '<g class="node" data-id="Pod/shop/db" data-off-path="true"><circle r="5"/></g>',
      );
    const before = canvas.innerHTML;
    vi.spyOn(globalThis, "getComputedStyle").mockImplementation(() => {
      throw new Error("no style");
    });
    expect(() => mapSvgForExport(canvas, "", "view")).toThrow("no style");
    expect(canvas.innerHTML).toBe(before);
  });

  it("leaves the canvas on the page as it was", () => {
    const canvas = canvasOf(1000, 600);
    const before = canvas.innerHTML;
    mapSvgForExport(canvas, "", "view");
    expect(canvas.innerHTML).toBe(before);
  });

  it("puts a rect in the canvas's background colour first, then the fonts", () => {
    const canvas = canvasOf(1000, 600);
    const faces = '@font-face { font-family: "Manrope"; }';
    const { svg } = mapSvgForExport(canvas, faces, "view");
    const [background, fonts, drawing] = [...svg.children];
    expect(background.tagName).toBe("rect");
    expect(background.getAttribute("fill")).toBe("rgb(240, 241, 243)");
    expect(background.getAttribute("width")).toBe("1000");
    expect(background.getAttribute("height")).toBe("600");
    expect(fonts.tagName).toBe("style");
    expect(fonts.textContent).toBe(faces);
    expect(drawing.getAttribute("transform")).toBe(
      "translate(10 20) scale(0.5)",
    );
  });

  it("sizes the SVG as the image and views the canvas's CSS box", () => {
    const canvas = canvasOf(1000, 600);
    const result = mapSvgForExport(canvas, "", "view");
    expect(result.scale).toBe(2);
    expect(result.image).toEqual({ width: 2000, height: 1200 });
    expect(result.svg.getAttribute("width")).toBe("2000");
    expect(result.svg.getAttribute("height")).toBe("1200");
    expect(result.svg.getAttribute("viewBox")).toBe("0 0 1000 600");
    expect(result.svg.getAttribute("preserveAspectRatio")).toBe("none");
  });

  it("serialises to a standalone SVG document", () => {
    const { svg } = mapSvgForExport(canvasOf(1000, 600), "", "view");
    const text = new XMLSerializer().serializeToString(svg);
    expect(text.match(/xmlns="[^"]*"/g)).toEqual([
      'xmlns="http://www.w3.org/2000/svg"',
    ]);
    const parsed = new DOMParser().parseFromString(text, "image/svg+xml");
    expect(parsed.querySelector("parsererror")).toBeNull();
    expect(parsed.documentElement.namespaceURI).toBe(
      "http://www.w3.org/2000/svg",
    );
    expect(parsed.querySelector("text")?.textContent).toBe("web");
  });

  it("frames the whole drawing at 100% with the fit's room around it", () => {
    const canvas = canvasOf(400, 300);
    const result = mapSvgForExport(canvas, "", "whole");
    const [background, , drawing] = [...result.svg.children];
    // 1000 × 600 drawn, and 24 on each side.
    expect(result.svg.getAttribute("viewBox")).toBe("0 0 1048 648");
    expect(background.getAttribute("width")).toBe("1048");
    expect(background.getAttribute("height")).toBe("648");
    expect(drawing.getAttribute("transform")).toBe("translate(74 44)");
    expect(result.scale).toBe(2);
    expect(result.image).toEqual({ width: 2096, height: 1296 });
    const mark = result.svg.querySelector<SVGElement>(
      '[data-testid="map-via-mark"]',
    );
    expect(mark?.getAttribute("r")).toBe("4");
    expect(mark?.style.getPropertyValue("stroke-width")).toBe("1.5");
    // The page keeps its zoom.
    expect(canvas.querySelector("svg > g")?.getAttribute("transform")).toBe(
      "translate(10 20) scale(0.5)",
    );
  });

  it("puts each lane name back in its column for the whole map, and leaves it where the view has it", () => {
    const name =
      '<g data-testid="map-lane-name" data-lane="entry" data-x="4" transform="translate(310 0)">' +
      '<rect x="0" y="4" width="18" height="90"/><text>Entry</text></g>';
    const placed = (svg: SVGSVGElement) =>
      svg
        .querySelector('[data-testid="map-lane-name"]')
        ?.getAttribute("transform");
    const whole = canvasOf(400, 300);
    whole.querySelector("svg > g")?.insertAdjacentHTML("beforeend", name);
    expect(placed(mapSvgForExport(whole, "", "whole").svg)).toBe(
      "translate(4 0)",
    );
    // The page keeps the name where the view has it.
    expect(
      whole
        .querySelector('[data-testid="map-lane-name"]')
        ?.getAttribute("transform"),
    ).toBe("translate(310 0)");
    const view = canvasOf(400, 300);
    view.querySelector("svg > g")?.insertAdjacentHTML("beforeend", name);
    expect(placed(mapSvgForExport(view, "", "view").svg)).toBe(
      "translate(310 0)",
    );
  });

  it("refuses a whole map whose extent is not written", () => {
    const canvas = canvasOf(400, 300);
    canvas.querySelector("svg")?.removeAttribute("data-extent");
    expect(() => mapSvgForExport(canvas, "", "whole")).toThrow(
      "The map is not drawn",
    );
  });

  it("refuses a canvas with no drawing", () => {
    document.body.innerHTML = '<div class="canvas"></div>';
    const canvas = document.querySelector<HTMLElement>(".canvas");
    expect(() => mapSvgForExport(canvas as HTMLElement, "", "view")).toThrow(
      "The map is not drawn",
    );
  });
});

describe("manropeFontFaces", () => {
  it("embeds Manrope 400, 500 and 600 from the latin woff2 files as data URLs", async () => {
    const fetch = serveFonts();
    const css = await manropeFontFaces();
    expect(fetch.mock.calls.map(([url]) => url.split("/").pop())).toEqual([
      "manrope-latin-400-normal.woff2",
      "manrope-latin-500-normal.woff2",
      "manrope-latin-600-normal.woff2",
    ]);
    const rules = css.split("\n");
    expect(rules).toHaveLength(3);
    for (const [i, weight] of ["400", "500", "600"].entries()) {
      expect(rules[i]).toBe(
        `@font-face { font-family: "Manrope"; font-style: normal; font-weight: ${weight}; ` +
          `src: url(data:font/woff2;base64,${btoa(`wOF2-${weight}`)}) format("woff2"); }`,
      );
    }
  });

  it("fetches the files once per session", async () => {
    const fetch = serveFonts();
    const first = await manropeFontFaces();
    const second = await manropeFontFaces();
    expect(second).toBe(first);
    expect(fetch).toHaveBeenCalledTimes(3);
  });

  it("fails on a file it cannot read, and reads again next time", async () => {
    serveFonts(404);
    await expect(manropeFontFaces()).rejects.toThrow(
      /Could not read the font .*manrope-latin-400-normal\.woff2: HTTP 404/,
    );
    const fetch = serveFonts();
    await expect(manropeFontFaces()).resolves.toContain("font-weight: 600");
    expect(fetch).toHaveBeenCalledTimes(3);
  });
});

describe("renderMapPng", () => {
  let draws: { image: unknown; args: number[] }[];
  let canvases: [number, number][];
  let sources: string[];
  let imageFails: boolean;

  /** jsdom decodes no image: this one loads, or fails, as soon as it has a source. */
  class FakeImage {
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    set src(url: string) {
      sources.push(url);
      queueMicrotask(() => (imageFails ? this.onerror?.() : this.onload?.()));
    }
  }

  beforeEach(() => {
    draws = [];
    canvases = [];
    sources = [];
    imageFails = false;
    serveFonts();
    vi.stubGlobal("Image", FakeImage);
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
      drawImage: (image: unknown, ...args: number[]) =>
        draws.push({ image, args }),
    } as never);
    vi.spyOn(HTMLCanvasElement.prototype, "toDataURL").mockImplementation(
      function (this: HTMLCanvasElement, type?: string) {
        canvases.push([this.width, this.height]);
        return `data:${type};base64,iVBORw0KGgo=`;
      },
    );
  });

  it("draws the map at twice its size and returns base64 without a data: prefix", async () => {
    const result = await renderMapPng(canvasOf(1000, 600), "view");
    expect(result).toEqual({ png: "iVBORw0KGgo=", scale: 2 });
    expect(canvases).toEqual([[2000, 1200]]);
    expect(draws).toHaveLength(1);
    expect(draws[0].image).toBeInstanceOf(FakeImage);
    expect(draws[0].args).toEqual([0, 0, 2000, 1200]);
  });

  it("loads the SVG from a data URL, which the app's CSP allows", async () => {
    await renderMapPng(canvasOf(1000, 600), "view");
    const prefix = "data:image/svg+xml;charset=utf-8,";
    expect(sources).toHaveLength(1);
    expect(sources[0].startsWith(prefix)).toBe(true);
    const text = decodeURIComponent(sources[0].slice(prefix.length));
    expect(text.startsWith("<svg ")).toBe(true);
    expect(text).toContain('<rect width="1000" height="600"');
    expect(text).toContain(`base64,${btoa("wOF2-500")}`);
    expect(text).toContain(">web</text>");
  });

  it("draws a 5000 × 5000 map at 4096 × 4096", async () => {
    const result = await renderMapPng(canvasOf(5000, 5000), "view");
    expect(result.scale).toBeCloseTo(0.8192, 10);
    expect(canvases).toEqual([[4096, 4096]]);
  });

  it("fails when the webview cannot load the image", async () => {
    imageFails = true;
    await expect(renderMapPng(canvasOf(1000, 600), "view")).rejects.toThrow(
      "The webview could not draw the map as an image",
    );
    expect(draws).toEqual([]);
    expect(canvases).toEqual([]);
  });
});
