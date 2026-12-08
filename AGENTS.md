# Kettle Repository Instructions

These instructions apply to the whole repository.

## Development

- Read the owning crate and nearby tests before changing behavior. Prefer the
  existing crate boundaries and shared helpers over duplicate implementations.
- Keep changes scoped. Do not discard or rewrite unrelated work in a dirty
  tree, and do not reformat files outside the task.
- Use ASCII unless a file already needs Unicode. Keep comments concise and
  focused on non-obvious invariants or platform behavior; omit PR history and
  step-by-step narration.
- Treat terminal input, escape-sequence parsing, local IPC, persistence, update
  archives, and installer paths as security boundaries. Enforce explicit size,
  permission, validation, and failure semantics.
- Add focused regression tests for behavior changes. Platform-specific code
  must retain portable unit coverage and be exercised on its native CI runner.

## Validation

Format only the Rust crates you changed while iterating, then run the repository
gate:

```sh
cargo fmt -p <crate>
cargo fmt --all --check
just gauntlet
```

Before a release or supply-chain change, run `just gauntlet-strict`. It also
requires locally installed `cargo-deny`, `cargo-audit`, `cargo-shear`, `zizmor`,
`lychee`, `shellcheck`, `ruff`, and `typos`; `just static-checks` runs the last
five alone.
Useful focused commands include `cargo test -p <crate>` and
`cargo clippy -p <crate> --all-targets -- -D warnings`.

Do not claim a platform, GPU, installer, or live-UI check passed unless it was
actually run. Record skipped checks and the reason.

## Version Control

- Commit in focused units with `<crate>: <imperative summary>` subjects, and
  keep the tree green before each one.
- Do not use destructive history or worktree commands to remove changes you did
  not create.

## Documentation

- Keep guides short, clear, and easy to scan; link to the owning reference
  instead of duplicating detail. Keep user-visible flags and behavior
  synchronized across clap help, README, `docs/`, installer scripts,
  desktop/man-page assets, and tests. Architecture changes belong in
  `docs/ARCHITECTURE.md` or its deep dives under `docs/architecture/`;
  verification changes belong in `docs/TESTING.md` or `docs/testing/`.
  Keep each overview short: a one-line summary and a link to the deep dive.
- Write PRs, documents, and comments from a first-time reader's perspective as
  concisely as possible without sacrificing quality, omitting local-only
  context (machine names, scratch paths, personal workflows, or prior session
  state) unless directly relevant.
- Include videos, GIFs, images, or Mermaid diagrams whenever they serve as
  helpful visual aids.

## Code Review Rules

- Follow `.github/review-policy.md`.
