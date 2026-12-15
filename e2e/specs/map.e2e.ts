import fs from "node:fs";
import path from "node:path";
import { expectToast } from "../helpers/helm";
import { kubectl } from "../helpers/kube";
import { expectShape, pressTwice, tabTestId } from "../helpers/tabs";
import {
  byTestId,
  clickWhenShown,
  expectRows,
  expectRowsExactly,
  gone,
  openCluster,
  openResource,
  pickFilterSuggestion,
  pointerClick,
  revealNav,
  rowId,
  searchResources,
  shown,
  tableHeaders,
} from "../helpers/ui";

// e2e/helpers/fixtures.ts creates these objects before the app starts (spec E §18.3).
const KIND = "kind-skopos-e2e";
const NS = "skopos-e2e-map";
const GATEWAY_GROUP = "gateway.networking.k8s.io";
// The standard v1.7.0 kinds, in the order Network lists them (spec M2).
const NETWORK_GATEWAY_KINDS = [
  "gatewayclasses",
  "gateways",
  "listenersets",
  "httproutes",
  "grpcroutes",
  "tlsroutes",
  "tcproutes",
  "udproutes",
  "backendtlspolicies",
  "referencegrants",
];
// The test puts this annotation on the fixture's Pod (spec M31).
const FILTER_KEY = "skopos-e2e/filter";
const FILTER_VALUE = "found";

const DEPLOYMENT = `Deployment/${NS}/web`;
// Ids ending in "-" are prefixes of generated names.
const REPLICA_SET = `ReplicaSet/${NS}/web-`;
const POD = `Pod/${NS}/web-`;
const SERVICE = `Service/${NS}/web`;
const INGRESS = `Ingress/${NS}/web`;
const ROUTE = `HTTPRoute/${NS}/web`;
const GATEWAY = `Gateway/${NS}/edge`;
const CLASS = `GatewayClass//${NS}`;
const CONFIG = `ConfigMap/${NS}/web-config`;
const SECRET = `Secret/${NS}/web-secret`;
const ACCOUNT = `ServiceAccount/${NS}/web`;
const CLAIM = `PersistentVolumeClaim/${NS}/web-data`;
// The policies and the Argo CD objects (spec §3.3). The Application and its AppProject
// live in a namespace of their own, which stays hidden: the namespace view brings them in
// because the Application manages the Deployment.
const ARGO_NS = `${NS}-argocd`;
const NETPOL = `NetworkPolicy/${NS}/web-ingress`;
const CILIUM_POLICY = `CiliumNetworkPolicy/${NS}/web-l7`;
const APP = `Application/${ARGO_NS}/web`;
const PROJECT = `AppProject/${ARGO_NS}/${NS}`;
const OBJECTS = [
  DEPLOYMENT,
  REPLICA_SET,
  POD,
  SERVICE,
  INGRESS,
  ROUTE,
  GATEWAY,
  CLASS,
  CONFIG,
  SECRET,
  ACCOUNT,
  CLAIM,
  NETPOL,
  CILIUM_POLICY,
  APP,
  PROJECT,
];

// The ServiceAccount's access (spec O §8.3). The Role web-leader does not exist.
const READER_BINDING = `RoleBinding/${NS}/web-config-reader`;
const READER_ROLE = `Role/${NS}/web-config-reader`;
const VIEW_BINDING = "ClusterRoleBinding//skopos-e2e-map-web-view";
const VIEW_ROLE = "ClusterRole//view";
const LEADER_BINDING = `RoleBinding/${NS}/web-leader`;
const LEADER_ROLE = `Role/${NS}/web-leader`;
const ACCESS: [string, string, string][] = [
  [READER_BINDING, "binds", ACCOUNT],
  [VIEW_BINDING, "binds", ACCOUNT],
  [LEADER_BINDING, "binds", ACCOUNT],
  [READER_BINDING, "grants", READER_ROLE],
  [VIEW_BINDING, "grants", VIEW_ROLE],
  [LEADER_BINDING, "grants", LEADER_ROLE],
];
/** The one file with this extension that the app saved (see `saveDirOf` in helpers/env.ts). */
function saved(extension: string): Buffer {
  const dir = process.env.SKOPOS_E2E_SAVE_DIR ?? "";
  const names = fs
    .readdirSync(dir)
    .filter((name) => name.endsWith(`.${extension}`));
  expect(names).toHaveLength(1);
  return fs.readFileSync(path.join(dir, names[0]));
}

const until = (
  check: () => Promise<boolean>,
  timeoutMsg: string,
  timeout = 30000,
) => browser.waitUntil(check, { timeout, interval: 500, timeoutMsg });

const idMatch = (attr: string, id: string) =>
  id.endsWith("-") ? `[${attr}^="${id}"]` : `[${attr}="${id}"]`;

function node(id: string) {
  return $(`[data-testid="map-node"]${idMatch("data-id", id)}`);
}

function edge(from: string, rel: string, to: string) {
  return $(
    `[data-testid="map-edge"]${idMatch("data-from", from)}[data-rel="${rel}"]${idMatch("data-to", to)}`,
  );
}

/**
 * Waits until an element stays put for one poll. Opening the details pane narrows the
 * canvas, and the view refits on resize (spec E §8.2), so the nodes move just after a
 * selection; a click measured before that lands where the node was.
 */
async function stopped(element: WebdriverIO.Element): Promise<void> {
  let last = "";
  await browser.waitUntil(
    async () => {
      const now = JSON.stringify([
        await element.getLocation(),
        await element.getSize(),
      ]);
      const same = now === last;
      last = now;
      return same;
    },
    { timeout: 10000, interval: 250, timeoutMsg: "the node kept moving" },
  );
}

/** Whether the point `pointerClick` aims at, the ring's centre, hits the ring's own node. */
async function onTop(ring: WebdriverIO.Element): Promise<boolean> {
  return browser.execute((el: Element) => {
    const box = el.getBoundingClientRect();
    const x = Math.round(box.x + box.width / 2);
    const y = Math.round(box.y + box.height / 2);
    const own = el.closest('[data-testid="map-node"]');
    const hit = document
      .elementFromPoint(x, y)
      ?.closest('[data-testid="map-node"]');
    return own !== null && hit === own;
  }, ring as unknown as Element);
}

/**
 * Clicks a node's ring, so the click lands on the node and not between its parts,
 * and waits for the details pane of "‹Kind› ‹name›".
 *
 * The pane narrows the canvas and the view refits when its ResizeObserver reports, which
 * WebKit can deliver a second late. Until then a node by the right edge lies under the
 * pane, so the click waits for the ring to be on top; and a refit landing during the
 * click moves the node away, so the click is tried again. Selecting a selected node
 * changes nothing.
 */
async function select(id: string, label: string): Promise<void> {
  await node(id).waitForExist({ timeout: 30000 });
  const shows = async () => {
    const details = byTestId("map-details");
    return (
      (await details.isExisting()) &&
      (await details.getAttribute("aria-label")) === label
    );
  };
  await until(
    async () => {
      const ring = await node(id).$("circle");
      if (!(await onTop(ring))) return false;
      await stopped(ring);
      if (!(await onTop(ring))) return false;
      await pointerClick(ring);
      return browser
        .waitUntil(shows, { timeout: 3000, interval: 250 })
        .catch(() => false);
    },
    `selecting ${id} never showed the details of ${label}`,
  );
}

async function summaryCount(): Promise<number> {
  const text = await (await shown("map-summary")).getText();
  return Number.parseInt(text.replace(/,/g, ""), 10);
}

async function focus(): Promise<string | null> {
  const page = byTestId("map-page");
  return (await page.isExisting()) ? page.getAttribute("data-focus") : null;
}

const opacity = async (id: string) =>
  Number((await node(id).getCSSProperty("opacity")).value);

/** Opens a popover of the filters row, unless it is open. */
async function openFilter(which: "ns" | "kind"): Promise<void> {
  if (!(await byTestId(`map-${which}-popover`).isExisting())) {
    await clickWhenShown(`map-${which}-filter`);
  }
  await shown(`map-${which}-popover`);
}

/** Closes a popover with Escape from its search box (spec H59). */
async function closeFilter(which: "ns" | "kind"): Promise<void> {
  await clickWhenShown(`map-${which}-search`);
  await browser.keys("Escape");
  await gone(`map-${which}-popover`);
}

/** Checks or unchecks a box of an open popover. */
async function setBox(testId: string, checked: boolean): Promise<void> {
  const box = await shown(testId);
  if ((await box.isSelected()) !== checked) await box.click();
  await browser.waitUntil(async () => (await byTestId(testId).isSelected()) === checked, {
    timeout: 5000,
    timeoutMsg: `${testId} never turned ${checked ? "on" : "off"}`,
  });
}

/** Shows only `namespace`: Clear hides the listed namespaces, then its box shows it. */
async function onlyNamespace(namespace: string): Promise<void> {
  await openFilter("ns");
  if (await byTestId("map-ns-clear").isEnabled()) {
    await clickWhenShown("map-ns-clear");
  }
  await setBox(`map-ns-option-${namespace}`, true);
  await closeFilter("ns");
  await until(
    async () => (await byTestId("map-ns-filter").getText()) === namespace,
    `the Namespaces filter never showed only ${namespace}`,
  );
}

/** Chooses a layout and waits until it is the chosen one. */
async function chooseLayout(
  layout: "architecture" | "grouped" | "lanes" | "layered" | "force",
): Promise<void> {
  await clickWhenShown(`map-layout-${layout}`);
  await until(
    async () =>
      (await byTestId(`map-layout-${layout}`).$("input")).isSelected(),
    `the ${layout} layout was never chosen`,
  );
}

/** Waits until the map draws an edge for each relation. */
async function expectEdges(
  relations: [string, string, string][],
): Promise<void> {
  for (const [from, rel, to] of relations) {
    await edge(from, rel, to).waitForExist({
      timeout: 15000,
      timeoutMsg: `no ${rel} edge from ${from} to ${to}`,
    });
  }
}

/** The text of the details pane's fact `label`, once the pane lists it. */
async function fact(label: string): Promise<string> {
  const value = $(`[data-testid="map-fact"][data-label="${label}"] dd`);
  await value.waitForExist({
    timeout: 15000,
    timeoutMsg: `the details never listed ${label}`,
  });
  return value.getText();
}

/**
 * Whether the centre of each node lies inside the cluster row's Cluster-wide access group.
 * One call reads them all, so a refit cannot move the drawing between two of them.
 */
async function inAccessGroup(ids: string[]): Promise<boolean[]> {
  return inFrame('[data-testid="map-section"][data-section="access"]', ids);
}

/**
 * Picks a scope of the toolbar's Export menu, then a format in its submenu, and waits for
 * its toast.
 */
async function exportAs(
  scope: "whole" | "view",
  format: "png" | "pdf",
  toast: string,
): Promise<void> {
  // Each export saves under the same name, and an earlier toast may still show: the file
  // of an earlier export goes first, so only this one's can appear.
  const dir = process.env.SKOPOS_E2E_SAVE_DIR ?? "";
  const files = () => fs.readdirSync(dir).filter((name) => name.endsWith(`.${format}`));
  for (const name of files()) fs.rmSync(path.join(dir, name));
  const button = await shown("map-export");
  await button.waitForEnabled({ timeout: 15000 });
  await pointerClick(button);
  await clickWhenShown(`map-export-${scope}`);
  await clickWhenShown(`map-export-${scope}-${format}`);
  await gone(`map-export-${scope}-${format}`);
  await expectToast(toast);
  await until(async () => files().length === 1, `the ${format} export never saved its file`);
}

/** A PNG's width and height, from its IHDR chunk. */
function pngSize(png: Buffer): [number, number] {
  return [png.readUInt32BE(16), png.readUInt32BE(20)];
}

/**
 * The pixels an export of `width` × `height` CSS pixels holds: twice the size, or less to
 * stay within 16,777,216 pixels, as `exportMap.ts` scales it.
 */
function imagePixels(width: number, height: number): [number, number] {
  const scale = Math.min(2, Math.sqrt(16_777_216 / (width * height)));
  return [Math.round(width * scale), Math.round(height * scale)];
}

/** Whether two sizes differ by at most a pixel each way, which rounding allows. */
const near = (a: [number, number], b: [number, number]) =>
  Math.abs(a[0] - b[0]) <= 1 && Math.abs(a[1] - b[1]) <= 1;

/** What the canvas draws: its drawing's extent, and its CSS size. */
async function drawnSize(): Promise<{
  extent: number[];
  view: [number, number];
}> {
  return browser.execute(() => {
    const svg = document.querySelector('[data-testid="map-canvas"] > svg');
    const box = svg?.getBoundingClientRect();
    return {
      extent: (svg?.getAttribute("data-extent") ?? "").split(" ").map(Number),
      view: [box?.width ?? 0, box?.height ?? 0] as [number, number],
    };
  });
}

/**
 * Whether the centre of each node lies inside the frame `frame` selects: its own rectangle,
 * the frame's first child. One call reads them all, so a refit cannot move the drawing
 * between two of them.
 */
async function inFrame(frame: string, ids: string[]): Promise<boolean[]> {
  return browser.execute(
    (outer: string, wanted: string[]) => {
      const box = document
        .querySelector(`${outer} > rect`)
        ?.getBoundingClientRect();
      return wanted.map((selector) => {
        const r = document.querySelector(selector)?.getBoundingClientRect();
        if (!box || !r) return false;
        const x = r.x + r.width / 2;
        const y = r.y + r.height / 2;
        return x > box.left && x < box.right && y > box.top && y < box.bottom;
      });
    },
    frame,
    ids.map((id) => `[data-testid="map-node"]${idMatch("data-id", id)}`),
  );
}

/** How many selection halos are drawn, and how many of them around `id` (a prefix when it ends in "-"). */
async function halos(id: string): Promise<{ all: number; on: number }> {
  return browser.execute(
    (on) => ({
      all: document.querySelectorAll('[data-testid="map-halo"]').length,
      on: document.querySelectorAll(on).length,
    }),
    `[data-testid="map-halo"]${idMatch("data-for", id)}`,
  );
}

/** Waits until the selection's halo is drawn around `id` alone. */
async function haloOn(id: string, what: string): Promise<void> {
  await until(
    async () => {
      const { all, on } = await halos(id);
      return all === 1 && on === 1;
    },
    `the halo never ringed ${what} alone`,
  );
}

describe("resource map", () => {
  let pod = "";

  before(async () => {
    pod = (
      await kubectl([
        "-n",
        NS,
        "get",
        "pods",
        "-l",
        "app=web",
        "-o",
        "jsonpath={.items[0].metadata.name}",
      ])
    ).trim();
    await openCluster(KIND);
  });

  it("draws the fixture's objects and relations from the sidebar", async () => {
    await clickWhenShown("nav-map");
    await shown("map-ns-filter", 60000);
    // Only the fixture's namespace stays shown, so the drawing stays small.
    await onlyNamespace(NS);
    // A cluster with no saved layout opens on Architecture (map layouts spec §9).
    await until(
      async () =>
        (await byTestId("map-layout-architecture").$("input")).isSelected(),
      "the map did not open on Architecture",
    );
    // Layered draws every object as a node and every relation as a line.
    await chooseLayout("layered");
    for (const id of OBJECTS) {
      await node(id).waitForExist({
        timeout: 30000,
        timeoutMsg: `the map never drew ${id}`,
      });
    }
    const relations: [string, string, string][] = [
      [DEPLOYMENT, "owns", REPLICA_SET],
      [REPLICA_SET, "owns", POD],
      [SERVICE, "selects", POD],
      [INGRESS, "routes", SERVICE],
      [GATEWAY, "routes", ROUTE],
      [ROUTE, "routes", SERVICE],
      [GATEWAY, "class", CLASS],
      [POD, "mounts", CONFIG],
      [POD, "env", SECRET],
      [POD, "runsAs", ACCOUNT],
      [POD, "claims", CLAIM],
    ];
    for (const [from, rel, to] of relations) {
      await edge(from, rel, to).waitForExist({
        timeout: 15000,
        timeoutMsg: `no ${rel} edge from ${from} to ${to}`,
      });
    }
  });

  it("fills the page under the toolbar", async () => {
    const canvas = await shown("map-canvas");
    const { height } = await canvas.getSize();
    const viewport = await browser.execute(() => window.innerHeight);
    // The toolbar, the filters row and window chrome take well under half of the window.
    expect(height).toBeGreaterThan(viewport / 2);
  });

  it("shows the Gateway and its class waiting for a controller", async () => {
    expect(await node(GATEWAY).getAttribute("data-status")).toBe("warning");
    await select(GATEWAY, "Gateway edge");
    await until(
      async () =>
        (await byTestId("map-details").getText()).includes(
          "Not programmed yet",
        ),
      "the Gateway never read Not programmed yet",
    );
    await select(CLASS, `GatewayClass ${NS}`);
    await until(
      async () =>
        (await byTestId("map-details").getText()).includes(
          "Waiting for the controller",
        ),
      "the GatewayClass never read Waiting for the controller",
    );
  });

  it("shows the Pod's facts and connections, and a row selects the Service", async () => {
    await select(POD, `Pod ${pod}`);
    await haloOn(POD, "the Pod");
    const labels = await browser.execute(() =>
      Array.from(document.querySelectorAll('[data-testid="map-fact"]')).map(
        (el) => el.getAttribute("data-label"),
      ),
    );
    for (const label of ["Ready", "Restarts", "Node", "Age"]) {
      expect(labels).toContain(label);
    }
    const row = $(
      `[data-testid="map-connection"][data-id="${SERVICE}"][data-dir="in"]`,
    );
    await row.waitForExist({ timeout: 15000 });
    await row.click();
    await until(
      async () =>
        (await byTestId("map-details").getAttribute("aria-label")) ===
        "Service web",
      "the Service row never selected the Service",
    );
    await haloOn(SERVICE, "the Service");
  });

  it("opens the Pod in a new tab on a double-click, though the first click moves the map", async () => {
    // With no details open, the first click opens them, which narrows and refits the map.
    await clickWhenShown("map-details-close");
    await gone("map-details");
    const ring = await node(POD).$("circle");
    await until(() => onTop(ring), "the Pod's ring never came to the top");
    await stopped(ring);
    await pressTwice(ring);
    await expectShape("Resource map,*Pods");
    await until(
      async () =>
        (await browser.execute(() => window.location.hash)).endsWith(
          `/r/core/pods?object=${encodeURIComponent(`${NS}/${pod}`)}`,
        ),
      "the new tab never pointed at the Pod",
    );
    expect(await (await shown("detail-title", 30000)).getText()).toBe(pod);
    await clickWhenShown(
      (await tabTestId(0, "Pods")).replace(/^tab-/, "tab-close-"),
    );
    await expectShape("*Resource map");
    await shown("map-canvas", 30000);
  });

  it("opens the Deployment's object map at 2 hops; 1 hop draws less; Back returns", async () => {
    await select(DEPLOYMENT, "Deployment web");
    await clickWhenShown("map-details-focus");
    await until(
      async () => (await focus()) === DEPLOYMENT,
      "the object map never opened",
    );
    // The object map opens with its focus selected, so the Deployment has the halo.
    await haloOn(DEPLOYMENT, "the Deployment");
    expect(await (await byTestId("map-depth-2").$("input")).isSelected()).toBe(
      true,
    );
    await shown("map-summary");
    const twoHops = await summaryCount();
    await clickWhenShown("map-depth-1");
    await until(
      async () => (await summaryCount()) < twoHops,
      "1 hop never drew fewer resources",
    );
    // Back moves through the focused tab's own history (spec P3), not the page's.
    await clickWhenShown("header-back");
    await until(
      async () =>
        (await focus()) === null && (await byTestId("map-search").isExisting()),
      "Back never returned to the cluster map",
    );
  });

  it("draws the Pod drawer's Resource map, whose link opens the object map", async () => {
    await openResource("nav-item-core-pods", "Pod");
    await searchResources(pod);
    await clickWhenShown(rowId(NS, pod));
    await shown("detail-drawer");
    await pointerClick(await shown("detail-tab-map"));
    await shown("drawer-map", 30000);
    await until(
      async () =>
        (await $$('[data-testid="drawer-map"] [data-testid="map-node"]').length) >
        0,
      "the drawer's map never drew",
    );
    await clickWhenShown("drawer-map-open");
    await until(
      async () => (await focus()) === `Pod/${NS}/${pod}`,
      "the drawer's link never opened the Pod's object map",
    );
  });

  it("says so when the only shown namespace is hidden", async () => {
    await clickWhenShown("nav-map");
    await openFilter("ns");
    await setBox(`map-ns-option-${NS}`, false);
    await until(
      async () =>
        (await byTestId("map-empty").isExisting()) &&
        (await byTestId("map-empty").getText()) ===
          "All namespaces are hidden. Pick one above to draw the map.",
      "hiding the last namespace never said so",
    );
    await setBox(`map-ns-option-${NS}`, true);
    await closeFilter("ns");
    await shown("map-canvas", 30000);
  });

  it("hides kinds and bridges their links", async () => {
    await clickWhenShown("nav-map");
    // Bridges are read from Layered, which draws every edge as a line.
    await chooseLayout("layered");
    await node(DEPLOYMENT).waitForExist({ timeout: 30000 });

    // 1. ReplicaSets hidden: the Deployment owns its Pod through one.
    await openFilter("kind");
    await setBox("map-kind-option-ReplicaSet", false);
    await closeFilter("kind");
    await node(REPLICA_SET).waitForExist({ timeout: 15000, reverse: true });
    const owns = edge(DEPLOYMENT, "owns", POD);
    await owns.waitForExist({
      timeout: 15000,
      timeoutMsg: "no bridge from the Deployment to its Pod",
    });
    expect(await owns.getAttribute("data-via")).toBe("ReplicaSet");
    await select(DEPLOYMENT, "Deployment web");
    const row = $(
      `[data-testid="map-connection"]${idMatch("data-id", POD)}[data-via="ReplicaSet"]`,
    );
    await row.waitForExist({
      timeout: 15000,
      timeoutMsg: "the details never listed the Pod via ReplicaSet",
    });
    expect(await row.getText()).toContain("via ReplicaSet");
    await clickWhenShown("map-details-close");

    // 2. Pods hidden too. The graph's use edges start at Pods, so neither bridge meets a real edge.
    await openFilter("kind");
    await setBox("map-kind-option-Pod", false);
    await closeFilter("kind");
    const selects = edge(SERVICE, "selects", DEPLOYMENT);
    await selects.waitForExist({
      timeout: 15000,
      timeoutMsg: "no bridge from the Service to the Deployment",
    });
    expect(await selects.getAttribute("data-via")).toBe("Pod,ReplicaSet");
    const mounts = edge(DEPLOYMENT, "mounts", CONFIG);
    await mounts.waitForExist({
      timeout: 15000,
      timeoutMsg: "no bridge from the Deployment to its ConfigMap",
    });
    expect(await mounts.getAttribute("data-via")).toBe("Pod,ReplicaSet");
    // A policy's selects is carried like a Service's (spec §3.3).
    const policy = edge(NETPOL, "selects", DEPLOYMENT);
    await policy.waitForExist({
      timeout: 15000,
      timeoutMsg: "no bridge from the NetworkPolicy to the Deployment",
    });
    expect(await policy.getAttribute("data-via")).toBe("Pod,ReplicaSet");

    // 3. The legend names bridges while one is drawn.
    await clickWhenShown("map-legend-toggle");
    await shown("map-legend-bridge");
    await clickWhenShown("map-legend-toggle");

    // 4. Every kind hidden.
    await openFilter("kind");
    await clickWhenShown("map-kind-clear");
    await until(
      async () =>
        (await byTestId("map-empty").isExisting()) &&
        (await byTestId("map-empty").getText()) ===
          "All kinds are hidden. Pick one in Kinds to draw the map.",
      "hiding every kind never said so",
    );

    // 5. A Kinds choice is kept when the page is opened again.
    await clickWhenShown("map-kind-select-all");
    await setBox("map-kind-option-ReplicaSet", false);
    await closeFilter("kind");
    await openResource("nav-item-core-pods", "Pod");
    await clickWhenShown("nav-map");
    await until(
      async () =>
        (await byTestId("map-kind-filter").isExisting()) &&
        (await byTestId("map-kind-filter").getAttribute("title")) === "Hidden: ReplicaSets",
      "the Kinds choice was not kept",
    );
    await edge(DEPLOYMENT, "owns", POD).waitForExist({
      timeout: 30000,
      timeoutMsg: "the kept choice drew no bridge",
    });

    // 6. Clear filters brings everything back; then the fixture's namespace alone again.
    await clickWhenShown("map-clear-filters");
    await gone("map-clear-filters");
    expect(await byTestId("map-kind-filter").getText()).toBe("All kinds");
    expect(await byTestId("map-ns-filter").getText()).toBe("All namespaces");
    await node(REPLICA_SET).waitForExist({ timeout: 30000 });
    await onlyNamespace(NS);
  });

  it("dims what the search misses, and each layout draws the fixture", async () => {
    await node(SECRET).waitForExist({ timeout: 30000 });
    await (await shown("map-search")).setValue("web-secret");
    await until(
      async () => (await opacity(DEPLOYMENT)) < 1,
      "the search never dimmed the Deployment",
    );
    expect(await opacity(SECRET)).toBe(1);
    await (await shown("map-search")).clearValue();
    // Architecture and Lanes draw a ReplicaSet inside its Deployment's item and a class as a row of the Classes tile.
    const drawnIn = (layout: string, id: string) =>
      layout !== "architecture" && layout !== "lanes"
        ? node(id)
        : id === CLASS
          ? $(`[data-testid="map-tile-row"][data-id="${CLASS}"]`)
          : node(id === REPLICA_SET ? DEPLOYMENT : id);
    for (const layout of ["architecture", "grouped", "lanes", "layered", "force"] as const) {
      await chooseLayout(layout);
      for (const id of OBJECTS) {
        await drawnIn(layout, id).waitForExist({
          timeout: 15000,
          timeoutMsg: `${layout} never drew ${id}`,
        });
      }
    }
  });

  it("draws Architecture's strip and card", async () => {
    await chooseLayout("architecture");
    await shown("map-strip", 30000);
    const card = () => $(`[data-testid="map-namespace"][data-namespace="${NS}"]`);
    await card().waitForExist({ timeout: 30000 });
    expect(await card().getAttribute("data-role")).toBe("application");
    const attrs = async (selector: string, name: string) => {
      const out: (string | null)[] = [];
      for (const el of await $$(selector)) out.push(await el.getAttribute(name));
      return out;
    };
    expect(await attrs(`[data-testid="map-section"][data-namespace="${NS}"]`, "data-section")).toEqual(
      expect.arrayContaining(["entry", "workloads", "config", "storage"]),
    );
    expect(await attrs('[data-testid="map-tile"]', "data-tile")).toContain("classes");
  });

  it("draws Lanes: three lanes across the fixture's band, each with its name", async () => {
    await chooseLayout("lanes");
    await shown("map-strip", 30000);
    const band = $(`[data-testid="map-namespace"][data-namespace="${NS}"]`);
    await band.waitForExist({ timeout: 30000 });
    expect(await band.getAttribute("data-role")).toBe("application");
    const lanes = async (testId: string) => {
      const out: (string | null)[] = [];
      for (const el of await $$(`[data-testid="${testId}"]`)) out.push(await el.getAttribute("data-lane"));
      return out;
    };
    expect(await lanes("map-lane")).toEqual(["entry", "workloads", "config"]);
    expect(await lanes("map-lane-name")).toEqual(["entry", "workloads", "config"]);
    // A ReplicaSet is drawn by its Deployment's item, in the Workloads lane.
    await node(DEPLOYMENT).waitForExist({ timeout: 15000 });
    expect(await node(REPLICA_SET).isExisting()).toBe(false);
  });

  it("links the ServiceAccount to its bindings and their roles, with the rules", async () => {
    await clickWhenShown("nav-map");
    await chooseLayout("layered");
    await expectEdges(ACCESS);
    await select(READER_ROLE, "Role web-config-reader");
    const rule = $('[data-testid="map-fact"][data-label="configmaps"]');
    await rule.waitForExist({
      timeout: 15000,
      timeoutMsg: "the Role's facts never listed its configmaps rule",
    });
    expect(await rule.$("dd").getText()).toBe("get, list");
    expect(await node(LEADER_ROLE).getAttribute("data-status")).toBe(
      "critical",
    );
    await select(LEADER_ROLE, "Role web-leader");
    await until(
      async () =>
        (await byTestId("map-details").getText()).includes("Not found"),
      "the missing Role never read Not found",
    );
    await clickWhenShown("map-details-close");
  });

  it("puts the ClusterRoleBinding and its ClusterRole in the cluster row's Cluster-wide access group", async () => {
    await chooseLayout("grouped");
    await shown("map-strip", 15000);
    await until(
      async () =>
        JSON.stringify(
          await inAccessGroup([
            VIEW_BINDING,
            VIEW_ROLE,
            READER_BINDING,
            READER_ROLE,
          ]),
        ) === JSON.stringify([true, true, false, false]),
      "the Cluster-wide access group never held just the ClusterRoleBinding and its ClusterRole",
    );
  });

  it("shows the access chain on the Deployment's object map", async () => {
    // Grouped draws the Deployment as a box, and `select` clicks a node's ring.
    await chooseLayout("layered");
    await select(DEPLOYMENT, "Deployment web");
    await clickWhenShown("map-details-focus");
    await until(
      async () => (await focus()) === DEPLOYMENT,
      "the object map never opened",
    );
    await expectEdges(ACCESS);
    // Back moves through the focused tab's own history (spec P3), not the page's.
    await clickWhenShown("header-back");
    await until(
      async () =>
        (await focus()) === null && (await byTestId("map-search").isExisting()),
      "Back never returned to the cluster map",
    );
  });

  it("exports the whole map or the current view, as a PNG image or a PDF document", async () => {
    await chooseLayout("grouped");
    await shown("map-strip", 15000);
    // The whole map: the drawing's extent with the fit's 24 px around it.
    await exportAs("whole", "png", "Map exported as PNG");
    const whole = saved("png");
    expect(whole.subarray(0, 4).toString("latin1")).toBe("\x89PNG");
    const [x0, y0, x1, y1] = (await drawnSize()).extent;
    const wholeSize = imagePixels(x1 - x0 + 48, y1 - y0 + 48);
    expect([pngSize(whole), wholeSize, near(pngSize(whole), wholeSize)]).toEqual(
      [pngSize(whole), wholeSize, true],
    );
    // The current view: the canvas as it is on screen.
    await exportAs("view", "png", "Map exported as PNG");
    const view = saved("png");
    const viewSize = imagePixels(...(await drawnSize()).view);
    expect([pngSize(view), viewSize, near(pngSize(view), viewSize)]).toEqual([
      pngSize(view),
      viewSize,
      true,
    ]);
    await exportAs("view", "pdf", "Map exported as PDF");
    expect(saved("pdf").subarray(0, 5).toString("latin1")).toBe("%PDF-");
  });

  it("lists the Gateway's class and the HTTPRoute's parents", async () => {
    await openResource(`nav-item-${GATEWAY_GROUP}-gateways`, "Gateway");
    await until(
      async () => (await tableHeaders()).includes("Programmed"),
      "the Gateways list never showed its columns",
    );
    // The namespace and the class have the same name: the row shows it twice.
    await until(
      async () =>
        (await (await shown(rowId(NS, "edge"))).getText()).split(NS).length >=
        3,
      "the Gateway row never showed its class",
    );
    await openResource(`nav-item-${GATEWAY_GROUP}-httproutes`, "HTTPRoute");
    await until(
      async () =>
        (await (await shown(rowId(NS, "web"))).getText()).includes(
          `${NS}/edge`,
        ),
      "the HTTPRoute row never showed its parent",
    );
  });

  it("puts Helm and Argo first, then Nodes and Namespaces, and every Gateway API kind under Network", async () => {
    const sections = () =>
      browser.execute(() =>
        Array.from(document.querySelectorAll('[data-testid^="nav-section-"]')).map(
          (s) => s.getAttribute("data-testid") ?? "",
        ),
      );
    await until(
      async () =>
        (await sections()).slice(0, 4).join(" ") ===
        "nav-section-helm nav-section-argo nav-section-nodes nav-section-namespaces",
      "the sidebar never started with Helm, Argo, Nodes and Namespaces",
    );
    for (const plural of NETWORK_GATEWAY_KINDS) {
      await byTestId(`nav-item-${GATEWAY_GROUP}-${plural}`).waitForExist({
        timeout: 30000,
        timeoutMsg: `Network never listed ${plural}`,
      });
    }
    // Opens the sections, which start closed, and the k8s.io domain of Custom Resources,
    // if it has one, to look inside it.
    await revealNav();
    const domain = byTestId("nav-crd-domain-toggle-k8s.io");
    if (
      (await domain.isExisting()) &&
      (await domain.getAttribute("aria-expanded")) !== "true"
    ) {
      await domain.click();
    }
    const placed = await browser.execute((group: string) => {
      return Array.from(
        document.querySelectorAll(`[data-testid^="nav-item-${group}-"]`),
      ).map((item) => [
        (item.getAttribute("data-testid") ?? "").slice(
          `nav-item-${group}-`.length,
        ),
        item.closest('[data-testid^="nav-section-"]')?.getAttribute("data-testid") ??
          "",
      ]);
    }, GATEWAY_GROUP);
    expect(placed.map(([, section]) => section)).toEqual(
      placed.map(() => "nav-section-network"),
    );
    expect(
      placed
        .map(([plural]) => plural)
        .filter((plural) => NETWORK_GATEWAY_KINDS.includes(plural)),
    ).toEqual(NETWORK_GATEWAY_KINDS);
    expect(
      await byTestId(`nav-crd-group-${GATEWAY_GROUP}`).isExisting(),
    ).toBe(false);
  });

  it("finds the Pod by an annotation picked from the suggestions, shows its chip, and every Pod again without the token", async () => {
    await kubectl([
      "-n",
      NS,
      "annotate",
      "pod",
      pod,
      `${FILTER_KEY}=${FILTER_VALUE}`,
      "--overwrite",
    ]);
    // Every namespace's Pods, so the filter visibly narrows the list.
    await openResource("nav-item-core-pods", "Pod");
    await expectRows("the kube-system pods and the fixture's Pod", (ids) =>
      ids.includes(rowId(NS, pod)) &&
      ids.some((id) => id.startsWith("resource-row-kube-system-")),
    );

    await (await shown("resource-search")).setValue("anno:skopos");
    await pickFilterSuggestion(`anno:${FILTER_KEY}`);
    await pickFilterSuggestion("=");
    await pickFilterSuggestion(FILTER_VALUE);
    await expectRowsExactly([rowId(NS, pod)]);
    await browser.keys("Escape");
    await gone("filter-suggestions");

    expect(await byTestId("filter-token-edit-0").getAttribute("aria-label")).toBe(
      `Edit filter anno:${FILTER_KEY} = ${FILTER_VALUE}`,
    );
    const chip = (await shown(rowId(NS, pod))).$('[data-testid="filter-chip"]');
    await chip.waitForExist({ timeout: 15000 });
    expect(await chip.getAttribute("title")).toBe(
      `anno ${FILTER_KEY}=${FILTER_VALUE}`,
    );

    await clickWhenShown("filter-token-remove-0");
    await gone("filter-tokens");
    await expectRows("every Pod again", (ids) =>
      ids.includes(rowId(NS, pod)) &&
      ids.some((id) => id.startsWith("resource-row-kube-system-")),
    );
  });

  it("draws the network policies with the Pods they select, and their facts", async () => {
    await clickWhenShown("nav-map");
    await onlyNamespace(NS);
    await chooseLayout("layered");
    await expectEdges([
      [NETPOL, "selects", POD],
      [CILIUM_POLICY, "selects", POD],
    ]);
    expect(await node(NETPOL).getAttribute("data-status")).toBe("neutral");
    await select(NETPOL, "NetworkPolicy web-ingress");
    expect(await fact("Source")).toBe("Kubernetes");
    expect(await fact("Selector")).toBe("app=web");
    expect(await fact("Types")).toBe("Ingress");
    await select(CILIUM_POLICY, "CiliumNetworkPolicy web-l7");
    expect(await fact("Source")).toBe("Cilium");
    expect(await fact("Types")).toBe("Ingress");
    await clickWhenShown("map-details-close");
  });

  it("frames the namespace the Argo CD Application deploys, with the Application as the frame's tab", async () => {
    await chooseLayout("grouped");
    const frame = `[data-testid="map-argo-frame"][data-apps~="${APP}"]`;
    // The namespace's frame sits inside the Application's frame with all it holds, the
    // ConfigMap too: the Application no longer contains what it manages.
    await until(
      async () =>
        JSON.stringify(
          await inFrame(frame, [DEPLOYMENT, POD, SERVICE, CONFIG, APP]),
        ) === JSON.stringify([true, true, true, true, true]),
      "the Application's frame never held its namespace and its tab",
    );
    // Frames are drawn side by side, not nested: the namespace frame's rectangle lies inside the
    // Application frame's.
    expect(
      await browser.execute(
        (outer: string, ns: string) => {
          const a = document
            .querySelector(`${outer} > rect`)
            ?.getBoundingClientRect();
          const b = document
            .querySelector(
              `[data-testid="map-namespace"][data-namespace="${ns}"] > rect`,
            )
            ?.getBoundingClientRect();
          if (!a || !b) return false;
          return (
            b.left >= a.left &&
            b.top >= a.top &&
            b.right <= a.right &&
            b.bottom <= a.bottom
          );
        },
        frame,
        NS,
      ),
    ).toBe(true);
    // The tab is the Application's node: its name, health and sync.
    const tab = await browser.execute(
      (id: string) =>
        document.querySelector(`[data-testid="map-node"][data-id="${id}"]`)
          ?.textContent ?? "",
      APP,
    );
    expect(tab).toContain("web");
    expect(tab).toContain("Healthy · Synced");
    // The tab stands for what the Application manages in its frame, so no manages link is
    // drawn at rest; its project's link is.
    expect(await edge(APP, "manages", DEPLOYMENT).isExisting()).toBe(false);
    expect(await edge(APP, "project", PROJECT).isExisting()).toBe(true);
  });

  it("joins the Argo CD Application to what it manages and to its project", async () => {
    await chooseLayout("layered");
    await expectEdges([
      [APP, "manages", DEPLOYMENT],
      [APP, "manages", SERVICE],
      [APP, "project", PROJECT],
    ]);
    expect(await node(APP).getAttribute("data-status")).toBe("nominal");
    await select(APP, "Application web");
    expect(await fact("Project")).toBe(NS);
    expect(await fact("Health")).toBe("Healthy");
    expect(await fact("Sync")).toBe("Synced");
    expect(await fact("Revision")).toBe("4f2c9a1");
    expect(await fact("Destination")).toBe(NS);
    expect(await fact("Other resources")).toBe("1 (Namespace)");
    expect(await byTestId("map-details").getText()).toContain(
      "Healthy · Synced",
    );
    const managed = $(
      `[data-testid="map-connection"][data-dir="out"][data-rel="manages"][data-id="${DEPLOYMENT}"]`,
    );
    await managed.waitForExist({
      timeout: 15000,
      timeoutMsg: "the Application never listed the Deployment it manages",
    });
    expect(await managed.getText()).toContain("Manages Deployment");
    await select(DEPLOYMENT, "Deployment web");
    const manager = $(
      `[data-testid="map-connection"][data-dir="in"][data-rel="manages"][data-id="${APP}"]`,
    );
    await manager.waitForExist({
      timeout: 15000,
      timeoutMsg: "the Deployment never listed its Application",
    });
    expect(await manager.getText()).toContain("Managed by Application");
    await clickWhenShown("map-details-close");
  });

  it("opens Reachability on the namespace of a policy", async () => {
    await chooseLayout("layered");
    await select(NETPOL, "NetworkPolicy web-ingress");
    await clickWhenShown("map-open-reachability");
    await shown("reachability", 30000);
    // Rows are the workloads of the namespace shown, so this row names it.
    await byTestId(`reach-row-Deployment/${NS}/web`).waitForExist({
      timeout: 30000,
      timeoutMsg: `Reachability never showed the web Deployment of ${NS}`,
    });
    expect(await byTestId("reach-namespace").getText()).toContain(NS);
  });
});
