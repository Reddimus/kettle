# Claude Code Instructions

Follow [`AGENTS.md`](AGENTS.md) for repository-wide engineering, validation,
documentation, and version-control rules.

Kettle is a Rust workspace of sixteen crates. Start with `Cargo.toml`, the owning
crate, and its nearby tests. Use the existing `just` recipes for validation.

Keep the crate boundaries listed in the [crate map](docs/ARCHITECTURE.md#crate-map).

Terminal output, control messages, recordings, configuration, sessions, update
archives, and installer paths may contain untrusted or private data. Keep them
bounded, permission-restricted, and out of logs and fixtures unless explicitly
scrubbed.
