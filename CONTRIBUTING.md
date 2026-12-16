# Contributing to kettle

Keep each change focused and backed by tests for the behavior it changes. See
[Installation](docs/INSTALL.md#from-source) for build prerequisites and
[Testing](docs/TESTING.md) for gate commands and host requirements.

Participation follows our [Code of Conduct](CODE_OF_CONDUCT.md). Please report
security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## Engineering rules

[AGENTS.md](AGENTS.md) holds the rules for every contributor, human or agent:
keep the repository lean, and how to design, test, document, validate, commit,
and open pull requests.

## Pull request checklist

Run checks from the smallest to the widest:

```mermaid
flowchart LR
    accTitle: Contributor checks, smallest first
    accDescr: A change runs crate tests, then just gauntlet, gauntlet-strict, and gauntlet-full, then multi-OS CI.
    edit["Edit the owning crate<br/>(see the codebase map)"] --> unit["cargo test -p CRATE<br/>cargo fmt --all --check"]
    unit --> prepr["just gauntlet<br/>tests · Clippy · rustdoc · fixtures"]
    prepr --> strict["just gauntlet-strict<br/>vendor · deny/audit · static · Mermaid"]
    strict --> full["just gauntlet-full<br/>native GPU, UI, and packaging"]
    full --> ci["Multi-OS CI<br/>Ubuntu · macOS · Windows · MSRV 1.95"]
```

On Windows 11 x64, use the MSVC toolchain and Windows PowerShell 5.1.
Run `just gauntlet` and the [isolated installer checks](docs/testing/supply-chain.md#windows-installer)
for installer changes. The strict and full recipes run on Linux and macOS.

Fill in the [pull request template](.github/PULL_REQUEST_TEMPLATE.md) for a
first-time reader: the trigger and user impact, the size change, and every
verification command you ran, with any platform skips.

PRs receive automated advisory review from Greptile under the
[review policy](.github/review-policy.md) and
[repository config](.greptile/config.json); maintainers can trigger the
[quota fallback](.github/review-fallback.md) if Greptile credits are exhausted.

## Codebase map

| Crate / dir | Responsibility |
| --- | --- |
| `crates/kettle` | CLI flags, `exec`, `ctl`, and MCP entry points |
| `crates/kettle-ui` | Event loop, windowing, splits/tabs, input, settings, media viewer |
| `crates/kettle-core` | PTY lifecycle, grid state, search, links, and quick-select hints |
| `crates/kettle-vt` | Escape/image extractors (kitty, Sixel, iTerm2, OSC 7/133) |
| `crates/kettle-render` | CPU and GPU backends, text shaping, chrome layout, and screenshots |
| `crates/kettle-config` | `key=value` parsing, themes, keybinds, palette, and SSH config |
| `crates/kettle-i18n` | Build-time compiled English/Spanish UI catalogue |
| `crates/kettle-state` | Atomic persistence, owner-trusted paths, and file locks |
| `crates/kettle-update` | Signed manifests, bounded archives, and journaled self-updates |
| `crates/kettle-remote` | SSH/container process detection and remote protocol helpers |
| `crates/kettle-ctl` | NDJSON control protocol, local IPC transport, and discovery |
| `crates/kettle-media` | Media requests, authorization, limits, and worker handshake |
| `crates/kettle-media-worker` | Sandboxed worker binary (rlimits, seccomp/Landlock/Seatbelt) |
| `crates/kettle-media-render` | In-worker raster, SVG, PDF, Markdown, and Mermaid rendering |
| `crates/kettle-media-native` | AVFoundation/ImageIO and bounded FFmpeg/ffprobe video decoding |
| `crates/kettle-test-support` | Shared test fixtures and workspace drift guards |
| `scripts/`, `packaging/`, `.github/` | Build helpers, installers/desktop assets, and CI workflows |

See [Architecture](docs/ARCHITECTURE.md) for invariants across crate boundaries.

## Git hooks and app icons

- Enable optional pre-commit checks with `git config core.hooksPath .githooks`
  (automatically runs the gate on code and test-embedded doc edits).
- Ignore non-semantic formatting commits in blame via
  `git config blame.ignoreRevsFile .git-blame-ignore-revs`.
- To regenerate app icons (requires Pillow) and verify 8-bit RGBA Linux assets:
  ```sh
  python3 scripts/gen-icons.py
  file packaging/linux/kettle-*.png
  ```
  Commit source and generated assets together
  ([macOS packaging](packaging/macos/README.md) and
  [Icon validation](docs/testing/supply-chain.md#supply-chain-fixture-gates)).

## Releasing

Follow [RELEASING.md](docs/RELEASING.md) using `scripts/release.sh` and
`scripts/tag-release.sh`; never bump versions or tag manually.
