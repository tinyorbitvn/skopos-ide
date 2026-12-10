/*
 * Points the hero's and the call to action's Download buttons at the installer for the
 * visitor's system, and marks that system's card in the download section. The page works
 * without this script: both buttons then lead to the download section and no card is marked.
 * The targets come from the download section's own links; nothing is fetched. It also opens
 * the tabs' pictures larger in a dialog (initLightbox), lets the hero title's second line take
 * turns (initTurn), turns the stacked panels of the window's parts into tabs (initTabs) and
 * plays each clip while it is in view (initClips).
 */
(function (global) {
  "use strict";

  const MOBILE = /Android|iPhone|iPad|iPod|CrOS|Mobile/i;

  // "mac", "windows", "linux", or null when no installer fits: phones, tablets,
  // ChromeOS and unknown systems.
  function detectOs(nav) {
    const ua = String(nav?.userAgent ?? "");
    const data = nav?.userAgentData;
    const platform = String(data?.platform || nav?.platform || "");
    if (MOBILE.test(ua) || data?.mobile) return null;
    if (/Chrome OS|CrOS/i.test(platform)) return null;
    if (/Mac/i.test(platform) || /Macintosh/.test(ua)) {
      // iPadOS asks for the desktop site with a Mac user agent; only touch tells it apart.
      return (nav.maxTouchPoints ?? 0) > 1 ? null : "mac";
    }
    if (/Win/i.test(platform) || /Windows/.test(ua)) return "windows";
    if (/Linux/i.test(platform) || /Linux|X11/.test(ua)) return "linux";
    return null;
  }

  // Resolves to "arm", "x86" or null. Chromium browsers report the architecture through
  // userAgentData; the others only through the user agent, where macOS always says Intel.
  function detectArch(nav) {
    const data = nav?.userAgentData;
    if (data && typeof data.getHighEntropyValues === "function") {
      return Promise.resolve()
        .then(() => data.getHighEntropyValues(["architecture"]))
        .then(
          (values) => {
            const arch = values?.architecture;
            return arch === "arm" || arch === "x86" ? arch : null;
          },
          () => null,
        );
    }
    const ua = String(nav?.userAgent ?? "");
    if (/Macintosh/.test(ua)) return Promise.resolve(null);
    if (/aarch64|arm64|armv\d/i.test(ua)) return Promise.resolve("arm");
    if (/x86_64|x64|amd64|Win64|WOW64|i686/i.test(ua)) return Promise.resolve("x86");
    return Promise.resolve(null);
  }

  function pickDownload(os, arch) {
    if (os === "mac") {
      return arch === "x86"
        ? {
            label: "macOS",
            primary: "x64.dmg",
            alt: { text: "Apple silicon? ", link: "Download the arm64 dmg", asset: "aarch64.dmg" },
          }
        : {
            label: "macOS",
            primary: "aarch64.dmg",
            alt: { text: "Intel Mac? ", link: "Download the x64 dmg", asset: "x64.dmg" },
          };
    }
    if (os === "windows") return { label: "Windows", primary: "x64-setup.exe", alt: null };
    if (os === "linux" && arch !== "arm") {
      return {
        label: "Linux",
        primary: "amd64.AppImage",
        alt: { text: "Debian or Ubuntu? ", link: "Download the .deb", asset: "amd64.deb" },
      };
    }
    return null;
  }

  // Shows the visitor's card as theirs and turns its picked installer into the white pill.
  function markCard(doc, os, link) {
    const card = doc.querySelector(`.platform[data-os="${os}"]`);
    if (card) {
      card.classList.add("platform--mine");
      const tag = card.querySelector(".platform__tag");
      if (tag) tag.hidden = false;
    }
    link.classList.remove("button--line");
    link.classList.add("button--primary");
  }

  // Windows visitors also get the Microsoft Store badge beside the Download buttons: the Store
  // signs the app, so Windows shows no SmartScreen warning.
  function showStore(doc) {
    for (const id of ["hero-store", "cta-store"]) {
      const badge = doc.getElementById(id);
      if (badge) badge.hidden = false;
    }
  }

  function init(doc, nav) {
    const os = detectOs(nav);
    if (!os) return Promise.resolve(null);
    return detectArch(nav).then((arch) => {
      const pick = pickDownload(os, arch);
      const link = (suffix) => doc.querySelector(`#download a[data-asset="${suffix}"]`);
      if (os === "windows") showStore(doc);
      const target = pick && link(pick.primary);
      if (!target) return null;
      for (const each of [doc.getElementById("hero-download"), doc.getElementById("cta-download")]) {
        if (!each) continue;
        each.setAttribute("href", target.getAttribute("href"));
        const label = each.querySelector("[data-label]");
        if (label) label.textContent = `Download for ${pick.label}`;
      }
      const file = doc.getElementById("hero-file");
      if (file) {
        file.textContent = ` · ${target.getAttribute("data-name")} · ${target.getAttribute("data-size")}`;
      }
      const box = doc.getElementById("hero-alt");
      const other = pick.alt && link(pick.alt.asset);
      if (box && other) {
        box.textContent = pick.alt.text;
        const a = doc.createElement("a");
        a.setAttribute("href", other.getAttribute("href"));
        a.textContent = pick.alt.link;
        box.appendChild(a);
        box.hidden = false;
      }
      markCard(doc, os, target);
      return pick;
    });
  }

  // Lets each tab's picture open larger in the page's #lightbox dialog, on a click or on
  // Enter or Space, with its alt text as the caption. Escape, the close button or a click
  // beside the picture closes it and gives the focus back to the picture. Without the script,
  // or without dialog support, the pictures stay as they are. Returns how many it set up.
  function initLightbox(doc) {
    const dialog = doc.getElementById("lightbox");
    if (!dialog || typeof dialog.showModal !== "function") return 0;
    const pictures = Array.from(doc.querySelectorAll(".panel__media img"));
    if (pictures.length === 0) return 0;
    const figure = dialog.querySelector(".lightbox__figure");
    const caption = dialog.querySelector(".lightbox__caption");
    const big = doc.createElement("img");
    big.className = "lightbox__img";
    figure.insertBefore(big, caption);
    let opener = null;
    const open = (picture) => {
      const alt = picture.getAttribute("alt") || "";
      opener = picture;
      big.setAttribute("src", picture.currentSrc || picture.getAttribute("src"));
      big.setAttribute("alt", alt);
      caption.textContent = alt;
      dialog.showModal();
    };
    for (const picture of pictures) {
      picture.setAttribute("tabindex", "0");
      picture.setAttribute("role", "button");
      picture.setAttribute("aria-haspopup", "dialog");
      picture.setAttribute("aria-label", `Enlarge: ${picture.getAttribute("alt") || "picture"}`);
      picture.addEventListener("click", () => open(picture));
      picture.addEventListener("keydown", (event) => {
        if (event.key !== "Enter" && event.key !== " ") return;
        event.preventDefault();
        open(picture);
      });
    }
    dialog.querySelector(".lightbox__close").addEventListener("click", () => dialog.close());
    // The dialog covers the window, so a click beside the picture lands on the dialog itself.
    dialog.addEventListener("click", (event) => {
      if (event.target === dialog) dialog.close();
    });
    dialog.addEventListener("close", () => {
      if (opener) opener.focus();
    });
    return pictures.length;
  }

  // Whether the visitor asked the system for less motion: then nothing on the page moves by itself.
  function reducedMotion(win) {
    return Boolean(win?.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches);
  }

  function setClass(el, name, on) {
    if (on) el.classList.add(name);
    else el.classList.remove(name);
  }

  const TURN_EVERY_MS = 3200;
  const TURN_FADE_MS = 220; // --dur-base, the fade of .hero__turn in site.css

  // Lets the second line of the hero title take turns: the phrase in the page, then each one in
  // its data-turn, split at "|". The heading keeps its first wording as its name for assistive
  // technology. Nothing changes without the script or when the visitor asked for less motion.
  // Returns how many phrases take turns.
  function initTurn(doc, win) {
    const title = doc.getElementById("hero-title");
    const line = doc.getElementById("hero-turn");
    const more = String(line?.getAttribute("data-turn") ?? "")
      .split("|")
      .map((phrase) => phrase.trim())
      .filter(Boolean);
    if (!title || !line || more.length === 0) return 0;
    if (reducedMotion(win) || typeof win?.setInterval !== "function" || typeof win?.setTimeout !== "function") return 0;
    const phrases = [line.textContent, ...more];
    title.setAttribute("aria-label", title.textContent.replace(/\s+/g, " ").trim());
    let at = 0;
    win.setInterval(() => {
      if (doc.hidden) return;
      at = (at + 1) % phrases.length;
      line.classList.add("hero__turn--out");
      win.setTimeout(() => {
        line.textContent = phrases[at];
        line.classList.remove("hero__turn--out");
      }, TURN_FADE_MS);
    }, TURN_EVERY_MS);
    return phrases.length;
  }

  // Turns the panels of #window-tabs, which follow one another without the script, into tabs:
  // shows the tab row and one panel at a time. A click or the arrow, Home and End keys pick a
  // tab. Until the visitor picks one, and while the tabs are in view, the line under the
  // current tab fills (site.css) and its end moves to the next tab; the pointer or the focus
  // on the tabs holds it, and less motion turns it off. Returns how many tabs it set up.
  function initTabs(doc, win) {
    const root = doc.getElementById("window-tabs");
    const list = root?.querySelector('[role="tablist"]');
    const tabs = Array.from(root?.querySelectorAll('[role="tab"]') ?? []);
    const panels = tabs.map((tab) => doc.getElementById(tab.getAttribute("aria-controls")));
    if (!root || !list || tabs.length < 2 || panels.some((panel) => !panel)) return 0;
    let current = 0;
    const select = (index, focus) => {
      current = index;
      tabs.forEach((tab, i) => {
        tab.setAttribute("aria-selected", i === index ? "true" : "false");
        tab.setAttribute("tabindex", i === index ? "0" : "-1");
        setClass(panels[i], "panel--off", i !== index);
      });
      if (focus) tabs[index].focus();
      // On a narrow screen the row scrolls sideways: keep the current tab in it, without moving the page.
      if (typeof list.scrollTo === "function" && list.scrollWidth > list.clientWidth) {
        const tab = tabs[index];
        list.scrollTo({ left: tab.offsetLeft - (list.clientWidth - tab.offsetWidth) / 2 });
      }
    };
    panels.forEach((panel, i) => {
      panel.setAttribute("role", "tabpanel");
      panel.setAttribute("aria-labelledby", tabs[i].getAttribute("id"));
    });
    list.hidden = false;
    root.classList.add("tabs--on");
    select(0, false);

    let auto = !reducedMotion(win) && typeof win?.IntersectionObserver === "function";
    let observer = null;
    const stop = () => {
      auto = false;
      root.classList.remove("tabs--auto");
      if (observer) observer.disconnect();
    };
    tabs.forEach((tab, i) => {
      tab.addEventListener("click", () => {
        stop();
        select(i, false);
      });
      tab.addEventListener("keydown", (event) => {
        const last = tabs.length - 1;
        const to = { ArrowRight: i === last ? 0 : i + 1, ArrowLeft: i === 0 ? last : i - 1, Home: 0, End: last }[event.key];
        if (to === undefined) return;
        event.preventDefault();
        stop();
        select(to, true);
      });
    });
    if (auto) {
      list.addEventListener("animationend", (event) => {
        if (auto && event.target?.classList?.contains("tabs__fill")) select((current + 1) % tabs.length, false);
      });
      observer = new win.IntersectionObserver(
        (entries) => {
          for (const entry of entries) setClass(root, "tabs--auto", auto && entry.isIntersecting);
        },
        { threshold: 0.4 },
      );
      observer.observe(root);
    }
    return tabs.length;
  }

  // Sets up each clip: a short silent video that loops. The bar under it takes over from the
  // browser's controls, with a button that pauses or plays the clip and one that starts it
  // again. A clip plays while at least half of it is in view and stops when it leaves; one the
  // visitor paused stays paused. When the visitor asked for less motion, or the browser cannot
  // tell what is in view, a clip starts only from its Play button. Nothing is fetched until a
  // clip first plays. Returns how many clips it set up.
  function initClips(doc, win) {
    const figures = Array.from(doc.querySelectorAll?.(".clip") ?? []);
    const starts = !reducedMotion(win);
    const inView = new Map();
    const observer =
      typeof win?.IntersectionObserver === "function"
        ? new win.IntersectionObserver(
            (entries) => {
              for (const entry of entries) inView.get(entry.target)?.(entry.isIntersecting);
            },
            { threshold: 0.5 },
          )
        : null;
    let count = 0;
    for (const figure of figures) {
      const video = figure.querySelector("video");
      const bar = figure.querySelector(".clip__bar");
      const toggle = figure.querySelector('[data-clip="toggle"]');
      const restart = figure.querySelector('[data-clip="restart"]');
      if (!video || !bar || !toggle || !restart || typeof video.play !== "function") continue;
      count += 1;
      video.removeAttribute("controls");
      video.muted = true;
      bar.hidden = false;
      // Set when the visitor pauses the clip: coming into view does not start it again.
      let held = false;
      // A browser that refuses to play leaves the clip paused, with the Play button showing.
      const play = () =>
        Promise.resolve()
          .then(() => video.play())
          .catch(() => {});
      const show = () => {
        const playing = !video.paused;
        setClass(figure, "clip--playing", playing);
        toggle.setAttribute("aria-label", playing ? "Pause the clip" : "Play the clip");
      };
      video.addEventListener("play", show);
      video.addEventListener("pause", show);
      toggle.addEventListener("click", () => {
        held = !video.paused;
        if (held) video.pause();
        else play();
      });
      restart.addEventListener("click", () => {
        held = false;
        video.currentTime = 0;
        play();
      });
      show();
      if (observer) {
        inView.set(video, (visible) => {
          if (!visible) video.pause();
          else if (starts && !held) play();
        });
        observer.observe(video);
      }
    }
    return count;
  }

  global.SkoposSite = { detectOs, detectArch, pickDownload, init, initLightbox, initTurn, initTabs, initClips };
  if (typeof document !== "undefined" && typeof navigator !== "undefined") {
    init(document, navigator);
    initLightbox(document);
    initTurn(document, global);
    initTabs(document, global);
    initClips(document, global);
  }
})(globalThis);
