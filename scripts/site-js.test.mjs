import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const CODE = fs.readFileSync(path.join(ROOT, "site", "site.js"), "utf8");
const SIZES = {
  "aarch64.dmg": "14.0 MB",
  "x64.dmg": "14.6 MB",
  "x64-setup.exe": "9.8 MB",
  "amd64.AppImage": "93.9 MB",
  "amd64.deb": "16.6 MB",
  "arm64-setup.exe": "9.4 MB",
  "aarch64.AppImage": "94.5 MB",
  "arm64.deb": "16.0 MB",
};

// site.js runs in its own context, with no document, so it does not start by itself.
function loadSite() {
  const context = vm.createContext({});
  vm.runInContext(CODE, context, { filename: "site.js" });
  return context.SkoposSite;
}

// Values made in the vm context have that context's prototypes; compare them as JSON.
const plain = (value) => JSON.parse(JSON.stringify(value));

function element(attrs = {}, text = "") {
  const classes = new Set();
  return {
    attrs: { ...attrs },
    textContent: text,
    hidden: false,
    children: [],
    label: null,
    tag: null,
    classList: {
      add: (name) => {
        classes.add(name);
      },
      remove: (name) => {
        classes.delete(name);
      },
      contains: (name) => classes.has(name),
    },
    getAttribute(name) {
      return Object.hasOwn(this.attrs, name) ? this.attrs[name] : null;
    },
    setAttribute(name, value) {
      this.attrs[name] = String(value);
    },
    appendChild(child) {
      this.children.push(child);
      return child;
    },
    querySelector(selector) {
      if (selector === "[data-label]") return this.label;
      if (selector === ".platform__tag") return this.tag;
      return null;
    },
  };
}

function downloadButton() {
  const button = element({ href: "#download" });
  button.label = element({}, "Download");
  return button;
}

// The parts of the page site.js touches, as site/index.html lays them out.
function page({ withoutAssets = [], withoutHero = false, withoutCta = false, withoutCards = false } = {}) {
  const links = {};
  for (const [suffix, size] of Object.entries(SIZES)) {
    if (withoutAssets.includes(suffix)) continue;
    links[suffix] = element({
      href: `https://downloads.test/${suffix}`,
      "data-asset": suffix,
      "data-name": `SkoposIDE_0.6.1_${suffix}`,
      "data-size": size,
    });
    for (const name of ["button", "button--line", "button--sm"]) links[suffix].classList.add(name);
  }
  const cards = {};
  if (!withoutCards) {
    for (const os of ["mac", "windows", "linux"]) {
      cards[os] = element({ "data-os": os });
      cards[os].classList.add("platform");
      cards[os].tag = element({}, "Your system");
      cards[os].tag.hidden = true;
    }
  }
  const button = withoutHero ? null : downloadButton();
  const cta = withoutCta ? null : downloadButton();
  const file = element();
  const alt = element();
  alt.hidden = true;
  const store = { hero: element(), cta: element() };
  store.hero.hidden = true;
  store.cta.hidden = true;
  const ids = {
    "hero-download": button,
    "cta-download": cta,
    "hero-file": file,
    "hero-alt": alt,
    "hero-store": withoutHero ? null : store.hero,
    "cta-store": withoutCta ? null : store.cta,
  };
  return {
    button,
    cta,
    store,
    links,
    cards,
    file,
    alt,
    getElementById: (id) => ids[id] ?? null,
    querySelector(selector) {
      const asset = /^#download a\[data-asset="([^"]+)"\]$/.exec(selector);
      if (asset) return links[asset[1]] ?? null;
      const card = /^\.platform\[data-os="([^"]+)"\]$/.exec(selector);
      if (card) return cards[card[1]] ?? null;
      return null;
    },
    createElement: () => element(),
  };
}

const UA = {
  macChrome:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
  macSafari:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15",
  windowsEdge:
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
  linuxFirefox: "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0",
  linuxArmFirefox: "Mozilla/5.0 (X11; Linux aarch64; rv:133.0) Gecko/20100101 Firefox/133.0",
  linuxArm32Firefox: "Mozilla/5.0 (X11; Linux armv7l; rv:133.0) Gecko/20100101 Firefox/133.0",
  linuxChrome:
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
  android:
    "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
  iphone:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
  chromeos:
    "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
};

function uaData(platform, architecture, { mobile = false, fails = false, bitness = "64" } = {}) {
  return {
    platform,
    mobile,
    getHighEntropyValues: async () => {
      if (fails) throw new Error("denied");
      return { architecture, bitness };
    },
  };
}

const INTEL_ALT = ["Intel Mac? ", "Download the x64 dmg", "x64.dmg"];
const CASES = [
  {
    name: "macOS on Apple silicon, Chrome",
    nav: { userAgent: UA.macChrome, platform: "MacIntel", maxTouchPoints: 0, userAgentData: uaData("macOS", "arm") },
    primary: "aarch64.dmg",
    label: "Download for macOS",
    alt: INTEL_ALT,
  },
  {
    name: "macOS on Intel, Chrome",
    nav: { userAgent: UA.macChrome, platform: "MacIntel", maxTouchPoints: 0, userAgentData: uaData("macOS", "x86") },
    primary: "x64.dmg",
    label: "Download for macOS",
    alt: ["Apple silicon? ", "Download the arm64 dmg", "aarch64.dmg"],
  },
  {
    name: "macOS, Safari, which does not tell the architecture",
    nav: { userAgent: UA.macSafari, platform: "MacIntel", maxTouchPoints: 0 },
    primary: "aarch64.dmg",
    label: "Download for macOS",
    alt: INTEL_ALT,
  },
  {
    name: "macOS, architecture lookup refused",
    nav: { userAgent: UA.macChrome, platform: "MacIntel", maxTouchPoints: 0, userAgentData: uaData("macOS", "x86", { fails: true }) },
    primary: "aarch64.dmg",
    label: "Download for macOS",
    alt: INTEL_ALT,
  },
  {
    name: "Windows, Edge",
    nav: { userAgent: UA.windowsEdge, platform: "Win32", maxTouchPoints: 0, userAgentData: uaData("Windows", "x86") },
    primary: "x64-setup.exe",
    label: "Download for Windows",
    alt: null,
  },
  {
    name: "Windows on arm, Edge",
    nav: { userAgent: UA.windowsEdge, platform: "Win32", maxTouchPoints: 0, userAgentData: uaData("Windows", "arm") },
    primary: "arm64-setup.exe",
    label: "Download for Windows",
    alt: null,
  },
  {
    name: "Linux x86_64, Firefox",
    nav: { userAgent: UA.linuxFirefox, platform: "Linux x86_64", maxTouchPoints: 0 },
    primary: "amd64.AppImage",
    label: "Download for Linux",
    alt: ["Debian or Ubuntu? ", "Download the .deb", "amd64.deb"],
  },
  {
    name: "Linux x86_64, Chrome",
    nav: { userAgent: UA.linuxChrome, platform: "Linux x86_64", maxTouchPoints: 0, userAgentData: uaData("Linux", "x86") },
    primary: "amd64.AppImage",
    label: "Download for Linux",
    alt: ["Debian or Ubuntu? ", "Download the .deb", "amd64.deb"],
  },
  {
    name: "Linux on arm64, Firefox",
    nav: { userAgent: UA.linuxArmFirefox, platform: "Linux aarch64", maxTouchPoints: 0 },
    primary: "aarch64.AppImage",
    label: "Download for Linux",
    alt: ["Debian or Ubuntu? ", "Download the .deb", "arm64.deb"],
  },
  {
    // Chrome's user agent says x86_64 on every Linux; only userAgentData knows the truth.
    name: "Linux on arm64, Chrome",
    nav: { userAgent: UA.linuxChrome, platform: "Linux x86_64", maxTouchPoints: 0, userAgentData: uaData("Linux", "arm") },
    primary: "aarch64.AppImage",
    label: "Download for Linux",
    alt: ["Debian or Ubuntu? ", "Download the .deb", "arm64.deb"],
  },
];

// The data-os of the card each label belongs to.
const OS = { "Download for macOS": "mac", "Download for Windows": "windows", "Download for Linux": "linux" };

const NO_INSTALLER = [
  { name: "iPad asking for the desktop site", nav: { userAgent: UA.macSafari, platform: "MacIntel", maxTouchPoints: 5 } },
  { name: "iPhone", nav: { userAgent: UA.iphone, platform: "iPhone", maxTouchPoints: 5 } },
  {
    name: "Android phone",
    nav: { userAgent: UA.android, platform: "Linux armv8l", maxTouchPoints: 5, userAgentData: uaData("Android", "arm", { mobile: true }) },
  },
  {
    name: "ChromeOS",
    nav: { userAgent: UA.chromeos, platform: "Linux x86_64", maxTouchPoints: 0, userAgentData: uaData("Chrome OS", "x86") },
  },
  // The arm64 builds do not run on a 32-bit Arm system, such as a Raspberry Pi with a 32-bit OS.
  {
    name: "Linux on 32-bit Arm, Firefox",
    nav: { userAgent: UA.linuxArm32Firefox, platform: "Linux armv7l", maxTouchPoints: 0 },
  },
  {
    name: "Linux on 32-bit Arm, Chrome",
    nav: { userAgent: UA.linuxChrome, platform: "Linux armv7l", maxTouchPoints: 0, userAgentData: uaData("Linux", "arm", { bitness: "32" }) },
  },
  { name: "an unknown system", nav: { userAgent: "curl/8.5.0", platform: "", maxTouchPoints: 0 } },
];

describe("site.js", () => {
  for (const c of CASES) {
    test(`${c.name}: the hero downloads ${c.primary}`, async () => {
      const doc = page();
      const pick = await loadSite().init(doc, c.nav);
      assert.equal(plain(pick).primary, c.primary);
      assert.equal(doc.button.getAttribute("href"), `https://downloads.test/${c.primary}`);
      assert.equal(doc.button.label.textContent, c.label);
      assert.equal(doc.file.textContent, ` · SkoposIDE_0.6.1_${c.primary} · ${SIZES[c.primary]}`);
      if (c.alt) {
        const [text, linkText, suffix] = c.alt;
        assert.equal(doc.alt.hidden, false);
        assert.equal(doc.alt.textContent, text);
        assert.equal(doc.alt.children.length, 1);
        assert.equal(doc.alt.children[0].textContent, linkText);
        assert.equal(doc.alt.children[0].getAttribute("href"), `https://downloads.test/${suffix}`);
      } else {
        assert.equal(doc.alt.hidden, true);
        assert.equal(doc.alt.children.length, 0);
      }
    });
  }

  for (const c of CASES) {
    test(`${c.name}: the call to action matches the hero and only the ${OS[c.label]} card is marked`, async () => {
      const doc = page();
      await loadSite().init(doc, c.nav);
      assert.equal(doc.cta.getAttribute("href"), `https://downloads.test/${c.primary}`);
      assert.equal(doc.cta.label.textContent, c.label);
      for (const [os, card] of Object.entries(doc.cards)) {
        const mine = os === OS[c.label];
        assert.equal(card.classList.contains("platform--mine"), mine, os);
        assert.equal(card.tag.hidden, !mine, os);
      }
      for (const [suffix, link] of Object.entries(doc.links)) {
        const picked = suffix === c.primary;
        assert.equal(link.classList.contains("button--primary"), picked, suffix);
        assert.equal(link.classList.contains("button--line"), !picked, suffix);
      }
    });
  }

  for (const c of NO_INSTALLER) {
    test(`${c.name}: the hero keeps the plain Download button`, async () => {
      const doc = page();
      assert.equal(await loadSite().init(doc, c.nav), null);
      assert.equal(doc.button.getAttribute("href"), "#download");
      assert.equal(doc.button.label.textContent, "Download");
      assert.equal(doc.file.textContent, "");
      assert.equal(doc.alt.hidden, true);
    });
  }

  for (const c of NO_INSTALLER) {
    test(`${c.name}: no card is marked and the call to action stays plain`, async () => {
      const doc = page();
      await loadSite().init(doc, c.nav);
      assert.equal(doc.cta.getAttribute("href"), "#download");
      assert.equal(doc.cta.label.textContent, "Download");
      for (const card of Object.values(doc.cards)) {
        assert.equal(card.classList.contains("platform--mine"), false);
        assert.equal(card.tag.hidden, true);
      }
      for (const link of Object.values(doc.links)) {
        assert.equal(link.classList.contains("button--primary"), false);
      }
    });
  }

  for (const c of [...CASES, ...NO_INSTALLER]) {
    const windows = OS[c.label] === "windows";
    test(`${c.name}: the Microsoft Store badges are ${windows ? "shown" : "hidden"}`, async () => {
      const doc = page();
      await loadSite().init(doc, c.nav);
      assert.equal(doc.store.hero.hidden, !windows);
      assert.equal(doc.store.cta.hidden, !windows);
    });
  }

  test("Windows shows the Store badges even without the installer's link", async () => {
    const doc = page({ withoutAssets: ["x64-setup.exe"] });
    const windows = CASES.find((c) => OS[c.label] === "windows");
    assert.equal(await loadSite().init(doc, windows.nav), null);
    assert.equal(doc.store.hero.hidden, false);
    assert.equal(doc.store.cta.hidden, false);
  });

  test("a page without the call to action or the cards still points the hero", async () => {
    const doc = page({ withoutCta: true, withoutCards: true });
    await loadSite().init(doc, CASES[0].nav);
    assert.equal(doc.button.getAttribute("href"), "https://downloads.test/aarch64.dmg");
    assert.equal(doc.links["aarch64.dmg"].classList.contains("button--primary"), true);
  });

  test("a page without the hero's button still points the call to action and marks the card", async () => {
    const doc = page({ withoutHero: true });
    await loadSite().init(doc, CASES[0].nav);
    assert.equal(doc.cta.getAttribute("href"), "https://downloads.test/aarch64.dmg");
    assert.equal(doc.cta.label.textContent, "Download for macOS");
    assert.equal(doc.cards.mac.classList.contains("platform--mine"), true);
  });

  test("a page without the chosen installer's link keeps the plain button", async () => {
    const doc = page({ withoutAssets: ["x64-setup.exe"] });
    const windows = CASES.find((c) => c.primary === "x64-setup.exe").nav;
    assert.equal(await loadSite().init(doc, windows), null);
    assert.equal(doc.button.getAttribute("href"), "#download");
    assert.equal(doc.button.label.textContent, "Download");
    assert.equal(doc.cta.getAttribute("href"), "#download");
    for (const card of Object.values(doc.cards)) {
      assert.equal(card.classList.contains("platform--mine"), false);
    }
  });

  test("Windows on arm gets the x64 installer while the release has no arm64 one", async () => {
    const doc = page({ withoutAssets: ["arm64-setup.exe"] });
    const arm = CASES.find((c) => c.primary === "arm64-setup.exe").nav;
    await loadSite().init(doc, arm);
    assert.equal(doc.button.getAttribute("href"), "https://downloads.test/x64-setup.exe");
    assert.equal(doc.cta.getAttribute("href"), "https://downloads.test/x64-setup.exe");
    assert.equal(doc.file.textContent, ` · SkoposIDE_0.6.1_x64-setup.exe · ${SIZES["x64-setup.exe"]}`);
    assert.equal(doc.links["x64-setup.exe"].classList.contains("button--primary"), true);
    assert.equal(doc.cards.windows.classList.contains("platform--mine"), true);
  });

  test("Linux on arm64 keeps the plain button while the release has no arm64 files", async () => {
    const doc = page({ withoutAssets: ["aarch64.AppImage", "arm64.deb"] });
    const arm = CASES.find((c) => c.primary === "aarch64.AppImage").nav;
    assert.equal(await loadSite().init(doc, arm), null);
    assert.equal(doc.button.getAttribute("href"), "#download");
    assert.equal(doc.alt.hidden, true);
    for (const card of Object.values(doc.cards)) {
      assert.equal(card.classList.contains("platform--mine"), false);
    }
  });

  test("without the other installer's link the extra line stays hidden", async () => {
    const doc = page({ withoutAssets: ["x64.dmg"] });
    await loadSite().init(doc, CASES[0].nav);
    assert.equal(doc.button.getAttribute("href"), "https://downloads.test/aarch64.dmg");
    assert.equal(doc.alt.hidden, true);
  });

  test("pickDownload maps each system to its installers", () => {
    const site = loadSite();
    assert.deepEqual(plain(site.pickDownload("windows", "arm")), {
      label: "Windows",
      primary: "arm64-setup.exe",
      fallback: "x64-setup.exe",
      alt: null,
    });
    assert.deepEqual(plain(site.pickDownload("windows", null)), {
      label: "Windows",
      primary: "x64-setup.exe",
      alt: null,
    });
    assert.deepEqual(plain(site.pickDownload("mac", null)), {
      label: "macOS",
      primary: "aarch64.dmg",
      alt: { text: "Intel Mac? ", link: "Download the x64 dmg", asset: "x64.dmg" },
    });
    assert.equal(site.pickDownload("linux", "arm32"), null);
    assert.deepEqual(plain(site.pickDownload("linux", "arm")), {
      label: "Linux",
      primary: "aarch64.AppImage",
      alt: { text: "Debian or Ubuntu? ", link: "Download the .deb", asset: "arm64.deb" },
    });
    assert.equal(site.pickDownload(null, "x86"), null);
  });

  test("makes no network request", () => {
    assert.doesNotMatch(CODE, /fetch\(|XMLHttpRequest|sendBeacon|WebSocket|import\(/);
  });

  describe("initLightbox", () => {
    // A node with attributes and the listeners site.js adds.
    function node(attrs = {}) {
      return {
        attrs: { ...attrs },
        listeners: {},
        className: "",
        textContent: "",
        focused: 0,
        getAttribute(name) {
          return Object.hasOwn(this.attrs, name) ? this.attrs[name] : null;
        },
        setAttribute(name, value) {
          this.attrs[name] = String(value);
        },
        addEventListener(type, fn) {
          (this.listeners[type] ??= []).push(fn);
        },
        fire(type, event = {}) {
          for (const fn of this.listeners[type] ?? []) fn({ target: this, preventDefault() {}, ...event });
        },
        focus() {
          this.focused += 1;
        },
      };
    }

    // The lightbox dialog of site/index.html and the pictures of two tabs.
    function lightboxPage({ showModal = true } = {}) {
      const close = node({ "aria-label": "Close" });
      const caption = node();
      const figure = node();
      figure.inserted = [];
      figure.insertBefore = (child, before) => figure.inserted.push([child, before]);
      const dialog = node();
      dialog.opened = 0;
      if (showModal) {
        dialog.showModal = () => {
          dialog.opened += 1;
        };
      }
      dialog.close = () => dialog.fire("close");
      dialog.querySelector = (selector) =>
        ({ ".lightbox__figure": figure, ".lightbox__caption": caption, ".lightbox__close": close })[selector] ?? null;
      const pictures = [
        node({ src: "images/canvas-map.png", alt: "The resource map of prod-eu-west" }),
        node({ src: "images/canvas-pods.png", alt: "The Pods of prod-eu-west" }),
      ];
      return {
        dialog,
        close,
        caption,
        figure,
        pictures,
        getElementById: (id) => (id === "lightbox" ? dialog : null),
        querySelectorAll: (selector) => (selector === ".panel__media img" ? pictures : []),
        createElement: () => node(),
      };
    }

    test("leaves the pictures alone without the dialog or without dialog support", () => {
      const site = loadSite();
      const old = lightboxPage({ showModal: false });
      assert.equal(site.initLightbox(old), 0);
      assert.equal(old.pictures[0].getAttribute("role"), null);
      const none = lightboxPage();
      none.getElementById = () => null;
      assert.equal(site.initLightbox(none), 0);
    });

    test("makes each picture a button that opens it larger with its alt text as the caption", () => {
      const doc = lightboxPage();
      assert.equal(loadSite().initLightbox(doc), 2);
      const [map, pods] = doc.pictures;
      assert.deepEqual(plain(map.attrs), {
        src: "images/canvas-map.png",
        alt: "The resource map of prod-eu-west",
        tabindex: "0",
        role: "button",
        "aria-haspopup": "dialog",
        "aria-label": "Enlarge: The resource map of prod-eu-west",
      });
      const [[big, before]] = doc.figure.inserted;
      assert.equal(before, doc.caption);
      assert.equal(big.className, "lightbox__img");

      pods.fire("click");
      assert.equal(doc.dialog.opened, 1);
      assert.equal(big.getAttribute("src"), "images/canvas-pods.png");
      assert.equal(big.getAttribute("alt"), "The Pods of prod-eu-west");
      assert.equal(doc.caption.textContent, "The Pods of prod-eu-west");

      map.fire("keydown", { key: "Enter" });
      map.fire("keydown", { key: " " });
      map.fire("keydown", { key: "a" });
      assert.equal(doc.dialog.opened, 3);
      assert.equal(big.getAttribute("src"), "images/canvas-map.png");
    });

    test("closes on the close button or beside the picture and gives the focus back", () => {
      const doc = lightboxPage();
      loadSite().initLightbox(doc);
      const [map] = doc.pictures;
      map.fire("click");
      doc.close.fire("click");
      assert.equal(map.focused, 1);
      map.fire("click");
      doc.dialog.fire("click", { target: doc.figure });
      assert.equal(map.focused, 1, "a click on the picture keeps it open");
      doc.dialog.fire("click");
      assert.equal(map.focused, 2);
    });
  });

  // A part of the page for the title, tabs and clips below: attributes, classes and listeners.
  function part(attrs = {}, text = "") {
    const classes = new Set();
    return {
      attrs: { ...attrs },
      textContent: text,
      hidden: false,
      listeners: {},
      focused: 0,
      classes,
      classList: {
        add: (name) => {
          classes.add(name);
        },
        remove: (name) => {
          classes.delete(name);
        },
        contains: (name) => classes.has(name),
      },
      getAttribute(name) {
        return Object.hasOwn(this.attrs, name) ? this.attrs[name] : null;
      },
      setAttribute(name, value) {
        this.attrs[name] = String(value);
      },
      removeAttribute(name) {
        delete this.attrs[name];
      },
      addEventListener(type, fn) {
        (this.listeners[type] ??= []).push(fn);
      },
      fire(type, event = {}) {
        const sent = { target: this, prevented: 0, ...event };
        sent.preventDefault = () => {
          sent.prevented += 1;
        };
        for (const fn of this.listeners[type] ?? []) fn(sent);
        return sent;
      },
      focus() {
        this.focused += 1;
      },
    };
  }

  // The window as site.js uses it: the motion setting, timers that run when the test calls
  // them, and an IntersectionObserver the test reports to with `see(target, inView)`.
  function fakeWindow({ lessMotion = false, observer = true, timers = true } = {}) {
    const win = { intervals: [], timeouts: [], observers: [], queries: [] };
    win.matchMedia = (query) => {
      win.queries.push(query);
      return { matches: lessMotion };
    };
    if (timers) {
      win.setInterval = (fn, ms) => win.intervals.push({ fn, ms });
      win.setTimeout = (fn, ms) => win.timeouts.push({ fn, ms });
    }
    if (observer) {
      win.IntersectionObserver = function IntersectionObserver(callback, options) {
        const made = { callback, options, observed: [], disconnected: 0 };
        win.observers.push(made);
        this.observe = (target) => made.observed.push(target);
        this.unobserve = (target) => {
          made.observed = made.observed.filter((one) => one !== target);
        };
        this.disconnect = () => {
          made.disconnected += 1;
        };
      };
    }
    win.see = (target, inView) => {
      for (const made of [...win.observers]) {
        if (made.observed.includes(target)) made.callback([{ target, isIntersecting: inView }]);
      }
    };
    // The target came close to the window without being in view: only the observer that looks
    // ahead (the one with a margin) reports it.
    win.nears = (target) => {
      for (const made of win.observers) {
        if (made.options?.rootMargin && made.observed.includes(target)) made.callback([{ target, isIntersecting: true }]);
      }
    };
    return win;
  }
  const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

  // A clip of site/index.html: the video with the browser's controls, and the hidden bar
  // with the button that pauses or plays and the one that starts the clip again.
  function clip({ refuses = false, without = null, seconds = null } = {}) {
    const figure = part();
    const video = part({ controls: "", muted: "", loop: "", preload: "none", ...(seconds ? { "data-seconds": String(seconds) } : {}) });
    video.paused = true;
    video.muted = false;
    video.currentTime = 0;
    video.plays = 0;
    video.play = () => {
      video.plays += 1;
      if (refuses) return Promise.reject(new Error("NotAllowedError"));
      video.paused = false;
      video.fire("play");
      return Promise.resolve();
    };
    video.pause = () => {
      if (video.paused) return;
      video.paused = true;
      video.fire("pause");
    };
    const bar = part();
    bar.hidden = true;
    const toggle = part({ "data-clip": "toggle", "aria-label": "Play the clip" });
    const restart = part({ "data-clip": "restart", "aria-label": "Play the clip from its start" });
    const parts = { video, ".clip__bar": bar, '[data-clip="toggle"]': toggle, '[data-clip="restart"]': restart };
    figure.querySelector = (selector) => (selector === without ? null : (parts[selector] ?? null));
    return { figure, video, bar, toggle, restart };
  }
  function clipsPage(...clips) {
    return { clips, querySelectorAll: (selector) => (selector === ".clip" ? clips.map((c) => c.figure) : []) };
  }
  const playing = (c) => c.figure.classList.contains("clip--playing");

  describe("initTurn", () => {
    const MORE = "every context in your kubeconfig.|live resources, logs and shells.";

    // The hero's title and its second line, as in site/index.html.
    function turnPage({ more = MORE } = {}) {
      const line = part(more == null ? {} : { "data-turn": more }, "the clusters you already run.");
      const title = part({}, "A desktop IDE for\n  the clusters you already run.");
      return {
        title,
        line,
        hidden: false,
        getElementById: (id) => ({ "hero-title": title, "hero-turn": line })[id] ?? null,
      };
    }

    test("leaves the title alone without its second line, without more phrases or without timers", () => {
      const site = loadSite();
      const none = turnPage();
      none.getElementById = () => null;
      assert.equal(site.initTurn(none, fakeWindow()), 0);
      for (const more of [null, "", " | "]) {
        const doc = turnPage({ more });
        const win = fakeWindow();
        assert.equal(site.initTurn(doc, win), 0);
        assert.equal(win.intervals.length, 0);
        assert.equal(doc.title.getAttribute("aria-label"), null);
      }
      const doc = turnPage();
      assert.equal(site.initTurn(doc, fakeWindow({ timers: false })), 0);
      assert.equal(site.initTurn(doc, undefined), 0);
      assert.equal(doc.title.getAttribute("aria-label"), null);
    });

    test("keeps the first wording when the visitor asked for less motion", () => {
      const doc = turnPage();
      const win = fakeWindow({ lessMotion: true });
      assert.equal(loadSite().initTurn(doc, win), 0);
      assert.deepEqual(win.queries, ["(prefers-reduced-motion: reduce)"]);
      assert.equal(win.intervals.length, 0);
      assert.equal(doc.line.textContent, "the clusters you already run.");
    });

    test("names the heading by its first wording, then shows each phrase in turn", () => {
      const doc = turnPage();
      const win = fakeWindow();
      assert.equal(loadSite().initTurn(doc, win), 3);
      // Assistive technology reads one sentence, whichever phrase shows.
      assert.equal(doc.title.getAttribute("aria-label"), "A desktop IDE for the clusters you already run.");
      assert.equal(win.intervals.length, 1);
      assert.ok(win.intervals[0].ms >= 3000, "long enough to read a phrase");
      const shown = [];
      for (let turn = 0; turn < 4; turn += 1) {
        win.intervals[0].fn();
        // The line fades out, then comes back with the next phrase.
        assert.ok(doc.line.classList.contains("hero__turn--out"));
        win.timeouts.at(-1).fn();
        assert.ok(!doc.line.classList.contains("hero__turn--out"));
        shown.push(doc.line.textContent);
      }
      assert.deepEqual(shown, [
        "every context in your kubeconfig.",
        "live resources, logs and shells.",
        "the clusters you already run.",
        "every context in your kubeconfig.",
      ]);
    });

    test("waits while the page is in a hidden tab", () => {
      const doc = turnPage();
      const win = fakeWindow();
      loadSite().initTurn(doc, win);
      doc.hidden = true;
      win.intervals[0].fn();
      assert.equal(win.timeouts.length, 0);
      assert.equal(doc.line.textContent, "the clusters you already run.");
    });
  });

  describe("initTabs", () => {
    // The tab row and panels of #window-tabs, as in site/index.html: the row is hidden and
    // every panel shows until site.js runs.
    function tabsPage({ ids = ["overview", "topology", "tables"], missingPanel = null, withoutRow = false } = {}) {
      const root = part();
      const list = part({ role: "tablist" });
      list.hidden = true;
      const tabs = ids.map((id) => part({ role: "tab", id: `tab-${id}`, "aria-controls": `panel-${id}` }));
      const fills = tabs.map(() => {
        const fill = part();
        fill.classList.add("tabs__fill");
        return fill;
      });
      const panels = Object.fromEntries(ids.filter((id) => id !== missingPanel).map((id) => [`panel-${id}`, part()]));
      root.querySelector = (selector) => (selector === '[role="tablist"]' && !withoutRow ? list : null);
      root.querySelectorAll = (selector) => (selector === '[role="tab"]' ? tabs : []);
      return {
        root,
        list,
        tabs,
        fills,
        panels: Object.values(panels),
        getElementById: (id) => (id === "window-tabs" ? root : (panels[id] ?? null)),
      };
    }
    const selected = (doc) => doc.tabs.map((tab) => tab.getAttribute("aria-selected"));
    const showing = (doc) => doc.panels.map((panel) => !panel.classList.contains("panel--off"));

    test("leaves the panels one under the other without the tab row, a second tab or a tab's panel", () => {
      const site = loadSite();
      const none = tabsPage();
      none.getElementById = () => null;
      assert.equal(site.initTabs(none, fakeWindow()), 0);
      for (const options of [{ withoutRow: true }, { ids: ["overview"] }, { missingPanel: "topology" }]) {
        const doc = tabsPage(options);
        const win = fakeWindow();
        assert.equal(site.initTabs(doc, win), 0, JSON.stringify(options));
        assert.equal(doc.list.hidden, true);
        assert.ok(!doc.root.classList.contains("tabs--on"));
        assert.deepEqual(showing(doc), doc.panels.map(() => true));
        assert.equal(win.observers.length, 0);
      }
    });

    test("shows the tab row and the first panel, and ties each panel to its tab", () => {
      const doc = tabsPage();
      assert.equal(loadSite().initTabs(doc, fakeWindow()), 3);
      assert.equal(doc.list.hidden, false);
      assert.ok(doc.root.classList.contains("tabs--on"));
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
      // One tab stop: the arrow keys move between the tabs.
      assert.deepEqual(
        doc.tabs.map((tab) => tab.getAttribute("tabindex")),
        ["0", "-1", "-1"],
      );
      assert.deepEqual(showing(doc), [true, false, false]);
      assert.deepEqual(
        doc.panels.map((panel) => [panel.getAttribute("role"), panel.getAttribute("aria-labelledby")]),
        [
          ["tabpanel", "tab-overview"],
          ["tabpanel", "tab-topology"],
          ["tabpanel", "tab-tables"],
        ],
      );
    });

    test("picks a tab on a click", () => {
      const doc = tabsPage();
      loadSite().initTabs(doc, fakeWindow());
      doc.tabs[2].fire("click");
      assert.deepEqual(selected(doc), ["false", "false", "true"]);
      assert.deepEqual(showing(doc), [false, false, true]);
      assert.equal(doc.tabs[2].getAttribute("tabindex"), "0");
      assert.equal(doc.tabs[0].getAttribute("tabindex"), "-1");
    });

    test("moves between the tabs with the arrow, Home and End keys, and takes the focus along", () => {
      const doc = tabsPage();
      loadSite().initTabs(doc, fakeWindow());
      const press = (from, key) => doc.tabs[from].fire("keydown", { key });
      assert.equal(press(0, "ArrowRight").prevented, 1);
      assert.deepEqual(selected(doc), ["false", "true", "false"]);
      assert.equal(doc.tabs[1].focused, 1);
      press(1, "End");
      assert.deepEqual(selected(doc), ["false", "false", "true"]);
      // Past the last tab comes the first, and before the first the last.
      press(2, "ArrowRight");
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
      press(0, "ArrowLeft");
      assert.deepEqual(selected(doc), ["false", "false", "true"]);
      press(2, "Home");
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
      assert.equal(doc.tabs[0].focused, 2);
      // Any other key is the browser's.
      assert.equal(press(0, "Enter").prevented, 0);
      assert.equal(press(0, "a").prevented, 0);
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
    });

    test("moves to the next tab when the current tab's line has filled, while the tabs are in view", () => {
      const doc = tabsPage();
      const win = fakeWindow();
      loadSite().initTabs(doc, win);
      assert.equal(win.observers.length, 1);
      assert.deepEqual(win.observers[0].observed, [doc.root]);
      // Out of view the line does not fill (site.css runs it under .tabs--auto only).
      assert.ok(!doc.root.classList.contains("tabs--auto"));
      win.see(doc.root, true);
      assert.ok(doc.root.classList.contains("tabs--auto"));
      doc.list.fire("animationend", { target: doc.fills[0] });
      assert.deepEqual(selected(doc), ["false", "true", "false"]);
      assert.equal(doc.tabs[1].focused, 0, "the focus stays where the visitor left it");
      doc.list.fire("animationend", { target: doc.fills[1] });
      doc.list.fire("animationend", { target: doc.fills[2] });
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
      // Another animation that ends inside the row is not the line.
      doc.list.fire("animationend", { target: doc.tabs[0] });
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
      win.see(doc.root, false);
      assert.ok(!doc.root.classList.contains("tabs--auto"));
    });

    test("keeps the current tab in a row that scrolls sideways", () => {
      const doc = tabsPage();
      doc.list.scrolls = [];
      doc.list.scrollTo = (to) => doc.list.scrolls.push(to.left);
      doc.list.clientWidth = 300;
      doc.list.scrollWidth = 520;
      doc.tabs.forEach((tab, i) => {
        tab.offsetLeft = i * 180;
        tab.offsetWidth = 160;
      });
      loadSite().initTabs(doc, fakeWindow());
      doc.tabs[2].fire("click");
      // The tab sits in the middle of the row: its left edge less half of the room beside it.
      assert.deepEqual(doc.list.scrolls, [-70, 290]);
      // A row that fits never scrolls.
      const fits = tabsPage();
      fits.list.scrolls = [];
      fits.list.scrollTo = (to) => fits.list.scrolls.push(to.left);
      fits.list.clientWidth = 600;
      fits.list.scrollWidth = 600;
      loadSite().initTabs(fits, fakeWindow());
      fits.tabs[1].fire("click");
      assert.deepEqual(fits.list.scrolls, []);
    });

    test("stops advancing for good once the visitor picks a tab", () => {
      for (const pick of [(doc) => doc.tabs[1].fire("click"), (doc) => doc.tabs[0].fire("keydown", { key: "ArrowRight" })]) {
        const doc = tabsPage();
        const win = fakeWindow();
        loadSite().initTabs(doc, win);
        win.see(doc.root, true);
        pick(doc);
        assert.ok(!doc.root.classList.contains("tabs--auto"));
        assert.equal(win.observers[0].disconnected, 1);
        doc.list.fire("animationend", { target: doc.fills[1] });
        assert.deepEqual(selected(doc), ["false", "true", "false"]);
        // Coming back into view does not start it again.
        win.observers[0].callback([{ target: doc.root, isIntersecting: true }]);
        assert.ok(!doc.root.classList.contains("tabs--auto"));
      }
    });

    test("never advances by itself when less motion is asked for or the view cannot be watched", () => {
      for (const options of [{ lessMotion: true }, { observer: false }]) {
        const doc = tabsPage();
        const win = fakeWindow(options);
        assert.equal(loadSite().initTabs(doc, win), 3);
        assert.equal(win.observers.length, 0);
        assert.ok(!doc.root.classList.contains("tabs--auto"));
        doc.list.fire("animationend", { target: doc.fills[0] });
        assert.deepEqual(selected(doc), ["true", "false", "false"]);
        // The tabs still answer the visitor.
        doc.tabs[2].fire("click");
        assert.deepEqual(selected(doc), ["false", "false", "true"]);
      }
    });
  });

  describe("initClips", () => {

    test("leaves a clip with the browser's controls when a part is missing or it cannot play", () => {
      const site = loadSite();
      for (const without of ["video", ".clip__bar", '[data-clip="toggle"]', '[data-clip="restart"]']) {
        const one = clip({ without });
        assert.equal(site.initClips(clipsPage(one), fakeWindow()), 0, without);
        assert.equal(one.video.getAttribute("controls"), "");
        assert.equal(one.bar.hidden, true);
      }
      const old = clip();
      delete old.video.play;
      assert.equal(site.initClips(clipsPage(old), fakeWindow()), 0);
      assert.equal(old.video.getAttribute("controls"), "");
      assert.equal(site.initClips({ getElementById: () => null }, fakeWindow()), 0, "a page without clips");
    });

    test("swaps the browser's controls for the bar and starts nothing before a clip is in view", () => {
      const doc = clipsPage(clip(), clip());
      const win = fakeWindow();
      assert.equal(loadSite().initClips(doc, win), 2);
      for (const c of doc.clips) {
        assert.equal(c.video.getAttribute("controls"), null);
        assert.equal(c.video.muted, true);
        assert.equal(c.bar.hidden, false);
        assert.equal(c.video.plays, 0);
        assert.ok(!playing(c));
        assert.equal(c.toggle.getAttribute("aria-label"), "Play the clip");
      }
      // One observer for what is in view, which plays, and one that looks ahead, for the posters.
      assert.equal(win.observers.length, 2);
      const inView = win.observers.find((made) => made.options.threshold === 0.5);
      const ahead = win.observers.find((made) => made.options.rootMargin === "600px 0px");
      for (const made of [inView, ahead]) assert.deepEqual(made.observed, doc.clips.map((c) => c.video));
    });

    test("fetches a clip's first frame when the clip comes close to the window, not when the page opens", async () => {
      const [first, second, plain] = [clip(), clip(), clip()];
      first.video.setAttribute("data-poster", "video/clip-catalog.webp");
      second.video.setAttribute("data-poster", "video/clip-map.webp");
      const win = fakeWindow();
      loadSite().initClips(clipsPage(first, second, plain), win);
      await settled();
      const posters = () => [first, second, plain].map((c) => c.video.getAttribute("poster"));
      assert.deepEqual(posters(), [null, null, null]);
      win.nears(first.video);
      assert.deepEqual(posters(), ["video/clip-catalog.webp", null, null]);
      // Close is not in view: nothing plays, so the clip's file is not fetched either.
      await settled();
      assert.equal(first.video.plays, 0);
      // Once fetched, the clip is no longer watched for.
      const ahead = win.observers.find((made) => made.options.rootMargin);
      assert.deepEqual(ahead.observed, [second.video, plain.video]);
      // A clip that scrolls into view is close as well; one without data-poster gets no poster.
      win.see(second.video, true);
      win.see(plain.video, true);
      assert.deepEqual(posters(), ["video/clip-catalog.webp", "video/clip-map.webp", null]);
    });

    test("does not fetch a first frame because the clip left the neighbourhood of the window", () => {
      const one = clip();
      one.video.setAttribute("data-poster", "video/clip-catalog.webp");
      const win = fakeWindow();
      loadSite().initClips(clipsPage(one), win);
      // The observer's first report of a clip far down the page.
      win.see(one.video, false);
      assert.equal(one.video.getAttribute("poster"), null);
    });

    test("plays the clip in view and stops it when it leaves", async () => {
      const [first, second] = [clip(), clip()];
      const win = fakeWindow();
      loadSite().initClips(clipsPage(first, second), win);
      win.see(first.video, true);
      await settled();
      assert.equal(first.video.plays, 1);
      assert.ok(playing(first));
      assert.equal(first.toggle.getAttribute("aria-label"), "Pause the clip");
      assert.equal(second.video.plays, 0);
      win.see(first.video, false);
      assert.equal(first.video.paused, true);
      assert.ok(!playing(first));
      assert.equal(first.toggle.getAttribute("aria-label"), "Play the clip");
      // It plays again each time it comes back.
      win.see(first.video, true);
      await settled();
      assert.equal(first.video.plays, 2);
    });

    test("keeps a clip the visitor paused paused when it comes back into view", async () => {
      const one = clip();
      const win = fakeWindow();
      loadSite().initClips(clipsPage(one), win);
      win.see(one.video, true);
      await settled();
      one.toggle.fire("click");
      assert.equal(one.video.paused, true);
      assert.ok(!playing(one));
      win.see(one.video, false);
      win.see(one.video, true);
      await settled();
      assert.equal(one.video.plays, 1);
      // Their Play takes the hold off.
      one.toggle.fire("click");
      await settled();
      assert.equal(one.video.plays, 2);
      assert.ok(playing(one));
      win.see(one.video, false);
      win.see(one.video, true);
      await settled();
      assert.equal(one.video.plays, 3);
    });

    test("starts a clip again from its first frame", async () => {
      const one = clip();
      const win = fakeWindow();
      loadSite().initClips(clipsPage(one), win);
      win.see(one.video, true);
      await settled();
      one.toggle.fire("click");
      one.video.currentTime = 4.2;
      one.restart.fire("click");
      await settled();
      assert.equal(one.video.currentTime, 0);
      assert.equal(one.video.plays, 2);
      assert.ok(playing(one));
      // Starting it again also takes the hold off.
      win.see(one.video, false);
      win.see(one.video, true);
      await settled();
      assert.equal(one.video.plays, 3);
    });

    test("starts nothing by itself when the visitor asked for less motion", async () => {
      const one = clip();
      const win = fakeWindow({ lessMotion: true });
      assert.equal(loadSite().initClips(clipsPage(one), win), 1);
      assert.equal(one.bar.hidden, false);
      win.see(one.video, true);
      await settled();
      assert.equal(one.video.plays, 0);
      one.toggle.fire("click");
      await settled();
      assert.equal(one.video.plays, 1);
      assert.ok(playing(one));
      // A clip they started still stops when it leaves the view, and stays stopped.
      win.see(one.video, false);
      assert.equal(one.video.paused, true);
      win.see(one.video, true);
      await settled();
      assert.equal(one.video.plays, 1);
    });

    test("plays from the button only when the browser cannot tell what is in view", async () => {
      const one = clip();
      const win = fakeWindow({ observer: false });
      assert.equal(loadSite().initClips(clipsPage(one), win), 1);
      assert.equal(one.video.getAttribute("controls"), null);
      assert.equal(one.video.plays, 0);
      one.toggle.fire("click");
      await settled();
      assert.equal(one.video.plays, 1);
      assert.equal(one.toggle.getAttribute("aria-label"), "Pause the clip");
    });

    test("keeps the Play button when the browser refuses to play", async () => {
      const one = clip({ refuses: true });
      const win = fakeWindow();
      loadSite().initClips(clipsPage(one), win);
      win.see(one.video, true);
      await settled();
      assert.equal(one.video.plays, 1);
      assert.ok(!playing(one));
      assert.equal(one.toggle.getAttribute("aria-label"), "Play the clip");
      one.toggle.fire("click");
      await settled();
      assert.equal(one.video.plays, 2);
      assert.ok(!playing(one));
    });
  });

  describe("initClipSets", () => {
    // A clip set of site/index.html: a hidden row of names and one item per clip, each item
    // holding a clip as in clip() above.
    function setPage({ names = ["aws", "azure", "gcp"], missingItem = null, withoutRow = false, clipOptions = {} } = {}) {
      const root = part();
      const list = part({ role: "tablist" });
      list.hidden = true;
      const tabs = names.map((name) => part({ role: "tab", id: `cliptab-${name}`, "aria-controls": `clipitem-${name}` }));
      const clips = names.map(() => clip(clipOptions));
      const items = Object.fromEntries(
        names
          .map((name, i) => {
            const item = part();
            item.querySelector = (selector) => (selector === "video" ? clips[i].video : null);
            return [`clipitem-${name}`, item];
          })
          .filter(([id]) => id !== `clipitem-${missingItem}`),
      );
      root.querySelector = (selector) => (selector === '[role="tablist"]' && !withoutRow ? list : null);
      root.querySelectorAll = (selector) => (selector === '[role="tab"]' ? tabs : []);
      return {
        root,
        list,
        tabs,
        clips,
        items: Object.values(items),
        querySelectorAll: (selector) => (selector === ".clip" ? clips.map((c) => c.figure) : selector === ".clipset" ? [root] : []),
        getElementById: (id) => items[id] ?? null,
      };
    }
    const selected = (doc) => doc.tabs.map((tab) => tab.getAttribute("aria-selected"));
    const showing = (doc) => doc.items.map((item) => !item.classList.contains("clipset__item--off"));
    function start(doc, win = fakeWindow()) {
      const site = loadSite();
      site.initClips(doc, win);
      return { win, count: site.initClipSets(doc) };
    }

    test("leaves the clips one under the other without the row, a second name or a name's clip", () => {
      assert.equal(loadSite().initClipSets({ getElementById: () => null }), 0, "a page without clip sets");
      for (const options of [{ withoutRow: true }, { names: ["aws"] }, { missingItem: "azure" }]) {
        const doc = setPage(options);
        assert.equal(start(doc).count, 0, JSON.stringify(options));
        assert.equal(doc.list.hidden, true);
        assert.ok(!doc.root.classList.contains("clipset--on"));
        assert.deepEqual(showing(doc), doc.items.map(() => true));
      }
    });

    test("shows the row of names and the first clip, and ties each clip to its name", () => {
      const doc = setPage();
      assert.equal(start(doc).count, 1);
      assert.equal(doc.list.hidden, false);
      assert.ok(doc.root.classList.contains("clipset--on"));
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
      assert.deepEqual(
        doc.tabs.map((tab) => tab.getAttribute("tabindex")),
        ["0", "-1", "-1"],
      );
      assert.deepEqual(showing(doc), [true, false, false]);
      assert.deepEqual(
        doc.items.map((item) => [item.getAttribute("role"), item.getAttribute("aria-labelledby")]),
        [
          ["tabpanel", "cliptab-aws"],
          ["tabpanel", "cliptab-azure"],
          ["tabpanel", "cliptab-gcp"],
        ],
      );
      for (const c of doc.clips) assert.equal(c.video.plays, 0);
    });

    test("plays only the clip that shows, whatever the browser says is in view", async () => {
      const doc = setPage();
      const { win } = start(doc);
      for (const c of doc.clips) win.see(c.video, true);
      await settled();
      assert.deepEqual(
        doc.clips.map((c) => c.video.plays),
        [1, 0, 0],
      );
      assert.ok(playing(doc.clips[0]));
    });

    // As in the markup: every clip names its first frame in data-poster.
    function withPosters(doc) {
      doc.clips.forEach((c, i) => c.video.setAttribute("data-poster", `video/clip-${["aws", "azure", "gcp"][i]}.webp`));
      return () => doc.clips.map((c) => c.video.getAttribute("poster"));
    }

    test("fetches the first frame of the clip that shows, once the set is close to the window", () => {
      const doc = setPage();
      const posters = withPosters(doc);
      const { win } = start(doc);
      assert.deepEqual(posters(), [null, null, null], "opening the page fetches none");
      for (const c of doc.clips) win.nears(c.video);
      assert.deepEqual(posters(), ["video/clip-aws.webp", null, null]);
      doc.tabs[2].fire("click");
      assert.deepEqual(posters(), ["video/clip-aws.webp", null, "video/clip-gcp.webp"]);
      doc.tabs[0].fire("click");
      assert.deepEqual(posters(), ["video/clip-aws.webp", null, "video/clip-gcp.webp"]);
    });

    test("a clip picked before it was ever close gets its first frame when the browser reports it", () => {
      const doc = setPage();
      const posters = withPosters(doc);
      const { win } = start(doc);
      // A hidden clip has no box, so the browser reports it only after its name is picked.
      doc.tabs[1].fire("click");
      assert.deepEqual(posters(), [null, null, null]);
      win.nears(doc.clips[1].video);
      assert.deepEqual(posters(), [null, "video/clip-azure.webp", null]);
    });

    test("a browser that cannot tell what is close fetches the first frame of each clip that shows", async () => {
      const doc = setPage();
      const posters = withPosters(doc);
      start(doc, fakeWindow({ observer: false }));
      await settled();
      assert.deepEqual(posters(), ["video/clip-aws.webp", null, null]);
      doc.tabs[2].fire("click");
      assert.deepEqual(posters(), ["video/clip-aws.webp", null, "video/clip-gcp.webp"]);
    });

    test("picks a clip on a click: the one before stops and the new one plays from its start", async () => {
      const doc = setPage();
      const { win } = start(doc);
      for (const c of doc.clips) win.see(c.video, true);
      await settled();
      doc.clips[2].video.currentTime = 3.1;
      doc.tabs[2].fire("click");
      await settled();
      assert.deepEqual(selected(doc), ["false", "false", "true"]);
      assert.deepEqual(showing(doc), [false, false, true]);
      assert.equal(doc.clips[0].video.paused, true);
      assert.ok(!playing(doc.clips[0]));
      assert.equal(doc.clips[2].video.currentTime, 0);
      assert.equal(doc.clips[2].video.plays, 1);
      assert.ok(playing(doc.clips[2]));
      assert.equal(doc.clips[1].video.plays, 0);
    });

    test("picking a clip takes the visitor's pause off it, and one out of view waits until it is in view", async () => {
      const doc = setPage();
      const { win } = start(doc);
      win.see(doc.clips[0].video, true);
      await settled();
      doc.clips[0].toggle.fire("click");
      assert.equal(doc.clips[0].video.paused, true);
      doc.tabs[1].fire("click");
      await settled();
      // The browser has not reported the second clip in view yet.
      assert.equal(doc.clips[1].video.plays, 0);
      win.see(doc.clips[1].video, true);
      await settled();
      assert.equal(doc.clips[1].video.plays, 1);
      doc.tabs[0].fire("click");
      await settled();
      assert.equal(doc.clips[0].video.plays, 2);
      assert.equal(doc.clips[1].video.paused, true);
    });

    test("moves with the arrow, Home and End keys and takes the focus along", () => {
      const doc = setPage();
      start(doc);
      const right = doc.tabs[0].fire("keydown", { key: "ArrowRight" });
      assert.equal(right.prevented, 1);
      assert.deepEqual(selected(doc), ["false", "true", "false"]);
      assert.equal(doc.tabs[1].focused, 1);
      doc.tabs[1].fire("keydown", { key: "End" });
      assert.deepEqual(selected(doc), ["false", "false", "true"]);
      doc.tabs[2].fire("keydown", { key: "ArrowRight" });
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
      doc.tabs[0].fire("keydown", { key: "ArrowLeft" });
      assert.deepEqual(selected(doc), ["false", "false", "true"]);
      doc.tabs[2].fire("keydown", { key: "Home" });
      assert.deepEqual(selected(doc), ["true", "false", "false"]);
      assert.equal(doc.tabs[0].fire("keydown", { key: "a" }).prevented, 0);
    });

    test("starts nothing by itself when the visitor asked for less motion", async () => {
      const doc = setPage();
      const { win } = start(doc, fakeWindow({ lessMotion: true }));
      for (const c of doc.clips) win.see(c.video, true);
      doc.tabs[1].fire("click");
      await settled();
      assert.deepEqual(showing(doc), [false, true, false]);
      for (const c of doc.clips) assert.equal(c.video.plays, 0);
      doc.clips[1].toggle.fire("click");
      await settled();
      assert.equal(doc.clips[1].video.plays, 1);
      // Another clip picked: the one they started stops.
      doc.tabs[2].fire("click");
      assert.equal(doc.clips[1].video.paused, true);
    });

    test("still switches clips the script could not set up", () => {
      const doc = setPage({ clipOptions: { without: ".clip__bar" } });
      const { count } = start(doc);
      assert.equal(count, 1);
      doc.tabs[1].fire("click");
      assert.deepEqual(showing(doc), [false, true, false]);
      assert.equal(doc.clips[1].video.getAttribute("controls"), "");
    });
  });

  describe("initTabs with clips in its panels", () => {
    // #window-tabs where some panels hold a clip instead of a picture: here the first two do.
    function tabsWithClips({ seconds = [7.9, 6.3] } = {}) {
      const ids = ["overview", "topology", "tables"];
      const root = part();
      const list = part({ role: "tablist" });
      const tabs = ids.map((id) => {
        const tab = part({ role: "tab", id: `tab-${id}`, "aria-controls": `panel-${id}` });
        tab.props = {};
        tab.style = { setProperty: (name, value) => (tab.props[name] = value) };
        return tab;
      });
      const clips = seconds.map((s) => clip({ seconds: s }));
      const panels = Object.fromEntries(
        ids.map((id, i) => {
          const panel = part();
          panel.querySelector = (selector) => (selector === "video" ? (clips[i]?.video ?? null) : null);
          return [`panel-${id}`, panel];
        }),
      );
      root.querySelector = (selector) => (selector === '[role="tablist"]' ? list : null);
      root.querySelectorAll = (selector) => (selector === '[role="tab"]' ? tabs : []);
      return {
        root,
        list,
        tabs,
        clips,
        panels: Object.values(panels),
        querySelectorAll: (selector) => (selector === ".clip" ? clips.map((c) => c.figure) : []),
        getElementById: (id) => (id === "window-tabs" ? root : (panels[id] ?? null)),
      };
    }
    function start(doc, win = fakeWindow()) {
      const site = loadSite();
      site.initClips(doc, win);
      assert.equal(site.initTabs(doc, win), 3);
      return win;
    }
    const waits = (doc) => doc.root.classList.contains("tabs--wait");
    const fill = (doc, index) => {
      const target = part();
      target.classList.add("tabs__fill");
      doc.list.fire("animationend", { target });
      return index;
    };

    // As in the markup: every clip names its first frame in data-poster.
    function withPosters(doc) {
      doc.clips.forEach((c, i) => c.video.setAttribute("data-poster", `video/clip-view-${i}.webp`));
      return () => doc.clips.map((c) => c.video.getAttribute("poster"));
    }
    const nearAll = (doc, win) => {
      for (const c of doc.clips) win.nears(c.video);
    };

    test("fetches the first frame of the tab that shows and, while the tabs advance, of the next one", () => {
      const doc = tabsWithClips({ seconds: [7.9, 6.3, 5] });
      const posters = withPosters(doc);
      const win = start(doc);
      assert.deepEqual(posters(), [null, null, null], "opening the page fetches none");
      // The panels share one cell, so all their clips come close together: only the one that
      // shows is fetched while the tabs are not in view.
      nearAll(doc, win);
      assert.deepEqual(posters(), ["video/clip-view-0.webp", null, null]);
      // In view the tabs advance, and the next tab's frame is fetched ahead of its turn.
      win.see(doc.root, true);
      assert.deepEqual(posters(), ["video/clip-view-0.webp", "video/clip-view-1.webp", null]);
      // The line of the first tab ran out: the second shows, and the third is fetched ahead.
      fill(doc);
      assert.deepEqual(posters(), ["video/clip-view-0.webp", "video/clip-view-1.webp", "video/clip-view-2.webp"]);
    });

    test("fetches no tab's first frame ahead once the visitor picked a tab, or asked for less motion", () => {
      const picked = tabsWithClips({ seconds: [7.9, 6.3, 5] });
      const posters = withPosters(picked);
      const win = start(picked);
      nearAll(picked, win);
      picked.tabs[0].fire("click");
      win.see(picked.root, true);
      assert.deepEqual(posters(), ["video/clip-view-0.webp", null, null]);
      picked.tabs[2].fire("click");
      assert.deepEqual(posters(), ["video/clip-view-0.webp", null, "video/clip-view-2.webp"]);

      const still = tabsWithClips({ seconds: [7.9, 6.3, 5] });
      const stillPosters = withPosters(still);
      const calm = start(still, fakeWindow({ lessMotion: true }));
      nearAll(still, calm);
      calm.see(still.root, true);
      assert.deepEqual(stillPosters(), ["video/clip-view-0.webp", null, null]);
      still.tabs[1].fire("click");
      assert.deepEqual(stillPosters(), ["video/clip-view-0.webp", "video/clip-view-1.webp", null]);
    });

    test("gives each tab with a clip the clip's length for its line", () => {
      const doc = tabsWithClips();
      start(doc);
      assert.deepEqual(
        doc.tabs.map((tab) => tab.props),
        [{ "--tab-time": "7.9s" }, { "--tab-time": "6.3s" }, {}],
      );
    });

    test("plays the clip of the tab that shows and no other, whatever is in view", async () => {
      const doc = tabsWithClips();
      const win = start(doc);
      for (const c of doc.clips) win.see(c.video, true);
      await settled();
      assert.deepEqual(
        doc.clips.map((c) => c.video.plays),
        [1, 0],
      );
    });

    test("the next tab stops the clip before it and plays its own from the start", async () => {
      const doc = tabsWithClips();
      const win = start(doc);
      for (const c of doc.clips) win.see(c.video, true);
      win.see(doc.root, true);
      await settled();
      doc.clips[1].video.currentTime = 2.5;
      fill(doc);
      await settled();
      assert.equal(doc.tabs[1].getAttribute("aria-selected"), "true");
      assert.equal(doc.clips[0].video.paused, true);
      assert.equal(doc.clips[1].video.currentTime, 0);
      assert.equal(doc.clips[1].video.plays, 1);
      // On to the tab without a clip: nothing plays.
      fill(doc);
      await settled();
      assert.equal(doc.tabs[2].getAttribute("aria-selected"), "true");
      assert.equal(doc.clips[1].video.paused, true);
      assert.deepEqual(
        doc.clips.map((c) => c.video.plays),
        [1, 1],
      );
    });

    test("holds the line while the clip of the tab that shows does not play", async () => {
      const doc = tabsWithClips();
      const win = start(doc);
      assert.ok(waits(doc), "nothing plays before the tabs are in view");
      win.see(doc.clips[0].video, true);
      await settled();
      doc.clips[0].video.fire("playing");
      assert.ok(!waits(doc));
      doc.clips[0].video.fire("waiting");
      assert.ok(waits(doc));
      doc.clips[0].video.fire("playing");
      // The visitor pauses the clip: the line holds until they play it again.
      doc.clips[0].toggle.fire("click");
      assert.ok(waits(doc));
      doc.clips[0].toggle.fire("click");
      await settled();
      doc.clips[0].video.fire("playing");
      assert.ok(!waits(doc));
      // A clip of another tab says nothing about this one.
      doc.clips[1].video.fire("waiting");
      assert.ok(!waits(doc));
    });

    test("a tab without a clip never holds the line", () => {
      const doc = tabsWithClips();
      start(doc);
      doc.tabs[2].fire("click");
      assert.ok(!waits(doc));
      doc.tabs[1].fire("click");
      assert.ok(waits(doc));
    });
  });

  test("starts by itself only where there is a document", () => {
    for (const [globals, starts] of [
      [["document", "navigator"], true],
      [["navigator"], false],
      [["document"], false],
    ]) {
      let reads = 0;
      const context = vm.createContext({});
      if (globals.includes("document")) context.document = page();
      if (globals.includes("navigator")) {
        context.navigator = {
          get userAgent() {
            reads += 1;
            return UA.linuxFirefox;
          },
        };
      }
      vm.runInContext(CODE, context, { filename: "site.js" });
      assert.equal(reads > 0, starts, globals.join(" and "));
    }
  });
});
