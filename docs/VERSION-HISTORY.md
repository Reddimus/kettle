# Version history

This page summarizes Kettle's release history. The root `CHANGELOG.md` and the
files under `docs/changelog/` together contain the authoritative, complete
change history. Git tags and GitHub releases remain authoritative for shipped
versions and artifacts.

## Current baseline

These entries describe the version **this tree carries**. During release
preparation, the release commit sets `Cargo.toml`, `flake.nix`, and the
changelog before `tag-release.sh` creates the matching tag. Git tags and GitHub
releases remain authoritative for what has actually shipped.

- Latest version in this tree: `v6.2.0`, with matching source version,
  changelog heading and workspace dependency versions. These source records
  describe the prepared version; Git tags and releases establish what shipped.
- Current workspace version: `6.2.0`
- Release headings inspected: 203 across the root `CHANGELOG.md` and
  `docs/changelog/` archives. That count comprises `[Unreleased]` and 202 dated
  versions from `v0.1.0` through `v6.2.0`.
  During release preparation, the newest dated heading has no tag yet;
  `scripts/tag-release.sh` creates it after the release commit merges.
- Version-bearing source files that must stay in lockstep: workspace
  `Cargo.toml`, `flake.nix`, and the changelog. Release CI renders the Homebrew
  formula and Arch `PKGBUILD` from verified archives so their checksums cannot
  refer to a different version.

## Platform transition

- `v3.3.0` shipped the Windows archive, installer and signed update target.
  Its updater links to the release page when the target is missing.
- From `v4.0.0` until `v6.2.0`, releases omitted Windows packages. Windows CI
  continued to compile and test platform-specific code.
- `v6.2.0` restores the [Windows 11 x64 ZIP](INSTALL.md#windows-11-x64),
  `install.ps1` and the signed update target.

## Release eras

- `v0.1.0` to `v1.0.1` (2026-05-19 to 2026-05-20): initial public terminal
  foundation, packaging, release artifacts, and install documentation.
- `v1.1.0` to `v1.47.0` (2026-05-20 to 2026-05-29): rapid parity cycles for
  VT behavior, config compatibility, packaging reliability, and the first broad
  audit/test hardening passes.
- `v2.0.0` to `v2.9.0` (2026-05-30 to 2026-06-06): cross-platform polish,
  Windows behavior, theme work, dev-record support, screenshot coverage, and
  renderer correctness fixes.
- `v2.10.0` to `v2.20.0` (2026-06-07 to 2026-06-12): multiplexing, WSL-aware
  split behavior, tab tear-off work, control-plane foundations, and major
  performance improvements.
- `v2.21.0` to `v2.28.0` (2026-06-13 to 2026-06-19): GPU/background features,
  animated media, tab/theme settings, scrollbar work, and release packaging
  refreshes.
- `v2.29.0` to `v3.3.0` (2026-06-19 to 2026-08-24): cwd-aware titles and
  shell integration, GPU device-loss resilience, Ubuntu titlebar fixes,
  keyboard text selection, package-template lockstep, bounded/private recording
  retention, graphics-resource accounting, hardened control/MCP and durable
  state boundaries, and restartable installer-owned updates.
- `v4.0.0` to `v4.9.0` (2026-08-24 to 2026-10-02): Unix-first transition,
  Wayland clipboard and primary-selection hardening, macOS native titlebar and
  material support, Lua sandbox hardening, scrollback search, and `kettle ctl`/`mcp`.
- `v5.0.0` to `v5.9.0` (2026-10-11 to 2026-11-03): multilingual UI (`en`/`es`),
  Settings panel, sandboxed `kettle-media-worker` (Mermaid, SVG, raster, PDF,
  video preview/sound), shell completion cards, and GNOME client header bars.
- `v6.0.0` (2026-12-02): Linux CPU shared-memory default renderer, quick
  terminal with Wayland GlobalShortcuts portal, macOS centered titlebar tabs and
  two-row GNOME header tabs, compressed cold scrollback storage and lazy
  column-change reflow, configurable large pastes (`paste-max-bytes`),
  micro-animations, and expanded keybind/theme/navigation UX.
- `v6.1.0` to `v6.2.0` (2026-12-10 to 2026-12-16): overlay transitions and
  tab-strip reflow, **Font family** setting, Windows 11 x64 return with ZIP
  installer and signed updates, Find Across Panes & Tabs, inline tab/pane
  title editing, native OS file picker for background images, animated
  GIF/APNG/WebP playback and paged Markdown previews in the media viewer,
  prompt-mark preservation across reflows, `xdg-terminal-exec` / `Ctrl+Alt+T`
  desktop integration, and live cursor preview in Settings.

## Maintainer checks

Before cutting a public release, verify:

- `cargo metadata --no-deps` reports the intended workspace package version.
- `rg -n 'version = "|## \\[' Cargo.toml flake.nix CHANGELOG.md` shows only
  the intended version changes.
- `scripts/check-package-templates.sh --local` validates the package renderer
  before the tag exists.

After publication, run `scripts/check-package-templates.sh --require-release`
to prove the generated Homebrew/AUR metadata matches the exact tagged archive
sidecars.
