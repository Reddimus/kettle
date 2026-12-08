# Contributing to kettle

Keep each change focused and backed by tests for the behavior it changes. See
[Installation](docs/INSTALL.md#from-source) for build prerequisites and
[Testing](docs/TESTING.md) for gate commands and host requirements.

Participation follows our [Code of Conduct](CODE_OF_CONDUCT.md). Please report
security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## Development workflow

- **Stay within crate boundaries:** Read the owning crate, nearby tests, and
  `AGENTS.md` first. Reuse existing helpers, keep logic pure where practical,
  and isolate I/O at the edges.
- **Treat boundaries as untrusted:** Enforce explicit limits, permissions, and
  fail-closed behavior across terminal input, escape parsing, local IPC, state
  files, update archives, and installers.
- **Write targeted tests:** Add a regression that fails without your fix
  (unit tests alongside code, or cross-crate/subprocess checks in the owning
  crate's `tests/` directory); use source guards only when behavior tests cannot
  express a contract.
- **Keep docs synchronized:** Update CLI help, guides, assets, and the
  `[Unreleased]` changelog entry together when behavior changes, recording any
  unfinished items on the roadmap or deferred-audit list.

## Code and commit standards

- Prefer ASCII unless Unicode is already required (or matches product UI).
- Keep comments brief and explain non-obvious invariants or platform behavior
  (cite upstream specs where compatibility requires it); omit PR history or
  step-by-step narration.
- Add all user-visible UI strings in both English and Spanish inside
  `kettle-i18n` ([Translating](TRANSLATING.md)).
- Keep the tree green before each focused commit and leave unrelated edits
  untouched. Use `<crate>: <imperative summary>` subjects (such as
  `kettle-ui: Keep pinned previews open while searching`) and note the bug,
  fix, and test coverage in the commit body when non-obvious.

## Validation

Format changed crates while iterating, then run the workspace check and core gate:

```sh
cargo fmt -p <crate>
cargo fmt --all --check
just gauntlet
```

Run `just gauntlet-strict` for release or supply-chain edits (CI also checks
MSRV (Rust 1.95) and native desktop gates; see
[Testing](docs/testing/gates.md#what-strict-and-full-mean)). Always state which native,
GPU, or UI checks actually ran and any skipped legs with their reasons.

## Pull request checklist

Before requesting review:

- Explain the bug or trigger, user impact, and any security or compatibility
  tradeoffs cleanly from a first-time reader's perspective (include visuals or
  diagrams when helpful, and omit local-only context).
- Confirm scope, crate ownership, regression coverage, and doc/asset updates
  (including an `Unreleased` changelog entry for user-visible changes).
- List every verification command executed and any platform skips.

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
