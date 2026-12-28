# Releasing

The maintained release procedure is **two pull requests and one signed,
annotated tag**, in that order. The two-PR split is project policy;
`scripts/release.sh` validates repository state but does not query GitHub to
prove that a separate prep pull request was merged.

Unix packages contain a matching terminal and `kettle-media-worker`. Build the
worker separately with `--profile media-worker`, including both universal2
slices on macOS. Its size is reported separately from the terminal. The macOS
helper identifier is `org.kettle.terminal.media-worker`; the existing bundle
signing and notarization steps include it before the outer app is sealed.
Nested code uses the empty `kettle-helper.entitlements`; only the outer app
uses `kettle.entitlements` to request per-destination Apple Events consent for
user-run programs such as editor/PDF synchronization. Verify both signed
entitlement sets and the app's purpose message when rehearsing the package.

Linux packages also carry inert copies at
`shell-integration/kettle-media-worker.{bin,json}`. The `worker-capsule`
packaging example records the target, version, source hash, byte size and
SHA-256 before the existing package manifest is generated. This lets the 4.9
updater carry worker data through to the first 5.0 restart. Runtime lookup
always uses the installed sibling, never this data directory. Modern updates
use the existing transaction for both binaries and the installation record.

Linux tarballs omit nested directory headers. This preserves
all nested license files while staying within existing updaters' 128-entry limit.
Each Linux tarball is extracted and verified before upload and by the finalizer.
The online installer checks the resulting paths against the members and their
implied parent directories, which do not consume archive entries.

```mermaid
flowchart TD
    accTitle: Release steps
    accDescr: A prep PR and a cut PR merge to main, then a signed tag starts release.yml, which builds, signs, and publishes only for a verified tag.
    prep["1 · prep PR<br/>promote [Unreleased] to [X.Y.Z] — date"] --> prep_m{{"merged to main"}}
    prep_m --> cut["2 · cut PR<br/>scripts/release.sh X.Y.Z<br/>versions, Cargo.lock, flake.nix, docs<br/>commits with git commit -S"]
    cut --> cut_m{{"merged to main"}}
    cut_m --> tag["3 · scripts/tag-release.sh X.Y.Z<br/>git tag -s, verify-tag, push tag only"]
    tag --> gate{"release.yml:<br/>GitHub reports<br/>verification.verified"}
    gate -- "false" --> stop["release fails closed<br/>no artifacts published"]
    gate -- "true" --> build["test + build 4 packages<br/>each with a SHA-256 sidecar"]
    build --> sign["finalizer proves the secret matches<br/>packaging/update-public.pem,<br/>signs the domain-separated manifest"]
    sign --> publish["publish job reverifies size + SHA-256<br/>of the exact remote set, then makes it public"]
```

The gate after the tag is the one that catches a mistake late: a tag signed
with a key GitHub does not know is *locally* valid and still fails the
release. See [Signing prerequisites](#signing-prerequisites).

The macOS package additionally uses the protected `macos-signing` environment.
Its Developer ID and App Store Connect API-key contract is documented in
[`packaging/macos/README.md`](../packaging/macos/README.md); the workflow signs,
notarizes, staples, and Gatekeeper-assesses the app before creating its ZIP.

### macOS appearance gate

Before merging the release-cut pull request, run its universal `.app` on a
native macOS 26 or later desktop and record screenshots containing a decorated
Kettle window plus the running and closed-but-pinned Dock icon. Check the window
treatment and icon details that unit and image tests cannot establish:

- with the default 86% background opacity and native blur enabled, one material
  reaches both rounded top corners without a clear strip or seam; resize the
  window and round-trip full screen, then confirm the traffic lights, drag
  region, first terminal row, and pointer targets remain in their native
  positions;
- repeat the full-screen round trip with `borderless = true`; the terminal must
  remain visible through the documented sharp-alpha fallback instead of being
  covered by a material view;
- with alpha transparency still enabled, disable native blur and confirm AppKit
  draws its standard titlebar backdrop instead of exposing a fully clear desktop
  strip; return to an opaque surface, leave blur enabled once to confirm it does
  not create a titlebar-only material seam, and switch between a light and dark
  theme to prove the NSWindow background follows palette changes;
- **start** a window on a light theme rather than toggling into one, with the
  system in dark mode, and confirm the title sits beside the traffic lights
  rather than across them. Startup and the runtime toggle apply the appearance
  at different points and only one of them can lose AppKit's titlebar caption;
  the toggle passing says nothing about startup, which is how
  [#251](https://github.com/Reddimus/kettle/issues/251) reached a release;
- toggle Reduce Transparency while the blurred window is open; the material
  must disappear immediately, the theme background must become opaque, and both
  must return when the setting is restored;
- set `background-opacity = 1.0` and `window-blur = false`, then confirm the
  active theme reaches both rounded top corners without a clear or mismatched
  strip;
- the running, closed, Finder and app-switcher icons agree; both 256 px
  appearances keep the system mask and inset face parallel with clear rim
  space; and the `>_` mark remains centered and legible at normal and magnified
  Dock sizes.

Record each run in the release-cut pull request, including the checks that did
not run and why. [`APPEARANCE-GATE.md`](APPEARANCE-GATE.md) says how to drive it.

The package compiles `packaging/macos/AppIcon.icon` through Xcode's asset
pipeline with a macOS 11 deployment target. The emitted asset catalog and loose
fallback must be present before the app is signed. Record an unavailable macOS
26 host as a skipped release check; do not infer this appearance from source
alpha, `actool` success, or a Linux CI run.

The package job runs on `macos-26` and
`scripts/compile-macos-app-icon.sh` selects the newest installed Xcode 26.x
toolchain explicitly. Do not move icon compilation back to `macos-15`: its
default Xcode 16.4 emits no Icon Composer artifacts, while its installed Xcode
26.3 Asset Catalog agent crashes against the older host frameworks. A focused
pull-request job runs the exact `macos-26` release-host path in addition to the
normal current-macOS CI leg. The major-version pin also prevents a future Xcode
major version from silently changing release assets.

### macOS update gate

Also before merging the release-cut pull request, run:

```sh
just macos-update-smoke
```

`KETTLE_MACOS_ARCHIVE_CACHE` accepts a relative or absolute cache directory.

This downloads the current published `kettle-macos-universal.zip`, checks it
against its sidecar, and drives the real bundle updater over it with the real
`codesign` and `spctl`. Unit tests cover staging, refusal, and the swap with a
stub verifier, because nothing in CI can notarize a synthesized bundle. Only
this check proves the assumption underneath the design: that a published archive
still satisfies Gatekeeper after plain zip extraction and an atomic swap.

It runs against the *previous* release, which is the point. It tells you the
archive shape the updater expects has not drifted before you publish another one
built the same way. Record an unavailable network or `gh` login as a skipped
release check.

When a release changes what the updater requires of an archive, the previous
archive cannot pass, and that is expected. 5.0.0's updater requires
`Contents/MacOS/kettle-media-worker`, which no 4.x archive has. A 4.x client
is not affected, because its own updater swaps the whole bundle, worker
included. In that case, test a candidate of the new archive instead:

```sh
gh workflow run release.yml --ref main     # signs and notarizes; publishes nothing
gh run download <run> -n kettle-macos-universal.zip -D <empty dir>
just macos-update-smoke <dir>/kettle-macos-universal.zip
```

A `workflow_dispatch` run builds and uploads all packages as artifacts, signs
and notarizes the macOS app, and skips finalization and publication. Given an
archive with its `.sha256` beside it, the smoke checks the sidecar and runs
the same live test. Record which candidate run and commit it tested.

## Pre-release competitive quality bar

Right before cutting a new release, benchmark the release candidate against the
strongest real-world terminal emulators and multiplexers (for example Ghostty,
Kitty, WezTerm, Alacritty, iTerm2, and tmux) on supported platforms. The
release target is **top 2 in every applicable category**, backed by
reproducible evidence:

- **Features:** terminal protocol fidelity, multiplexing, session restore,
  media/recording, accessibility, and localization completeness.
- **Testing:** deterministic unit, conformance, fuzz, UI-state, and live-smoke
  coverage that catches real regressions without redundant bloat.
- **Build and CI best practices:** reproducible builds, cold and incremental
  build times, feedback time, runner cost, cache reuse, native checks,
  least privilege, and useful failure reports.
- **Documentation:** accurate, concise guides, architecture notes, and man/CLI
  help with one canonical home per topic.
- **Visual aids:** use images, screenshots, videos, GIFs, SVGs, and Mermaid
  diagrams wherever they clarify UI, behavior, or architecture as much as
  reasonably possible.
- **Time/space complexity and performance:** measured throughput, input-to-paint
  latency, startup time, memory footprint, and scrollback/parser scaling.
- **Animations, UI/UX, and visual fidelity:** frame pacing, smooth transitions,
  native window/icon polish, theme fidelity, and accessibility across macOS,
  Linux and Windows 11. Include Windows Terminal as a native Windows peer.
- **Agent cards and inline media presentation:** compare `kettle show` inline
  cards, centered viewers, pinned lanes, and paste receipts against peer
  terminals and desktop media viewers (for example Kitty, WezTerm, iTerm2,
  Warp, VS Code, Cursor, Zed, Slack, Discord, Linear, and macOS Quick Look /
  Preview) across every supported media type (opaque and transparent raster
  images, SVGs, Mermaid diagrams, Markdown documents, PDFs, videos, and
  fallback files):
  - **Visual craft and legibility:** crisp HiDPI geometry, elevated surfaces
    and depth cues, transparent/SVG canvas treatment, WCAG 2.2 AA contrast on
    all bundled themes, clear provenance badges, and clean narrow/portrait
    fallbacks.
  - **Animations and motion:** smooth open/close viewer transitions, play/pause
    feedback, Reduce Motion compliance, and zero per-frame jank or layout shift.
  - **Gestures, hover, drag, and controls:** responsive hover states, cursor
    affordances, double-click zoom, cursor-anchored pinch/wheel zoom,
    drag-to-pan, pre-play and live video timeline hover/scrubbing, smooth lane
    resize, and full keyboard/AccessKit parity.
  - **Media complexity, performance, and safety:** bounded decode/upload memory,
    GPU instance efficiency, sandboxed helper execution, and zero host/path
    leakage.
- **User and contributor friendliness:** low-friction onboarding for both
  non-technical users (installers, quick start, settings, troubleshooting) and
  developers/contributors (`just` workflows, clear crate boundaries, crisp PR
  standards).
- **System design and architecture:** clean crate boundaries, minimal coupling,
  bounded trust boundaries, and clear invariants.
- **Repository leanness and density:** high delivered value per line relative to
  total standing across the other categories--keep documentation, comments, and
  tests as short as reasonably possible without dropping features, quality,
  accessibility, or real coverage.

Before every release, actively look for **new categories** relevant to terminal
emulators and refresh the list of **competitors and reference examples** so
blind spots do not accumulate across releases.

## 1. Merge the changelog prep pull request

Create `release/prep-vX.Y.Z` from synchronized `main`. Promote
`## [Unreleased]` to `## [X.Y.Z] — YYYY-MM-DD` (with an em dash), restore an
empty `## [Unreleased]` placeholder, and change only `CHANGELOG.md`. Merge that
pull request before preparing the release commit.

This ordering closes the tag-before-changelog race described in
`scripts/release.sh`. The dated heading reaches `main` before any release
commit or tag exists.

### Cutting the previous major into an archive

`CHANGELOG.md` carries only the current major. Each earlier one lives in
`docs/changelog/CHANGELOG-<major>.x.md`, listed under `## Older releases` at the
end of the root file.

When the version being prepared is `X.0.0`, that pull request is the one
exception to changing only `CHANGELOG.md`. It also moves every `(X-1).y.z`
section verbatim into a new `docs/changelog/CHANGELOG-(X-1).x.md`, rewrites
`](docs/` to `](../` inside the moved text so those links still resolve from one
directory deeper, and adds a line for the new file to the `## Older releases`
index. Nothing is reworded and nothing else moves. `just tracked-audit` fails on
any local link the move left unresolved.

The root file has to keep the current major: `scripts/release.sh` and the
release workflow's consistency guard both look for `## [X.Y.Z] — YYYY-MM-DD` in
`CHANGELOG.md` alone. Cutting only at a major boundary means no later release
has to move a section between files. A new archive needs no code change — the
release workflow copies `docs/changelog/` into the Linux tarball and the macOS
bundle, the package templates install the directory, and a Linux self-update
installs any manifest-verified file named `CHANGELOG-<major>.x.md`.

### Windows packages

Version `v6.2.0` restores Windows 11 x64 (MSVC). Build the
flat `kettle-windows-x86_64.zip` with no enclosing folder. At the root,
include `kettle.exe`, `kettle.com` (the renamed `kettle-console.exe`),
`kettle.ico`, `install.ps1`, `LICENSE`, `NOTICE`, `README.md`, `CHANGELOG.md`
and `kettle-package-manifest.json`. The only subdirectory is
`shell-integration/`, with `kettle.bash`, `kettle.zsh`, `kettle.fish` and
`kettle.ps1`. The Windows package omits the Unix media worker. Check the
extracted archive and run the [isolated installer tests](testing/supply-chain.md#windows-installer)
on Windows.

Releases from `v4.0.0` up to but excluding `v6.2.0` used three packages and
three update targets. Windows CI still compiled and tested conditional code.
Branch any 3.3.x hotfix from `v3.3.0` and retain all four packages and targets.

The `v3.3.0` updater linked to the release page when the Windows target
disappeared. The plan was to keep `v3.3.0` as the latest release for one default
24-hour update interval. The maintainer waived it for `v4.0.0` only. GitHub
published `v3.3.0` at `2026-08-24T08:01:20Z` and `v4.0.0` at
`2026-08-24T21:23:20Z`, 13 hours and 22 minutes apart. The
[direct v3.3.0 download](https://github.com/Reddimus/kettle/releases/tag/v3.3.0)
remained available.

## 2. Merge the signed release-cut pull request

Create `release/vX.Y.Z-cut` from the now-synchronized `main`, then run from the
repository root:

```bash
scripts/release.sh X.Y.Z
```

The script requires a clean topic branch, the dated changelog heading, and no
local or remote `vX.Y.Z` tag. It updates the workspace and inter-crate versions,
`Cargo.lock`, `fuzz/Cargo.lock` (re-resolved offline, so only the workspace
crates it fuzzes move), the version in `flake.nix` and `scripts/install-online.sh`,
and the maintained version references in `docs/INSTALL.md` and
`docs/VERSION-HISTORY.md`.
`README.md` is intentionally excluded so historical release references remain
immutable. It runs `cargo build --workspace --quiet`, stages its files, and
unconditionally creates the release commit with `git commit -S`. A missing or
unusable signing identity therefore aborts the script; release commits cannot be
unsigned when created by this path.

The script neither pushes the branch nor creates a tag. Review the signed
commit, push the topic branch and wait for required CI.

If the previous release's signed date could be over 90 days old at publication,
check the [Linux installer window](INSTALL.md#linux) on the cut branch just
before merging. Review time counts against the 24 hours.

```bash
cut=$(sed -nE 's/^PREVIOUS_RELEASE="v[0-9.]+@([0-9]+)"$/\1/p' scripts/install-online.sh)
echo "$((cut + 86400 - $(date -u +%s))) seconds left for publication"
```

Leave enough time to tag, build and promote the release. If time is short,
replace only the timestamp after `@` in `PREVIOUS_RELEASE` with the output of
`date -u +%s`. Sign and push that change, wait for CI and check again before
merging. If the window expires, users must pin the old version explicitly
until the new release becomes `latest`.

## 3. Create the signed release tag

After synchronizing local `main`, run:

```bash
scripts/tag-release.sh X.Y.Z
```

The script fetches `origin/main` and tags, then requires a clean `main` exactly
equal to `origin/main`, matching versions in `Cargo.toml` and `CHANGELOG.md`, and
no remote tag with that name. It creates an annotated tag with `git tag -s`,
runs `git verify-tag`, and pushes only that tag.

If an earlier attempt created the local tag but failed before pushing, rerun the
same command after fixing the cause. `tag-release.sh` reuses the tag only after
checking that it is annotated, points to the current `HEAD`, and passes
`git verify-tag`. Delete the local tag only when one of those checks shows that
it is the wrong tag.

If a pushed tag fails before any release record is created and the fix changes
the tagged commit, a workflow rerun cannot contain that fix. First verify that
the releases API contains no public **or draft** release for the tag. After the
fix merges to `main`, delete only that failed tag locally and remotely, then run
`tag-release.sh` again so it creates a new signed tag at synchronized `main`.
The script deliberately refuses to overwrite a remote tag. If any release
record exists, do not move the tag; ship the correction as a patch release.

### Signing prerequisites

Both the release commit and tag need a Git signing identity. Release CI adds a
separate requirement for the tag: GitHub's tag-object API must report
`verification.verified: true`. GitHub can verify registered GPG keys as well as
SSH keys registered with key type **Signing Key**. The workflow checks the tag's
GitHub verdict; it does not check the release commit's GitHub verification
status.

Inspect the configured format, identity, and key before starting:

```bash
git config --get gpg.format || printf '%s\n' openpgp
git config --get user.email
git config --get user.signingkey
```

For SSH signing, confirm the public key and local verifier configuration:

```bash
ssh-keygen -lf "$(git config --get user.signingkey)"
allowed_signers=$(git config --path --get gpg.ssh.allowedSignersFile)
test -n "$allowed_signers" && test -r "$allowed_signers"
```

`gpg.ssh.allowedSignersFile` is required by Git's **SSH** signature verifier; it
is not a GPG-signing requirement. For GPG signing, confirm that the configured
secret key is available instead:

```bash
gpg --list-secret-keys "$(git config --get user.signingkey)"
```

In either format, exercise local tag verification and inspect GitHub's verdict
for a previous tag signed with the key you intend to reuse:

```bash
previous=v2.54.0
git verify-tag "$previous"
tag_object=$(git rev-parse "$previous")
gh api "repos/{owner}/{repo}/git/tags/${tag_object}" \
  --jq '.verification | {verified, reason}'
```

The expected API result is `verified: true` with `reason: valid`. A successful
local verification alone does not prove GitHub knows the key. Register the GPG
key, or add the SSH public key under GitHub Settings -> SSH and GPG keys as a
signing key, before pushing the new tag.

## What the tag triggers

For a `v*` tag, `.github/workflows/release.yml` first requires a GitHub-verified
annotated tag pointing at `origin/main` and checks the tag, `Cargo.toml`,
`flake.nix`, and `CHANGELOG.md` versions. Starting with `v6.2.0` the workflow
tests and builds four packages for Linux x86_64, Linux aarch64, macOS
universal and Windows x86_64. Each gets a canonical SHA-256 sidecar and a
signed update manifest entry. `universal-apple-darwin` covers both Apple
architectures. `x86_64-pc-windows-msvc` selects `kettle-windows-x86_64.zip`.

The `release-signing` environment supplies `KETTLE_UPDATE_SIGNING_KEY_PEM`. The
finalizer proves that secret matches `packaging/update-public.pem`, signs the
domain-separated update manifest, and stages exactly 14 files. These are
four packages, their four sidecars, the manifest and signature with their two
sidecars, the rendered Homebrew formula and the Arch `PKGBUILD`. The publish
job reverifies those files, creates or resumes a draft release, uploads and
checks the exact remote size/SHA-256 set, and only then makes the release public.
The `promote` job then points GitHub's latest release at the highest published
stable `vMAJOR.MINOR.PATCH` release (drafts and prereleases do not qualify), so
a patch for an older line cannot take latest from a newer one.

Once the release is public, `.github/workflows/upgrade.yml` upgrades to it the
way a user would. On x86_64 and arm64 Linux it installs the previous release
with that release's online installer, runs `kettle update --yes`, checks the
new version, checks that a second update finds nothing newer, and uninstalls
to an empty prefix. On macOS it swaps the new notarized bundle in place and
checks its seal. It cannot hold the release back; a failure means a quick
follow-up release. Rerun it for any pair with
`gh workflow run upgrade.yml -f to=vX.Y.Z -f from=vA.B.C`; `to` must be the
newest release, since `kettle update` installs that one.

## Verify the published artifacts

For `v6.2.0` and later, replace `vX.Y.Z` with the release tag and run this
from a trusted source checkout. Use the repository's public key. To check
older releases, follow the instructions at the corresponding tag.

```bash
set -euo pipefail
tag=vX.Y.Z
repo_root=$(git rev-parse --show-toplevel)
public_key="$repo_root/packaging/update-public.pem"
verify_dir=$(mktemp -d "${TMPDIR:-/tmp}/kettle-verify.XXXXXX")

gh release download "$tag" --repo Reddimus/kettle --dir "$verify_dir"
(
  cd "$verify_dir"
  for sidecar in *.sha256; do
    shasum -a 256 -c "$sidecar"
  done

  payload=$(mktemp)
  signature=$(mktemp)
  trap 'rm -f "$payload" "$signature"' EXIT
  printf 'kettle-update-manifest-v1\0' > "$payload"
  cat kettle-update-manifest.json >> "$payload"
  openssl base64 -d -A \
    -in kettle-update-manifest.json.sig -out "$signature"
  test "$(wc -c < "$signature" | tr -d '[:space:]')" -eq 64
  openssl pkeyutl -verify -rawin -pubin -inkey "$public_key" \
    -in "$payload" -sigfile "$signature"
  python3 "$repo_root/scripts/make-update-manifest.py" \
    --verify-existing kettle-update-manifest.json --tag "$tag" \
    --asset x86_64-unknown-linux-gnu=kettle-linux-x86_64.tar.gz \
    --asset aarch64-unknown-linux-gnu=kettle-linux-aarch64.tar.gz \
    --asset universal-apple-darwin=kettle-macos-universal.zip \
    --asset x86_64-pc-windows-msvc=kettle-windows-x86_64.zip
)
```

`packaging/update-public.pem` is deliberately not a release asset: downloading
a replacement key from the same channel as the files would not provide an
independent trust root. The `kettle-update-manifest-v1\0` prefix is the domain
separator covered by the Ed25519 signature; verifying the bare JSON instead is
expected to fail.

## Known gaps

- Pre-merge checks never see the released macOS artifact. The appearance gate
  can run a local candidate whose signing differs from the final artifact, and
  `just macos-update-smoke` checks the previous published archive. Only the
  release workflow's macOS package job, in the protected `macos-signing`
  environment, signs, notarizes, staples, and Gatekeeper-assesses the app it
  publishes.
- `scripts/verify-release-assets.py` checks the exact hosted asset set before
  publication (its default draft mode). Use `--expected-state published` to
  recheck the public release against the local assets.
