# Updating Kettle

## Commands

```text
kettle --check-update     Check the authenticated stable feed without installing
kettle update             Check, prompt, download, verify, and install
kettle update --yes       Confirm non-interactively for scripts
kettle --update           Convenience alias for interactive `kettle update`
```

Kettle omits `-u` to avoid accidental upgrades. Updates never restart running
windows; open terminals keep running until closed:

- **Linux:** Replaces files immediately for the next launch, while older running
  processes preserve their taskbar identity for new windows.
- **macOS:** Reopening Kettle from the Dock launches or focuses the updated
  bundle while old windows finish running. (Upgrade once from 3.1.1 manually.)
- **Windows (historical through v3.3.0):** Clients older than v2.35 need a
  one-time upgrade to v2.35 via `install.ps1` before self-update applies.

## Automatic updates

By default (`update-policy = auto`), Kettle performs no network request on the
very first launch (creating throttle state only), then checks daily in the
background and installs newer signed releases for your next launch:

```ini
# default: install in the background, use on the next launch
update-policy = auto
# announce updates without installing
update-policy = notify
# disable automatic update checks
update-policy = off
# minimum check interval in hours (default 24 = daily)
update-check-interval-hours = 24
```

- **Notices:** Each release's available, installed, or failed state announces
  once across windows in an active top-center toast (7 seconds, pauses on hover
  or focus, fade respects `reduce-motion`, zero focus stealing). **Details**
  opens About; **Dismiss update notice** in the palette suppresses it
  persistently.
- **Long-lived sessions & distro builds:** An hourly in-session check obeys the
  configured interval without re-announcing already-installed versions. The legacy
  `update-check` alias maps to `notify`/`off` (`update-policy` always wins), and
  builds with `KETTLE_PACKAGED` disable automatic checks so your OS package
  manager owns updates. Explicit CLI checks still work.

## Supported layouts and ownership

| Installation | Self-update support |
| --- | --- |
| Linux (`install.sh` / `install-online.sh`, `x86_64` / `aarch64`) | **Supported.** Verified by signed `stable` marker. |
| macOS (`kettle.app`, v3.2.0+) | **Supported** (replace v3.1.1 manually once; translocated Downloads copies must move to Applications first). |
| Source (`local-dev` marker), Cargo, Nix, Homebrew, AUR, manual copies | **Refused.** Rebuild or upgrade through the owning package manager. |
| Windows 3.3.0 EOL / older 3.x | **EOL:** 3.3.0 links to the release page when viewing 4.0+ feeds; upgrade 3.x to 3.3.0 to see the notice. |

Kettle inspects only its own running executable path (never searching `PATH` or
requesting privilege elevation). On Linux, only official installers write the
`stable` ownership marker matching the target and channel; source builds write
`local-dev` (unrelated to runtime `record` flags). On macOS, ownership is
verified from `kettle.app`'s Developer ID bundle signature, layout, and writable
parent directory.

### Historical Windows transactions (through v3.3.0)

Prior to Windows retirement in 4.0, Windows installs staged a bounded schema-3
capsule (`kettle-update-manifest.json` + Ed25519 signature, verified before and
inside the out-of-process helper under strict update and running locks, an
unshared `CreateFileW` ZIP handle loaded into immutable memory, and up to three
retries with five-minute handoff-timeout protection before quarantining up to
eight failed diagnostics in `.kettle-update-failed-*.json`). Dedicated
`kettle`-named prefixes and `install.ps1` shared the same lock and handle-chain
rules.

## Verification and recovery

Every check below **fails closed**: nothing is modified until signature,
freshness, version, archive, and inner-manifest verification all pass:

```mermaid
flowchart TD
    fetch["fetch kettle-update-manifest.json<br/>+ detached Ed25519 signature"]
    sig{"signature valid over the<br/>domain-separated payload?"}
    fresh{"published within 90 days<br/>and not &gt;24h in the future?"}
    newer{"candidate strictly newer than<br/>running AND installed?"}
    dl["download, capped at 256 MiB<br/>into one private handle / reserved buffer"]
    digest{"exact byte length and<br/>SHA-256 from the manifest?"}
    parse["parse archive in memory<br/>max 128 entries, 512 MiB output<br/>reject traversal, links, dupes, device names"]
    inner{"inner kettle-package-manifest.json<br/>matches every path, size, SHA-256, mode?"}
    apply["take the install-prefix lock,<br/>journal, then atomically replace<br/>each destination on its own filesystem"]
    reject["rejected — nothing is written"]

    fetch --> sig
    sig -- no --> reject
    sig -- yes --> fresh
    fresh -- no --> reject
    fresh -- yes --> newer
    newer -- no --> reject
    newer -- yes --> dl --> digest
    digest -- no --> reject
    digest -- yes --> parse --> inner
    inner -- no --> reject
    inner -- yes --> apply
```

- **Signed feed freshness & anti-rollback:** Releases publish
  `kettle-update-manifest.json` plus a detached Ed25519 signature checked
  against Kettle's compiled-in public key. Feeds older than 90 days or more than
  24 hours in the future, and candidates not strictly newer than both running
  and installed binaries, are rejected.
- **In-memory archive & manifest enforcement:** Downloads cap at 256 MiB;
  archives parse in memory (max 128 entries and 512 MiB output, rejecting links,
  traversal, duplicates, case aliases, special/encrypted entries, and mismatched
  sizes). Linux tarballs carry an inner `kettle-package-manifest.json` verified
  per file before replacement. macOS packages omit an extra file inside
  `Contents/` (which would break the code seal) and instead extract into a held
  `0700` FD-pinned sibling directory, verify both `codesign` and `spctl`
  (ensuring notarization matches), and swap the `.app` bundle atomically before
  reaping the old bundle on a subsequent locked startup.
- **Crash-safe journal:** A schema-2 journal checkpoints backups (up to 512 MiB,
  64 KiB stream buffers) before mutating destinations:

```mermaid
stateDiagram-v2
    [*] --> prepared: journal written,<br/>backups taken
    prepared --> applying: first destination mutated
    applying --> committed: every destination published
    applying --> rolling_back: interrupted or failed
    prepared --> rolling_back: interrupted before publication
    rolling_back --> rolling_back: resumes from<br/>the last checkpoint
    rolling_back --> [*]: destinations restored
    committed --> [*]: journal and backup discarded only after a<br/>process at least the target version reaches<br/>the managed startup checkpoint

    note right of rolling_back
        Restoring a destination requires its current
        size and SHA-256 to equal the journalled
        replacement fingerprint. If another writer
        changed it, rollback stops and preserves
        everything for manual resolution.
    end note
```

- **Journal invariants:** Interrupted updates verify untouched replacement
  fingerprints before rolling back cleanly (halting safely if an external
  writer touched a file), sync final `0600`/`0755` permissions on staged inodes
  before publication, and keep backups until a launched binary at or above the
  target version confirms startup. All lock files live outside `/Applications` in
  user-owned state directories (`$XDG_STATE_HOME/kettle`).
- **Release CI separation:** Signed annotated tags trigger artifact builds, a
  read-only signer job, and a secret-free publisher that re-verifies hashes and
  exact draft uploads. Cut any 3.3.x security hotfix from `v3.3.0` (4 targets),
  not post-4.0 `main`. `universal-apple-darwin` serves Intel + Apple Silicon in
  one lipo binary while Windows 3.3.0 treats absent `x86_64-pc-windows-msvc` in
  4.0+ manifests as an EOL redirect.

## Signing-key rotation

Unannounced key replacements fail closed everywhere because manifests currently
pin one Ed25519 root key (`packaging/update-public.pem`). Rotating keys
requires a bridge release:

1. Generate the successor key inside release key custody (never commit private
   keys or copy them to workstations).
2. Ship multi-key verification + key IDs across the updater, online installer,
   manifest tooling, and cross-consumer tests while signing the bridge release
   with the current key.
3. Publish a subsequent release signed by the successor key once clients support
   it, then retire the old public key after the minimum upgrade floor passes.

If key compromise is suspected, halt signing and publication immediately and
recover exclusively through independently authenticated OS/package releases.
