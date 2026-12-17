# Updating Kettle

## Commands

```text
kettle --check-update     Check the authenticated stable feed without installing
kettle update             Check, prompt, download, verify, and install
kettle update --yes       Confirm non-interactively for scripts
kettle --update           Convenience alias for interactive `kettle update`
```

`--check-update` prints successful results to stdout. If a check fails, it
prints the diagnostic to stderr and exits with status 1.

Kettle omits `-u` to avoid accidental upgrades. Updates never restart running
windows; open terminals keep running until closed:

- **Linux:** Replaces files immediately for the next launch, while older running
  processes preserve their taskbar identity for new windows.
- **macOS:** Reopening Kettle from the Dock launches or focuses the updated
  bundle while old windows finish running. (Upgrade once from 3.1.1 manually.)
- On **Windows 11 x64**, the updater stages the verified ZIP. Close all Kettle
  windows to finish the update. A CLI command that hands off to the helper
  exits with status `75` without running. Retry it after the update.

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
  once across windows and restarts in a top-center toast of the active window
  (no extra desktop notification, zero focus stealing; waits while Kettle is in
  the background). Its 7-second timer pauses on hover or when an accessibility
  user focuses a button, showing at full strength and staying at least 3 seconds
  afterwards (`reduce-motion` disables fading). **Details** opens About;
  **Dismiss update notice** in the palette suppresses it persistently.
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
| Windows 11 x64 (official ZIP installed with `install.ps1`) | **Supported** from 6.2.0, including managed custom prefixes. |

Kettle inspects only its own running executable path (never searching `PATH` or
requesting privilege elevation). On Linux, only official installers write the
`stable` ownership marker matching the target and channel; source builds write
`local-dev` (unrelated to runtime `record` flags). On macOS, ownership is
verified from `kettle.app`'s Developer ID bundle signature, layout, and writable
parent directory.

### Windows updates

Version 6.2.0 restores `x86_64-pc-windows-msvc` in the signed
manifest. From 4.0.0 until 6.2.0 the target was absent, so 3.3.0 offered
the release page instead of an in-place update. Versions before 2.35 lack
the update helper. For a manual upgrade, use the
[Windows installer](INSTALL.md#windows-11-x64).

The updater checks `.kettle-install.json` beside `kettle.exe` for the
installer, `stable` channel and target. It stages a private ZIP and a schema-3
pending record. A separate helper takes the update lock, then the running
lock. It rechecks the signature, installed version, ZIP and package manifest
before replacing files. The inner manifest records every payload path, size
and SHA-256, with `null` for the Unix mode. The installer follows the same
lock order.

Kettle will not stage an update while the ZIP installer's
`<prefix>.install-transaction` folder exists. Leave that folder intact,
close Kettle and rerun `install.ps1` from the verified, extracted ZIP
with the same `-Prefix`.

Kettle tries to install an update up to three times. If an attempt stops
after replacing the executable, the new version handles the retry and
checks the installed version again after rollback. If the last attempt
stops mid-update, the helper can try once to roll back the matching
transaction. Handoff timeouts count once the update has been pending
for five minutes. After three, startup stops requesting retries. A helper
already running can still proceed. A later startup tries to set the pending
record aside. Kettle keeps up to eight
`.kettle-update-failed-*.json` files.

## Verification and recovery

Kettle replaces installed files only after checking the signature, freshness,
version, archive and platform-specific package contents.

```mermaid
flowchart TB
    accTitle: Update verification
    accDescr: An update installs only after its signature, age, version, download, archive, and inner manifest all pass, and failed checks leave the installation unchanged.
    subgraph manifest["Manifest checks"]
        direction LR
        fetch["fetch kettle-update-manifest.json<br/>+ detached Ed25519 signature"] --> sig{"signature valid over the<br/>domain-separated payload?"}
        sig -- yes --> fresh{"published within 90 days<br/>and not &gt;24h in the future?"}
        fresh -- yes --> newer{"candidate strictly newer than<br/>running AND installed?"}
    end
    subgraph archive["Archive checks"]
        direction LR
        dl["download, capped at 256 MiB<br/>into one private handle / reserved buffer"] --> digest{"exact byte length and<br/>SHA-256 from the manifest?"}
        digest -- yes --> parse["parse archive<br/>max 128 entries, 512 MiB output<br/>reject traversal, links, dupes, device names"]
        parse --> inner{"inner kettle-package-manifest.json<br/>matches every path, size, SHA-256, mode?"}
    end
    manifest -- "all yes" --> archive
    archive -- "all yes" --> apply["take the install-prefix lock,<br/>journal, then atomically replace<br/>each destination on its own filesystem"]
    manifest & archive -- "any no" --> reject["rejected — installed files unchanged"]
```

- **Signed feed freshness & anti-rollback:** Releases publish
  `kettle-update-manifest.json` plus a detached Ed25519 signature checked
  against Kettle's compiled-in public key over a domain-separated payload. Feeds
  older than 90 days or more than 24 hours in the future, and candidates not
  strictly newer than both running and installed binaries, are rejected.
- **Archive limits.** Downloads cap at 256 MiB. Linux checks a memory buffer.
  Windows verifies and parses the ZIP through the same unshared file handle.
  Archives allow at most 128 entries and 512 MiB of output. Linux tarballs and
  Apple-created macOS ZIPs omit redundant directory records so nested license
  notices fit. Kettle rejects links, traversal, duplicates, case aliases,
  special or encrypted entries, Windows device names and mismatched sizes.
- **Linux prefix preflight & inner manifests:** Before downloading anything (and
  again before touching the journal or backups), Linux checks every destination
  directory belongs to this user or `root` and is not group/world-writable
  unless sticky—failing early with the exact `chmod go-w` command for umask-`002`
  paths. Linux tarballs carry an inner `kettle-package-manifest.json`
  (generated and re-verified with `scripts/package-manifest.py` before signing)
  to pin every file's path, size, SHA-256, and Unix mode.
- **macOS bundle seal & atomic swap:** macOS `.app` packages omit extra files
  inside `Contents/` (which would break Apple's code seal). Instead, the updater
  extracts into a held `0700` FD-pinned sibling directory (`O_NOFOLLOW`/`O_EXCL`),
  verifies both `codesign` and `spctl` (so orphaned notarization tickets fail),
  and exchanges bundles atomically.
- **Crash-safe journal:** A schema-2 journal checkpoints backups (up to 512 MiB,
  64 KiB stream buffers) with durable phases (`prepared`, `applying`,
  `rolling_back`, `committed`) before mutating destinations:

```mermaid
stateDiagram-v2
    accTitle: Update journal phases
    accDescr: The journal moves from prepared to applying to committed, and an interruption rolls back from the last checkpoint.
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
        changed it, rollback leaves it, restores the
        rest, and keeps the journal and backup for
        manual resolution.
    end note
```

- **Journal & rollback invariants:** Interrupted updates verify untouched
  replacement fingerprints before rolling back (halting safely with an explicit
  conflict notice if an external writer modified a file), sync final
  `0600`/`0755` permissions and preserved descriptors on staged inodes before
  publication, and retain backups until a launched binary at or above the target
  version confirms startup. If one file cannot be restored, rollback continues
  with the others and keeps the journal for recovery. On macOS and Linux,
  `--version`, `--help` and `kettle ctl` remain available during recovery.
  On Windows, even these commands exit with status `75` if they hand off to
  the update helper. The Linux installers retire validated pending journals.
  macOS keeps per-install update locks in `$XDG_STATE_HOME/kettle` (default
  `~/.local/state/kettle`), outside `/Applications`. Linux uses
  `<prefix>/.kettle-update.lock`.
- **macOS displaced bundles & leftovers:** The displaced `.kettle-update-previous-*`
  bundle holds an advisory directory lock and device/inode record so the next
  start reaps it safely without colliding with concurrent updates. Any
  unrecorded `0700` leftover owned by this user is moved briefly into a private
  same-volume state directory, verified via `codesign` + `PlistBuddy` (same
  bundle ID/team, older version), and removed—or reported once if skipped.
- **Windows installer.** The installer holds directory handles from the drive
  root, rejects reparse points and recognizes only known legacy `.bak-*` files.
- **Release CI.** Signed annotated tags trigger artifact builds, a read-only
  signer job and a separate publisher that rechecks the draft uploads. See
  [release targets and historical versions](RELEASING.md#windows-packages).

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
