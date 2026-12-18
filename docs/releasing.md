# CI and releases

`main` is the only long-lived branch. Work lands on it directly or through a pull request.

## CI

`.github/workflows/ci.yml` runs on every push to `main` and on every pull request. Any branch
can also be run by hand from the Actions tab (Run workflow). A newer push to a pull request
cancels the older run.

| Job | Runners | What it runs |
| --- | --- | --- |
| `check` | Linux, macOS 15, Windows 2022 | `make check` |
| `linux-integration` | Linux | `make test-kind`, then `make e2e` on a kind cluster |
| `smoke` | macOS 15, Windows 2022 | `make e2e-smoke` against the fake cluster |
| `smoke-arch` | macOS 15 Intel, Linux arm64, Windows 11 arm64 | `make e2e-smoke`, not on pull requests |
| `sbom` | Linux | `make sbom`; the SBOM is kept as the run's `sbom` artifact |
| `web` | Linux | `cargo build -p skopos-server --locked`, `make web-image`, `scripts/web-image-smoke.sh` |

Hosted macOS runners cannot run the kind cluster, so the kind and full end-to-end suites run on
Linux only. `smoke-arch` runs the release's other arches before a release: the `macos-15` runner
is Apple silicon and the others are x64, so without it nothing ever starts the Intel Mac, arm64
Linux or arm64 Windows app. It first checks that Rust builds for the runner's own arch. Pull
requests skip it because Intel Mac runners are few; pushes to `main`, the release's own CI run
and runs by hand include it. GitHub retires its last Intel Mac image, `macos-15-intel`, around
fall 2027; the Intel row goes with it. The jobs share their toolchain and cache setup through `.github/actions/setup`; the
`sbom` and `web` jobs skip its Linux build libraries, which neither uses.

`.github/workflows/dependency-review.yml` runs on the same pushes and pull requests and checks
the dependency advisories each change adds; see
[Dependencies and advisories](#dependencies-and-advisories).

## Cutting a release

1. Add notes under `## [Unreleased]` in `CHANGELOG.md` as changes land. The release refuses
   to start without them.
2. On a clean, up-to-date `main`:

   ```sh
   make release VERSION=0.7.0
   git push --atomic origin main v0.7.0
   ```

   `make release` (`scripts/release.sh bump`) sets the version in `Cargo.toml`, `Cargo.lock`,
   `tauri.conf.json` and the three `package.json` files. It dates the Unreleased notes as
   `## [0.7.0] - <date>`, commits `chore(release): 0.7.0` and makes the annotated tag. It pushes
   nothing.
3. The tag starts `.github/workflows/release.yml`:
   1. **verify:** the tag matches the version in every file, the tagged commit is on `main`, and
      `CHANGELOG.md` has notes for that version.
   2. **ci:** the whole CI runs on the tagged commit. Nothing is built if it fails.
   3. **draft:** a draft release is made with those notes.
   4. **build:** Linux x64 and arm64, macOS arm64 and x64, and Windows x64 and arm64 builds are
      added to the draft. The arm64 Linux and Windows builds run on the `ubuntu-24.04-arm` and
      `windows-11-arm` runners; the macOS x64 build is cross-compiled on `macos-15`. Each
      macOS build is signed with the Developer ID certificate and notarized by Apple: Tauri
      signs, notarizes and staples the app and signs the dmg, then `scripts/macos-trust.mjs`
      notarizes and staples the dmg, checks the dmg, the app inside it and the app in the
      updater archive, and replaces the dmg in the draft (see
      [macOS signing and notarization](#macos-signing-and-notarization)). Each build signs its
      updater files with the updater key: each arch's AppImage, deb, rpm and Windows setup exe
      get a `.sig`, and each macOS build adds `SkoposIDE_aarch64.app.tar.gz` or
      `SkoposIDE_x64.app.tar.gz` and its `.sig`. A build stops at once when the updater key's
      secret, or on macOS an Apple secret, is not set. Each Linux build then installs its rpm in
      Fedora and AlmaLinux 10 containers of its own arch with `scripts/check-rpm.sh` (see
      [RPM](#rpm)).
   5. **sbom:** once the draft exists, `make sbom` builds the SBOM and uploads it to the draft as
      `SkoposIDE_<version>.cdx.json` (see [SBOM](#sbom)).
   6. **publish:** once all six builds and the SBOM pass, `scripts/updater-manifest.mjs` builds
      `latest.json` from the draft's updater files and signatures and uploads it to the draft.
      The draft must then hold the ten installers (the x64 and arm64 AppImage, deb, rpm and
      Windows setup exe, and the arm64 and x64 dmg), the updater files, `latest.json` and the
      SBOM; then it is published and marked Latest. `latest.json` names each arch: `darwin-aarch64`,
      `darwin-x86_64`, `linux-x86_64`, `linux-aarch64`, `windows-x86_64` and `windows-aarch64`,
      with an `-app`, `-appimage`, `-deb`, `-rpm` or `-nsis` key per installer kind.
      A tag with a pre-release suffix, such as `v0.7.0-rc.1`, is published as a pre-release,
      which installed copies are not offered. For a stable release, the job then checks that
      `releases/latest/download/latest.json` offers the new version and that each of its
      downloads answers.

## When a release fails

- A flaky job: re-run the failed jobs from the run page. The draft and its finished uploads
  are kept, and the publish step runs once the builds pass.
- A real fix: commit it on `main`, then move the tag and start again:

  ```sh
  git push origin :refs/tags/v0.7.0 && git tag -d v0.7.0
  gh release delete v0.7.0 --yes   # only if a draft was made
  git tag -a v0.7.0 -m "SkoposIDE v0.7.0"
  git push --atomic origin main v0.7.0
  ```

  The version files and notes already say 0.7.0, so `make release` is not run again.

## The updater key

Installed copies install only an update signed with the updater key.

- The maintainer made the key with `pnpm tauri signer generate -w ~/.tauri/skopos-updater.key`
  and keeps the key file and its password in a password manager. Nobody else handles them, and
  they are never committed.
- The repository secrets `TAURI_SIGNING_PRIVATE_KEY` (the key file's content) and
  `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` hold them for the release builds.
- The public half is `crates/skopos-app/updater.key.pub`, and the same line is `pubkey` in
  `crates/skopos-app/tauri.conf.json`. A test checks that they match.
- If the key is lost, installed copies cannot update any more. A release signed with a new key
  must then be installed by hand.
- Only the release build makes updater files (`--config crates/skopos-app/tauri.updater.conf.json`),
  so CI, e2e and local builds need no key.

## macOS signing and notarization

Release builds for macOS are signed with the maintainer's Developer ID Application certificate
and notarized by Apple, so Gatekeeper opens them without Open Anyway or `xattr`. Local, CI and
e2e builds keep the ad-hoc signature (`"signingIdentity": "-"` in `tauri.conf.json`); only the
release build sets `APPLE_SIGNING_IDENTITY`. The app needs no entitlements.

- The values live in the repository environment `release`, which only `v*` tags may use
  (Settings › Environments › release › Deployment branches and tags). The build job names it.

  | Name | Kind | Content |
  | --- | --- | --- |
  | `APPLE_CERTIFICATE` | secret | base64 of the exported Developer ID Application `.p12` |
  | `APPLE_CERTIFICATE_PASSWORD` | secret | the `.p12` export password |
  | `APPLE_API_ISSUER` | secret | App Store Connect issuer ID |
  | `APPLE_API_KEY` | secret | App Store Connect key ID |
  | `APPLE_API_PRIVATE_KEY` | secret | the text of `AuthKey_<key id>.p8` |
  | `APPLE_ID`, `APPLE_PASSWORD` | secret | instead of the API key: the Apple ID and an app-specific password |
  | `APPLE_TEAM_ID` | variable | the Team ID |
  | `APPLE_SIGNING_IDENTITY` | variable | `Developer ID Application: <name> (<Team ID>)` |

- The maintainer keeps the `.p12`, its password and the `.p8` in a password manager. Nobody
  else handles them, and they are never committed.
- "The Apple signing secrets are set" stops a macOS build when a value is missing, and passes
  the values to the later steps of the macOS builds only. The build's last step, which runs even
  after a failure, deletes the `.p8` and empties those values, so the post-steps of the setup
  actions never see them.
- "Check the macOS files" fails the build unless the dmg and both copies of the app (the one in
  the dmg and the one the updater installs):
  - are signed with Developer ID and the team's ID;
  - carry a stapled ticket;
  - pass Gatekeeper as `Notarized Developer ID`.

  Both copies of the app must also use the hardened runtime with a secure timestamp and no
  entitlements.

  To check a downloaded release on a Mac:

  ```sh
  node scripts/macos-trust.mjs check --dmg SkoposIDE_<version>_aarch64.dmg \
    --updater SkoposIDE_aarch64.app.tar.gz --team <Team ID>
  ```

  On a Mac the check never changes the Gatekeeper setting: with assessments off, its first check
  fails and says how to turn them on. Only in GitHub Actions does it turn them on itself.

- When Apple rejects a submission, the step prints Apple's log. Fix the cause on `main` and
  move the tag (see [When a release fails](#when-a-release-fails)). When Apple is slow, the
  notarize step stops after 45 minutes; re-run the failed jobs.
- After a change to signing or notarization, cut the next version as a pre-release
  (`vX.Y.Z-rc.1`) first, and open its dmg on a Mac before the stable release.
- Before the certificate expires (the date is in the developer account), make a new Developer
  ID Application certificate and replace `APPLE_CERTIFICATE` and `APPLE_CERTIFICATE_PASSWORD`.
  Renew the Apple Developer Program membership every year. Revoke the certificate only if it
  leaks: revoking it affects the releases signed with it.

## Testing an update by hand

Do this for the first release that includes the updater, and again whenever the updater or the
release workflow changes.

1. Install the release by hand on macOS (arm64, and x64 where possible), Windows, the AppImage,
   the deb and the rpm, and on Windows on Arm and arm64 Linux where possible.
2. Publish the next release.
3. In each copy, choose Help > Check for Updates…, then Install and Restart. Check that the app
   restarts into the new version with its windows and tabs as they were.
4. On macOS, check that no Gatekeeper prompt appears. The first update from an ad-hoc signed
   release to a Developer ID signed one may ask once for the passwords SkoposIDE keeps in the
   Keychain; later updates must not ask.
5. On the deb and the rpm, check that cancelling the password prompt shows "The package was not installed.
   If you cancelled the password prompt, try again." and that Try Again works.

## RPM

The x64 Linux build makes `SkoposIDE-<version>-1.x86_64.rpm` and the arm64 one
`SkoposIDE-<version>-1.aarch64.rpm`, named by Tauri unlike the other installers, each with its
updater `.sig`; `latest.json` offers them as `linux-x86_64-rpm` and `linux-aarch64-rpm`. A
pre-release (`vX.Y.Z-rc.N`) has no rpms, because an RPM version cannot contain `-`. Each needs
WebKitGTK 4.1 (`libwebkit2gtk-4.1.so.0`), the tray library (`libayatana-appindicator3.so.1`)
and the glibc of the Ubuntu 24.04 runner, 2.39. Fedora has all three. RHEL 10, Rocky Linux 10
and AlmaLinux 10 have the glibc and take the two libraries from EPEL; without EPEL, `dnf` refuses
the rpm. RHEL 9 has neither WebKitGTK 4.1 nor the glibc, so it is not supported.

`scripts/check-rpm.sh <rpm>` installs the rpm in a Fedora container and in an AlmaLinux 10
container with EPEL, and fails when the install fails or a binary in `/usr/bin` links a library
that is not installed. It needs Docker; each Linux build of the release runs it on its own rpm,
so the arm64 rpm is checked in arm64 containers. Run it by
hand after changing the bundle settings:

```sh
pnpm tauri build --bundles rpm --config crates/skopos-app/tauri.conf.json
scripts/check-rpm.sh target/release/bundle/rpm/*.rpm
```

The site shows the rpm in the Linux card only while the latest release has it
(`OPTIONAL_ASSETS` in `scripts/build-site.mjs`), since 0.16.0 and earlier have none. The arm64
AppImage, deb, rpm and Windows installer are optional the same way, since 0.21.0 and earlier
have none.

## SBOM

Each release carries `SkoposIDE_<version>.cdx.json`, a CycloneDX 1.6 software bill of materials
of what the installers ship:

- The crates compiled into `skopos-app` for the six release targets, from `cargo cyclonedx`, one
  run per target. Each crate has a `skopos:target` property for every target that compiles it.
  Build dependencies are listed with `scope: "excluded"`, since they do not ship.
  `cargo cyclonedx` reads `cargo metadata`, which turns features on across the whole workspace
  and for build scripts too, so the list also holds a few crates the app does not link (15 at
  0.12.1, such as `httpdate` and `swift-rs`). No crate the app links is missing.
- The npm packages in the UI's `dependencies`, from `pnpm list --prod`, with their license, the
  lock file's SHA-512 and the registry tarball.

Dev dependencies, the `e2e` package, `skopos-fakekube` and the GitHub Actions are left out.
`scripts/sbom.mjs` joins the parts and refuses a BOM whose dependencies name a missing component.

To build it locally, install the pinned cargo-cyclonedx (`CARGO_CYCLONEDX_VERSION` in the
`Makefile`) and run `make sbom`:

```sh
cargo install --locked cargo-cyclonedx@0.5.10
make sbom   # writes tmp/sbom/SkoposIDE.cdx.json
```

CI's `sbom` job builds it on every push and pull request, so a broken generator stops a release
before the draft. To move to another cargo-cyclonedx, change the `Makefile` and both workflows
together; `scripts/sbom-workflow.test.mjs` checks that they match.

## Dependencies and advisories

Dependabot watches `Cargo.lock` and `pnpm-lock.yaml` against GitHub's advisory database. The
repository's security settings have Dependabot alerts and Dependabot security updates turned on.
It raises an alert when an advisory is published for a version the lock files hold, so no scan
runs on a schedule.

- **The policy:** a Rust advisory of any severity is fixed or accepted, and so is any other at
  high or critical. Low and moderate advisories in npm packages are warnings. An advisory with
  no severity counts as critical.
- **Fixing:** merge the security update pull request Dependabot opens. When it cannot lift an npm
  package that another package pins, add an override to `pnpm-workspace.yaml` with a comment that
  names the advisory, as for dompurify, glob and minimatch. For a crate, run
  `cargo update -p <crate> --precise <fixed version>`, which also lifts what the fixed version
  needs, or lift the dependency that holds it back.
- **Accepting:** when an advisory does not affect SkoposIDE or has no fix yet, dismiss the alert on
  the Security tab with the reason that fits (Tolerable risk, Not used, Inaccurate) and a comment
  that says why. The glib alert is one: glib 0.18 comes through Tauri's GTK 3 stack on Linux, and
  the fix is in 0.20. Nothing is recorded in the repository.
  An advisory that a change brings in has no alert until the change is on `main`.
  `dependency-review` is not a required check, so once a maintainer has decided to accept the
  advisory, merge the change over the failed check. The run on that push to `main` fails once;
  dismiss the alert Dependabot then raises, as above, and later changes pass.
- **Each change:** the `dependency-review` workflow asks GitHub's dependency graph what a pull
  request or a push to `main` changes (`dependency-graph/compare`) and runs
  `scripts/advisories.mjs review`. It fails when the change brings in an advisory the policy does
  not allow and warns about the others, in the log and the job summary. An advisory the base
  already has does not count, so lifting a package with an accepted advisory passes. When the
  comparison fails three times, the job fails; re-run it.
- **Tool versions:** the extra kubectl and helm versions in `crates/skopos-core/src/tools/pinned.rs` are
  refreshed with `node scripts/pin-tool-versions.mjs --kubectl <from>-<to> --helm <versions>`.
  Review its output in the commit.
- **Locally:** `make audit` lists the open Dependabot alerts with `gh` and fails when one breaks
  the policy. It needs `gh auth login`.
- **What Dependabot misses:** it reads only GitHub's advisory database, which gets RustSec
  advisories late or not at all, and has no notices for unmaintained crates. In November 2026
  neither RUSTSEC-2026-0592 (`url`) nor RUSTSEC-2026-0594 (`cookie`) was there. When lifting
  crates, also check https://rustsec.org/advisories/.

## Microsoft Store

The `store` job of `release.yml` publishes each stable release to the Microsoft Store as an MSIX
(Store spec in the local specs). It packs the exe that `build (windows)` made for `setup.exe`
with `scripts/msix.mjs`, checks the package with `scripts/msix-install-check.ps1` (install,
start, the `install channel: microsoft-store` log line in the package's copy of `%APPDATA%`, no Visual C++
runtime import), keeps the unsigned `.msix` as the workflow artifact `msix` for 30 days, and,
when the repository variable `STORE_SUBMIT` is `true`, submits it with `msstore publish`. The
Store signs the package. Pre-release tags skip the job.

The package is x64 only: `build (windows-arm64)` keeps no exe for the Store, and Windows 11 on Arm
runs the x64 package under emulation. An arm64 package would need both in one submission (an
`.msixbundle`), which is not done yet.

- Before `msstore` runs, `scripts/store-app-check.mjs` asks the submission API for the app and
  prints its HTTP status and error code, because `msstore` reports every refusal as "Could not
  retrieve your application". It also warns when the app has a pending draft submission.
  `msstore publish` replaces a draft that the API made, but stops at one made in Partner Center
  ("Ingestion API can only update, delete, and commit submissions that are created through the
  API"). Delete such a draft in Partner Center (Application overview › Delete submission) before
  you push a stable tag, or delete it and rerun the job.

- The job runs after `publish`, so its failure never affects the GitHub release. Rerun it alone
  from the run's page, but only within 7 days of the run: the `windows-app` artifact it downloads
  expires then, and a later rerun fails at download-artifact. Rerunning the whole run would rebuild
  into the published release, so after 7 days cut a new tag instead. Certification takes up to a
  few business days; the job does not wait.
- The job signs in to Partner Center as a Microsoft Entra application. Set it up once in
  Partner Center: Account settings › Tenants associates a Microsoft Entra tenant with the
  account (an account without one can create one there), then Account settings › User
  management › Microsoft Entra applications › Add Microsoft Entra application › Create Microsoft
  Entra application makes the application (any reply URL, such as `http://localhost`). Give it
  the Manager role. On the application's page, Add new key shows the key once.
- Do not pick the dialog's other choice (also named Add Microsoft Entra application), which links
  an application made in the Microsoft Entra admin center. Such an application gets a token, but
  its "Service Principal" row in the list has no role, and the submission API answers 403 to every
  request (`store-app-check.mjs` prints it). Both rows of a working application show Manager.
- The values live in the repository environment `store`, which only `v*` tags may use:

  | Secret | From |
  |---|---|
  | `MSSTORE_TENANT_ID` | the application's page in Partner Center › Tenant ID |
  | `MSSTORE_CLIENT_ID` | the application's page › Client ID |
  | `MSSTORE_CLIENT_SECRET` | the application's page › Add new key › Key |
  | `MSSTORE_SELLER_ID` | Partner Center › Account settings › Legal info › Seller ID |

- The key expires on the date the application's page shows. Before then, add a new key and
  replace `MSSTORE_CLIENT_SECRET`; after it, submissions fail with an authentication error.
- `crates/skopos-app/msix/store.json` holds the package identity from Partner Center's Product
  identity page; it is public. The package's logos come from `crates/skopos-app/icons/`.
- The first submission is manual: download the `msix` artifact and follow
  [docs/store-listing.md](store-listing.md).
- The package keeps write virtualization on: the Store refused `unvirtualizedResources` on the
  first submission. Files the Store copy creates under %APPDATA% and its HKCU writes stay in the
  package, so its settings are apart from `setup.exe`'s; `~/.kube` and other folders outside
  AppData are shared.

## Web image and charts

**The release's `web` job is off** until the web edition is released: it has `if: false` in
`.github/workflows/release.yml`, so a `v*` tag skips it and pushes no image and no chart. The
skipped job does not fail the run. To turn it on, remove that line, its check in
`scripts/web-workflows.test.mjs` and this paragraph. The rest of this section describes the job
once it is on.

The web edition (a beta) ships as an image and two Helm charts on ghcr.io, from the same `v*`
tag as the desktop app. The release's `web` job builds the image from `deploy/image/Dockerfile`
for `linux/amd64` and `linux/arm64` (the arm64 server is cross-compiled on the amd64 runner,
without emulation) and pushes:

| What | Where |
| --- | --- |
| The image | `ghcr.io/tinyorbitvn/skopos-web:<version>` |
| The web chart | `oci://ghcr.io/tinyorbitvn/charts/skopos-web`, chart version `<version>` |
| The target chart | `oci://ghcr.io/tinyorbitvn/charts/skopos-web-target`, chart version `<version>` |

`<version>` is the tag without its `v`: `v0.21.0-rc.1` pushes `0.21.0-rc.1`. Both charts are
packaged with that version as their version and appVersion, so the web chart of a version runs
the image of the same version. Nothing is tagged `latest`.

- The job signs in to ghcr.io with the workflow's own token, which may write packages in that
  job only. No secret is needed.
- `publish` and `store` do not wait for `web` while the web edition is a beta, so a failed push
  leaves the desktop release alone. The run still ends as failed, and the project site
  redeploys only after a successful `release` run (see [Project site](#project-site)): run the
  `web` job again by itself from the run's page, and once it passes the site redeploys. If
  `web` cannot be fixed at once, run the `pages` workflow by hand (Run workflow): it builds the
  site from the latest published release, so the site shows the new desktop release while the
  image waits. The CI `web` job (the server alone, `make web-image` and the smoke check) is
  part of the `ci` job that `draft` waits for, like every other CI job.
- Before the first push, the owner confirms the names `ghcr.io/tinyorbitvn/skopos-web` and
  `oci://ghcr.io/tinyorbitvn/charts` (a rename changes the job, the chart's `image.repository`
  and this section together). The first push is a trial on an rc tag, because the arm64 image
  is first built there. After it, the owner opens the organization's packages, sets `skopos-web`, `charts/skopos-web` and
  `charts/skopos-web-target` to Public, and checks that each one is linked to this repository
  (the image carries `org.opencontainers.image.source`). Never push one of these packages by
  hand first: a package made outside the workflow is not linked to the repository, and the
  workflow cannot push to it.
- Moving a tag (see [When a release fails](#when-a-release-fails)) runs `web` again and
  replaces the image and the charts of that version. A published version is never moved:
  pushing its tag again would still run `web`, which does not wait for `draft`, and replace the
  image and the charts that installs already run.
- On a development machine, `make web-image` builds `skopos-web:dev` for that machine's
  platform, and `scripts/web-image-smoke.sh` starts it the way the chart runs it (read-only, as
  user 65532, with the chart's mounts) and checks `/healthz`, `/readyz`, the page and the CA
  bundle.

## Project site

The project site at https://skopos-ide.app/ is built from `site/` by
`scripts/build-site.mjs` and deployed by `.github/workflows/pages.yml`.

- A push to `main` that changes `site/`, the build script, the tokens, the icon or
  the workflow redeploys it, and so does Run workflow on the `pages` workflow.
- Every successful `release` run redeploys it. The version, dates, sizes and download links come
  from the latest published release, read with `gh api`, so a new release needs no edit. When an
  installer is missing from the release, the build stops and the live site stays as it was.
- When you cut a release, remove the `next-release` marks in `site/index.html` for what the
  release ships, and mark new features under `## [Unreleased]` that the page shows.
- `make site-screens` refreshes the site's pictures (`site/images/canvas-*.png`) from the
  main board of the SkoposIDE Screens design canvas, App.dc.html ("Whole application"). It
  renders the board in headless Chrome or Chromium (set `CHROME` if it is not on `PATH`), clicks
  through it and cuts each picture out; `scripts/canvas-screens.mjs` lists the shots. The board
  loads Google Fonts, so it needs the network. First save the canvas files under `tmp/canvas/` at
  their published paths, for example with the Artifact tool's `read` and `paths` in Claude Code:
  `project/App.dc.html`, the `project/ds/…` files the board's head names,
  `artifact-type/dc-runtime.js` (the board's `./support.js`) and, for each `/_blob/<id>` script
  the board loads, the asset saved as `_blob/<id>.js`. The script names any file still missing.
- `make site-social` renders the link preview card, `site/social-card.png` (1200 × 630), from
  `scripts/social-card.html` in headless Chrome or Chromium, with the site's tokens, styles,
  ribbon, fonts, icon and pictures. Run it after a change to the look, the tagline or the hero
  picture. It stops when the card passes 300 KB, a size some previews skip. The pages name the
  card in their `og:` and `twitter:` tags by its absolute address on the site.
- The landing page's clips are rendered videos in `site/video/`: for each clip `clip-<name>.mp4`
  (H.264), `clip-<name>.webm` (VP9) and `clip-<name>.webp`, its first frame. There are twenty: one
  in six of the window's tabs (`clip-view-*`), four of the cloud account wizard (`clip-cloud-*`),
  and one to three in each other feature. The page shows a clip at the full width of its column:
  1120 px in a wide window, where a 13 px line of the app's text is 10 px tall with the camera on
  the whole app window, and about a third of that on a phone. So a clip's camera frames the part of
  the app a step is about, not the window. A clip is four to ten seconds of stills from the design
  canvas's app board with a drawn cursor and zooms, has no sound and fades back to its first frame,
  so it loops. It leaves out some steps of a flow to stay short. `site.js` plays the clip in view,
  one at a time in the tabs and in a feature's set of clips. No video has a `poster` in the markup.
  Each names its first frame in `data-poster`, which `site.js` fetches when the clip is within 600
  px of the window and shows (the tabs also fetch the next tab's while they advance), and a clip's
  file is fetched when it first plays. So opening the page fetches no clip, and at most the first
  frame of the window's first tab, when that is just below the hero. With scripts off nothing does
  that, and a video with the browser's controls and no poster draws a grey box, so each clip is
  followed by a copy of its video with the `poster`, inside `<noscript>`, and a `<noscript>` style
  in the page's head shows the copy in its place. The one picture among the tabs (`panel__later`)
  waits for its tab the same way, and that style draws it too. A tab's `data-seconds` is its clip's
  length: the tab's line fills in that time. `tour-hero.webp` is the hero's picture, cut from the
  same stills, and `tour-hero-1000.webp` its copy at half the width, which the `srcset` gives a
  phone or a 1x desktop; make both from the same lossless picture. The app's status bar in the
  stills reads the release they were rendered for: 0.19.1 in the first six clips, 0.20.0 in the
  fourteen added later. Render them again when the look of the app or a feature they show changes,
  and keep each file under about one megabyte, since the site serves the files itself. The frame
  page and the scripts that render them are scratch files (`tmp/launch-video/`), not part of the
  repository.
- Every `.html` file under `site/` is a page template with the same placeholders, such as
  `site/docs/metrics.html`, the metrics setup page. Keep it in step with the metrics settings and
  queries in `crates/skopos-core/src/metrics/` and `ui/src/features/settings/`.
- `make site` builds the site into `tmp/site/` from the latest published release. Serve that
  folder over HTTP to look at it (`python3 -m http.server --directory tmp/site`), since browsers
  block fonts from `file://`.

The repository's Settings › Pages › Build and deployment › Source must be **GitHub Actions**.
