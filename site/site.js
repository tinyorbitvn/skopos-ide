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

  // Resolves to "arm", "arm32", "x86" or null. Chromium browsers report the architecture through
  // userAgentData; the others only through the user agent, where macOS always says Intel.
  // No build runs on 32-bit Arm ("arm32"), such as a Raspberry Pi with a 32-bit system.
  function detectArch(nav) {
    const data = nav?.userAgentData;
    if (data && typeof data.getHighEntropyValues === "function") {
      return Promise.resolve()
        .then(() => data.getHighEntropyValues(["architecture", "bitness"]))
        .then(
          (values) => {
            const arch = values?.architecture;
            if (arch === "arm" && values?.bitness === "32") return "arm32";
            return arch === "arm" || arch === "x86" ? arch : null;
          },
          () => null,
        );
    }
    const ua = String(nav?.userAgent ?? "");
    if (/Macintosh/.test(ua)) return Promise.resolve(null);
    if (/aarch64|arm64/i.test(ua)) return Promise.resolve("arm");
    if (/armv\d/i.test(ua)) return Promise.resolve("arm32");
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
    // Windows 11 on Arm also runs the x64 installer, which a release before the arm64 one offers.
    if (os === "windows") {
      return arch === "arm"
        ? { label: "Windows", primary: "arm64-setup.exe", fallback: "x64-setup.exe", alt: null }
        : { label: "Windows", primary: "x64-setup.exe", alt: null };
    }
    if (os === "linux") {
      if (arch === "arm32") return null;
      return arch === "arm"
        ? {
            label: "Linux",
            primary: "aarch64.AppImage",
            alt: { text: "Debian or Ubuntu? ", link: "Download the .deb", asset: "arm64.deb" },
          }
        : {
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
      const target = pick && (link(pick.primary) || (pick.fallback ? link(pick.fallback) : null));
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

  // The clips initClips set up, by their video. The tabs and the clip sets use it to tell a clip
  // that the part of the page it sits in is showing or not.
  const clipOf = new WeakMap();
  const clipIn = (el) => clipOf.get(el?.querySelector?.("video")) ?? null;

  // Marks the one tab of a row that is picked; it alone takes the Tab key.
  function markTabs(tabs, index) {
    tabs.forEach((tab, i) => {
      tab.setAttribute("aria-selected", i === index ? "true" : "false");
      tab.setAttribute("tabindex", i === index ? "0" : "-1");
    });
  }

  // A click or the arrow, Home and End keys pick a tab of a row: pick(index, withFocus).
  function wireTabs(tabs, pick) {
    tabs.forEach((tab, i) => {
      tab.addEventListener("click", () => pick(i, false));
      tab.addEventListener("keydown", (event) => {
        const last = tabs.length - 1;
        const to = { ArrowRight: i === last ? 0 : i + 1, ArrowLeft: i === 0 ? last : i - 1, Home: 0, End: last }[event.key];
        if (to === undefined) return;
        event.preventDefault();
        pick(to, true);
      });
    });
  }

  // Turns the panels of #window-tabs, which follow one another without the script, into tabs:
  // shows the tab row and one panel at a time. A click or the arrow, Home and End keys pick a
  // tab. Until the visitor picks one, and while the tabs are in view, the line under the
  // current tab fills (site.css) and its end moves to the next tab; the pointer or the focus
  // on the tabs holds it, and less motion turns it off. A panel's clip plays from its start
  // when its tab is picked and stops when another is: the line takes as long as the clip
  // (data-seconds) and waits while the clip does not play. Call it after initClips.
  // Returns how many tabs it set up.
  function initTabs(doc, win) {
    const root = doc.getElementById("window-tabs");
    const list = root?.querySelector('[role="tablist"]');
    const tabs = Array.from(root?.querySelectorAll('[role="tab"]') ?? []);
    const panels = tabs.map((tab) => doc.getElementById(tab.getAttribute("aria-controls")));
    if (!root || !list || tabs.length < 2 || panels.some((panel) => !panel)) return 0;
    const videos = panels.map((panel) => panel.querySelector?.("video") ?? null);
    const clips = videos.map((video) => clipOf.get(video) ?? null);
    let current = 0;
    let auto = !reducedMotion(win) && typeof win?.IntersectionObserver === "function";
    let inView = false;
    // While the tabs advance by themselves in view, the next tab's first frame is fetched during
    // this one, so the change shows a picture at once.
    const prepareNext = () => {
      if (auto && inView) clips[(current + 1) % tabs.length]?.prepare();
    };
    const select = (index, focus) => {
      current = index;
      markTabs(tabs, index);
      panels.forEach((panel, i) => {
        setClass(panel, "panel--off", i !== index);
        if (i !== index) clips[i]?.cover();
      });
      clips[index]?.start();
      prepareNext();
      setClass(root, "tabs--wait", Boolean(clips[index]) && videos[index].paused);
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
      if (!clips[i]) return;
      const seconds = Number(videos[i].getAttribute("data-seconds"));
      if (seconds > 0) tabs[i].style?.setProperty?.("--tab-time", `${seconds}s`);
      videos[i].addEventListener("playing", () => {
        if (i === current) root.classList.remove("tabs--wait");
      });
      for (const type of ["pause", "waiting"]) {
        videos[i].addEventListener(type, () => {
          if (i === current) root.classList.add("tabs--wait");
        });
      }
    });
    list.hidden = false;
    root.classList.add("tabs--on");
    select(0, false);

    let observer = null;
    const stop = () => {
      auto = false;
      root.classList.remove("tabs--auto");
      if (observer) observer.disconnect();
    };
    wireTabs(tabs, (index, focus) => {
      stop();
      select(index, focus);
    });
    if (auto) {
      list.addEventListener("animationend", (event) => {
        if (auto && event.target?.classList?.contains("tabs__fill")) select((current + 1) % tabs.length, false);
      });
      observer = new win.IntersectionObserver(
        (entries) => {
          for (const entry of entries) {
            inView = entry.isIntersecting;
            setClass(root, "tabs--auto", auto && inView);
            prepareNext();
          }
        },
        { threshold: 0.4 },
      );
      observer.observe(root);
    }
    return tabs.length;
  }

  // How far outside the window a clip's first frame is fetched: less than one screen ahead, so
  // the picture is there when the clip scrolls into view.
  const POSTER_AHEAD = "600px 0px";

  // Sets up each clip: a short silent video that loops. The bar under it takes over from the
  // browser's controls, with a button that pauses or plays the clip and one that starts it
  // again. A clip plays while at least half of it is in view and stops when it leaves; one the
  // visitor paused stays paused. When the visitor asked for less motion, or the browser cannot
  // tell what is in view, a clip starts only from its Play button. A clip in a tab panel or a
  // clip set plays only while that part shows (clipOf). A clip's first frame, named in
  // data-poster, is fetched when the clip is close to the window, and its file when it first
  // plays: opening the page fetches neither for a clip further down. Returns how many clips it
  // set up.
  function initClips(doc, win) {
    const figures = Array.from(doc.querySelectorAll?.(".clip") ?? []);
    const starts = !reducedMotion(win);
    const inView = new Map();
    const close = new Map();
    const ahead =
      typeof win?.IntersectionObserver === "function"
        ? new win.IntersectionObserver(
            (entries) => {
              for (const entry of entries) if (entry.isIntersecting) close.get(entry.target)?.();
            },
            { rootMargin: POSTER_AHEAD },
          )
        : null;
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
      let visible = false;
      // Set while the tab panel or the clip set item around the clip is not the one showing.
      let covered = false;
      // The first frame is fetched once the clip is close to the window and either shows or was
      // asked for ahead of its turn. A browser that cannot tell what is close fetches the
      // frames of the clips that show.
      let near = !ahead;
      let wanted = false;
      const picture = () => {
        const poster = video.getAttribute("data-poster");
        if (poster && near && (wanted || !covered) && !video.getAttribute("poster")) video.setAttribute("poster", poster);
      };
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
      const update = () => {
        if (!visible || covered) video.pause();
        else if (starts && !held) play();
      };
      clipOf.set(video, {
        // The part around the clip stopped showing.
        cover: () => {
          covered = true;
          update();
        },
        // The part around the clip shows: the clip plays from its start once it is in view.
        start: () => {
          covered = false;
          held = false;
          picture();
          video.currentTime = 0;
          update();
        },
        // The part around the clip shows next: its first frame is fetched ahead of that.
        prepare: () => {
          wanted = true;
          picture();
        },
      });
      if (ahead) {
        close.set(video, () => {
          near = true;
          ahead.unobserve(video);
          picture();
        });
        ahead.observe(video);
      } else {
        // After the tabs and the clip sets, which run next, have covered the clips they hide.
        Promise.resolve().then(picture);
      }
      if (observer) {
        inView.set(video, (seen) => {
          visible = seen;
          update();
        });
        observer.observe(video);
      }
    }
    return count;
  }

  // Turns each .clipset, whose clips follow one another without the script, into a row of names
  // over one clip: shows the row and the first clip, and a click or the arrow, Home and End keys
  // pick another, which plays from its start. The clips share one cell (site.css), so a clip
  // that is not picked keeps its box and the page below does not move. Call it after initClips.
  // Returns how many sets it set up.
  function initClipSets(doc) {
    let count = 0;
    for (const root of Array.from(doc.querySelectorAll?.(".clipset") ?? [])) {
      const list = root.querySelector('[role="tablist"]');
      const tabs = Array.from(root.querySelectorAll('[role="tab"]'));
      const items = tabs.map((tab) => doc.getElementById(tab.getAttribute("aria-controls")));
      if (!list || tabs.length < 2 || items.some((item) => !item)) continue;
      const clips = items.map(clipIn);
      const select = (index, focus) => {
        markTabs(tabs, index);
        items.forEach((item, i) => {
          setClass(item, "clipset__item--off", i !== index);
          if (i !== index) clips[i]?.cover();
        });
        clips[index]?.start();
        if (focus) tabs[index].focus();
      };
      items.forEach((item, i) => {
        item.setAttribute("role", "tabpanel");
        item.setAttribute("aria-labelledby", tabs[i].getAttribute("id"));
      });
      list.hidden = false;
      root.classList.add("clipset--on");
      select(0, false);
      wireTabs(tabs, select);
      count += 1;
    }
    return count;
  }

  global.SkoposSite = { detectOs, detectArch, pickDownload, init, initLightbox, initTurn, initTabs, initClips, initClipSets };
  if (typeof document !== "undefined" && typeof navigator !== "undefined") {
    init(document, navigator);
    initLightbox(document);
    initTurn(document, global);
    initClips(document, global);
    initClipSets(document);
    initTabs(document, global);
  }
})(globalThis);
