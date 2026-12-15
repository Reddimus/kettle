# Supply-chain fixture gates

Part of the [Testing overview](../TESTING.md). Release, package and installer fixtures, and the release trust boundary.

Installer and release work needs fixture checks as well as Rust updater tests.
These suites use temporary repositories, fake services, or synthetic archives.
They do not publish releases or require production signing credentials.
Run the relevant recipe while iterating, then strict and full before release.

`cargo test -p kettle-update` also exercises real loopback HTTP responses:
error statuses, oversized declared and chunked bodies, truncated bodies,
and exact signed artifact sizes. These transport checks supplement signature
and archive validation; they do not prove public HTTPS availability.

On Linux, `cargo test -p kettle-update` also checks that a directory on an
update's write path that its group can write is refused before the download,
naming the directory and its `chmod`, and again before the first replacement if
it turns writable during the download. Run these under umask `002` as well as
`022`.

| Recipe | What it protects |
| --- | --- |
| `just update-manifest-test` | Signed-feed bytes, trust root, sidecars, signing command wiring |
| `just release-assets-test` | Exact draft asset names, sizes, and SHA-256 binding |
| `just release-script-test` | Release preparation, version/document updates, immutable historical references |
| `just package-manifest-test` | Inner manifests, Linux packing and macOS ZIP compaction at the 128-entry limit, bounded extraction, media installation |
| `just online-installer-test` | Online install parsing, implied parent directories, transport limits, no downgrade, hostile archives |
| `just package-templates` | Deterministic Homebrew/AUR template rendering and optional published checks |
| `just icons-check-required` | Generated icon geometry, rasters, and formats with tooling required |
| `just icns-smoke` | macOS release icon assets through Xcode actool |
| `just linux-installer-smoke` | Real install/uninstall paths in isolated prefixes |

The macOS release job creates its ZIP with `ditto`, then runs
`python3 scripts/package-manifest.py compact-macos --archive ARCHIVE.zip` to
omit redundant parent-directory records. The portable package fixtures check
nested notice bytes, executable modes, ZIP metadata, empty directories and the
unchanged 128-entry limit. The native release job checks the extracted bundle's
signature and notarization again; the signed candidate also needs
`scripts/check-macos-update-smoke.sh ARCHIVE.zip` before tagging.

## Fixture commands

The main Python suites can also run directly:

```sh
python3 scripts/test-update-manifest.py
python3 scripts/test-verify-release-assets.py
python3 scripts/test-release.py
python3 scripts/test-package-manifest.py
python3 scripts/test-install-media.py
python3 scripts/test-install-online.py
```

Run all of them after changing signer/publisher boundaries, installer parsing,
archive handling, or release metadata.
Release fixtures need Git and the tools used by the mocked command paths.
Online-installer coverage needs a supported Linux/POSIX host and GNU tar;
its real transport fixtures need curl and openssl.
The online-installer suite also exercises installed curl against a local HTTPS
server. It tests bounded retries and file-size enforcement without remote data.
Check its output for unavailable native prerequisites.

The package suite checks path traversal, links, collisions, metadata bounds,
case aliases, and safe extraction into a newly created output root.
It accepts aliases in an existing parent only after canonicalizing that parent.
It must still reject a pre-planted output-root link.
Do not weaken these tests to make an unusual temporary directory pass.

On macOS, the update-manifest suite also tests the native keychain helper
against disposable keychains. It does not rewrite the developer's user search
list. Other hosts cannot prove that native helper works.
Mock signing fixtures check argument order and paths containing spaces;
they do not establish notarization or Gatekeeper acceptance.

### Windows installer

On Windows 11 x64, run the installer tests from the checkout in Windows
PowerShell 5.1 after building both launchers.

```powershell
just release
powershell.exe -NoProfile -NonInteractive -File scripts/check-windows-installer.ps1
```

The harness uses private test locations for installation and removal.
Keep the Start menu, profile, registry and `PATH` checks isolated from the
user's desktop. Check the [release ZIP](../RELEASING.md#windows-packages)
separately. A fixture run cannot verify a published update.

## Real packages and published assets

`just linux-installer-smoke` builds the release binary and worker, then uses
isolated prefixes. It checks local development and release-tarball layouts,
recording-path validation, ownership markers, uninstall safety, and assets.
When the matching tag and asset exist, it also exercises the online installer.
A not-yet-published asset can skip that online part.
Record that separately from the local install/uninstall result.

`just package-templates` checks source rendering on a feature branch.
Its fixtures check the complete theme and font licenses in the NOTICE staged
for Linux, macOS, and the common Nix install hook. They compare installed
license files for those layouts, Homebrew, and Arch. The Linux archive also
includes the full TokyoNight license in NOTICE for existing updaters. Nix's
`tokyonight-license` flake check compares that license in the final store files.
Installer tests cover recorded license replacement and removal, and reject
linked sources and destinations. The Linux updater transaction test compares
installed license bytes with the verified archive and checks their provenance;
a portable map test keeps the Linux document destinations and modes covered on
other CI hosts.
At an exact clean release tag, auto mode also checks published assets.
The underlying script's `--require-release` makes that check mandatory:

```sh
scripts/check-package-templates.sh --require-release
```

This mode needs the release to exist and needs network access.
A source-only template pass is not publication proof.

`just macos-update-smoke` downloads or reuses a published notarized archive,
checks its sidecar, and runs the real bundle updater with codesign and spctl:

```sh
just macos-update-smoke
```

The script sets `KETTLE_MACOS_ARCHIVE_REQUIRED=1` itself.
A missing archive fails on macOS; other hosts print a skip.
The recipe accepts a tag argument; empty selects the latest release.
It also accepts an existing archive path with its sidecar beside it, so a
notarized candidate can be tested before publication.
This gate is outside `gauntlet-full`; its default route needs network access.
It needs Rust, gh for downloads, and native macOS signing-verification tools.
Synthetic update tests cannot replace it.

## Release trust boundary

The release workflow separates the protected signer from the publisher.
The signer has the Ed25519 secret and read-only repository permission.
The publisher has repository write permission and no signing secret.
Before publishing, it verifies the signature, binds local archives to the
signed manifest, regenerates package metadata, and verifies the remote draft.

Keep these checks in the fixture suites when changing either job.
A successful archive build alone does not prove the published set is complete.
The release and upgrade jobs are mapped in [CI](ci.md#ci).
