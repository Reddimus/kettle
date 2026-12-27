# Install

Start with [README.md](../README.md#install) for a quick install. This guide
covers requirements, other install options, updates and removal.

## Supported platforms

| Platform | Architecture | Requirements and support |
|---|---|---|
| Linux | x86_64 | Tier 1; prebuilt glibc 2.35+ archive |
| Linux | aarch64 | Tier 1 distribution; cross-built glibc 2.35+ archive; native runtime checks are manual |
| macOS | Intel and Apple Silicon | Tier 1; signed, notarized universal app; macOS 11+ |
| [Windows 11](#windows-11-x64) | x64 (MSVC) | Per-user ZIP installer starting with 6.2.0 |
| Other Linux targets | armv7l, i686, riscv64 | Experimental source builds; no prebuilt archives or guaranteed GPU support |

Prebuilt Linux archives work on Ubuntu 22.04+, Debian 12 and distributions
with a compatible glibc. They do not run on stock musl-based Alpine. On older
systems, use Nix or build from source. See [Testing](testing/ci.md#release-pipeline-releaseyml)
for the distinction between package validation and native runtime coverage.

## Linux

The online installer needs curl with `--max-filesize`, GNU tar, OpenSSL 3.0+
with Ed25519 support, and Python 3. It installs under `~/.local` without sudo.

Pin the version for a reproducible install:

```sh
curl -fsSL https://raw.githubusercontent.com/Reddimus/kettle/main/scripts/install-online.sh \
  | KETTLE_VERSION=v6.2.1 sh
```

For a custom prefix, use `KETTLE_PREFIX`. The invoking user needs write access:

```sh
curl -fsSL https://raw.githubusercontent.com/Reddimus/kettle/main/scripts/install-online.sh \
  | KETTLE_PREFIX=/usr/local sh
```

You can combine `KETTLE_PREFIX` and `KETTLE_VERSION`. The installer verifies
current releases against the signed manifest before extraction. For `latest`,
it rejects invalid timestamps and dates over 24 hours ahead. A manifest older
than 90 days must match the installer's own release. During the first 24 hours
after a release cut, the installer also accepts the previous release in case
publication is still in progress. To install another older version, verify its
tag and pin it explicitly.

The installer refuses unsafe paths, changed managed files and package-manager
collisions. On Linux
distributions with a default `umask 002` (such as Ubuntu or Fedora), existing
group-writable destination directories under `~/.local` (for example
`~/.local/bin` at mode `0775`) are refused before downloading with the exact
`chmod go-w` command to remove group/other write access. Review and move
conflicting files aside before retrying; do not overwrite an unknown tree.
See [Updates](UPDATES.md) for the verification and recovery rules.

### From a downloaded release tarball

Download the archive for your architecture and verify it as described
[below](#verifying-a-download-sha-256). For x86_64:

```sh
tar -xzf kettle-linux-x86_64.tar.gz
cd kettle
./install.sh
```

The installer places both `kettle` and `kettle-media-worker` in `~/.local/bin`,
the launcher in `~/.local/share/applications`, and icons under
`~/.local/share/icons/hicolor`. It uses an absolute PNG icon path so the user
launcher does not depend on an icon cache. Add `~/.local/bin` to `PATH`. If the
launcher does not appear, log out and back in. Press **Super** and type
**kettle** to launch, then run `kettle --version` to check the install:

![A new Kettle window on GNOME, with its header bar and one pane showing kettle --version, the reply kettle 6.0.0, and the next prompt](images/linux-version.png)

### Uninstalling

To remove the installation:

```sh
~/.local/share/kettle/install.sh --uninstall
```

For a custom prefix, run its `share/kettle/install.sh --uninstall` instead.
Removal checks the installation record and leaves unrelated prefix files alone.
If installation was interrupted, rerun the same installer to finish it before
retrying removal. A changed managed file or untrusted path can block recovery;
inspect the reported conflict first.

## macOS

Unzip `kettle-macos-universal.zip` and move `kettle.app` to `~/Applications`
(create it if needed), or to `/Applications` if writable. Official apps are
Developer ID signed, notarized and stapled. Local and PR preview bundles are
unsigned development builds.

Run CLI commands in a Kettle pane, such as `kettle --version` to check the
install:

![A Kettle window on macOS, its pane showing kettle --version and the reply kettle 6.0.0](images/macos-version.png)

From another terminal, use the bundle path:

```sh
~/Applications/kettle.app/Contents/MacOS/kettle --version
```

To uninstall, quit Kettle and move the app to Trash. This leaves your config,
recordings and other user data in place. Use `kettle --config-path` before
removing the app if you also want to review its configuration.

## Windows 11 x64

Releases from 4.0.0 through 6.1.x have no Windows package. To recover or
remove an earlier installation, see the
[3.3.0 release](https://github.com/Reddimus/kettle/releases/tag/v3.3.0)
and its [recovery instructions](https://github.com/Reddimus/kettle/blob/v3.3.0/docs/INSTALL.md).

Download `kettle-windows-x86_64.zip` and `kettle-windows-x86_64.zip.sha256`
from the same [release](https://github.com/Reddimus/kettle/releases)
(6.2.0 or later). In Windows PowerShell
5.1, check the download before extracting it.

```powershell
$zip = 'kettle-windows-x86_64.zip'
$expected = (Get-Content -LiteralPath "$zip.sha256" -Raw -ErrorAction Stop).Split()[0]
$actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256 -ErrorAction Stop).Hash
if ($actual -ne $expected) { throw 'SHA-256 mismatch' }
```

If the check fails, stop and download both files again. The checksum detects
corruption. For signature verification, see
[Verify the published artifacts](RELEASING.md#verify-the-published-artifacts).

Extract the entire verified ZIP into an empty folder. From that folder, run
the installer as your regular user. The script is unsigned. The execution
policy below applies only to this process. If your organization restricts
scripts, follow its software installation policy.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
```

It installs to `%LOCALAPPDATA%\Programs\kettle`, adds a Start menu shortcut
and an Installed apps entry, and updates your user `PATH`. Open a new shell
and run `kettle --version`. The shortcut starts `kettle.exe`. The `kettle.com`
console launcher waits for CLI commands and returns their exit codes.

You can append these options to the install command.

- `-NoPath` skips the `PATH` change.
- `-WithShellIntegration` adds hooks to your Windows PowerShell profile.
  Close your profile editor before adding or removing the hooks.
  [Automatic integration](SHELL-INTEGRATION.md#automatic-integration) needs
  no profile edit.
- `-Prefix "$env:LOCALAPPDATA\Portable\kettle"` installs a separate copy
  without Start menu, registry, `PATH` or profile changes.
  Choose a private, dedicated folder named `kettle` on a fixed local drive.

If a ZIP installation is interrupted, close Kettle and repeat the command
from the verified ZIP with the same prefix. If rollback reports a conflict,
move the named file outside the install folder and retry. Keep the transaction
folder intact. Rename any customized shortcut the installer reports before
retrying.

If the installer reports an unfinished update, start the installed Kettle,
close it and retry. A damaged update journal can prevent both replacement
and removal. Leave that folder intact and use `-Prefix` above to install a
separate copy. Launch `kettle.exe` from the new folder.

Kettle runs shells natively through ConPTY. It prefers PowerShell 7, then
Windows PowerShell 5.1, then the command interpreter in `%ComSpec%`. To run
Linux tools, [choose a WSL distribution](CONFIG.md#launching-wsl--ubuntu-as-your-shell-windows).
Windows has no `kettle-media-worker`, so `kettle show` and agent previews
are unavailable.

To remove Kettle, close its windows and use **Settings → Apps → Installed apps**
or run the installed script in Windows PowerShell. For a custom prefix, use
the script in that folder with `-Uninstall`.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Programs\kettle\install.ps1" -Uninstall
```

## Open Kettle with Ctrl+Alt+T

On Ubuntu 25.04 and later, Ctrl+Alt+T opens the terminal that
[`xdg-terminal-exec`](https://github.com/Vladimir-csp/xdg-terminal-exec)
picks. Put Kettle first in your list:

```sh
echo kettle.desktop > ~/.config/xdg-terminals.list
```

This replaces the list. If `~/.config/ubuntu-xdg-terminals.list` exists, it
takes priority, so put `kettle.desktop` on its first line instead. Apps that
open commands in your default terminal then use Kettle too.

On other Linux desktops, add a custom keyboard shortcut that runs `kettle`.
On Windows, create a separate desktop shortcut to `kettle.exe` (leaving the
installer's Start menu shortcut untouched) and set **Properties → Shortcut
key**. Pressing `T` there gives Ctrl+Alt+T. If Kettle is already running, the
shortcut opens a new window.

## Package managers and Nix

Each release includes a `PKGBUILD` and a Homebrew formula. This snapshot has
no published `kettle-bin` AUR package or `reddimus/kettle` Homebrew tap. Use the
release app/archive, or follow the local packaging instructions in
[Arch](../packaging/arch/README.md) and
[Homebrew](../packaging/homebrew/README.md).

With Nix and flakes enabled, you can run or install directly from the repository:

```sh
nix run github:reddimus/kettle
nix profile install github:reddimus/kettle
nix profile remove kettle
```

The flake defines x86_64/aarch64 Linux and Apple Silicon macOS outputs. Intel
macOS needs the universal release app. Only x86_64 Linux has a repository Nix
build/runtime CI check. Linux packages include the media worker; Darwin Nix
packages provide the text terminal, with media unavailable under the worker
signature policy. On Linux, Kettle defaults to CPU rendering via
shared memory without loading a GPU driver; a host GPU driver is optional and
needed only when opting into `renderer = gpu`. See [Nix packaging](../packaging/nix/README.md) for pinned tags,
home-manager, system configuration, driver setup and `nix develop`.

## Updating

Official Linux and Windows installer layouts and the macOS app can update
themselves. To update manually, run one of these commands.

```sh
kettle update
# Non-interactive automation:
kettle update --yes
```

Kettle verifies the signed manifest, size and SHA-256 before replacing files.
It never requests elevation or restarts open windows. The macOS updater replaces
the whole bundle. On Windows, close all Kettle windows to let the staged
update finish. Package-manager, Cargo, Nix, manually copied and `local-dev`
installs must use their original install method. Rebuild source installs and
rerun the installer. See [Updates](UPDATES.md) for automatic update policy and
recovery. Updating from macOS 3.1.1 requires a manual app replacement once.

## Verifying a download (SHA-256)

Every release from **v1.3.4** onward ships a `.sha256` sidecar (current latest: v6.2.1)

Download the matching archive and sidecar before extracting. For Linux x86_64:

```sh
curl -fLO https://github.com/Reddimus/kettle/releases/download/v6.2.1/kettle-linux-x86_64.tar.gz
curl -fLO https://github.com/Reddimus/kettle/releases/download/v6.2.1/kettle-linux-x86_64.tar.gz.sha256
sha256sum -c kettle-linux-x86_64.tar.gz.sha256
```

On macOS, download the universal ZIP and its sidecar, then run:

```sh
shasum -a 256 -c kettle-macos-universal.zip.sha256
```

A good download prints `kettle-linux-x86_64.tar.gz: OK` (or
`kettle-macos-universal.zip: OK`). `FAILED`, followed by
`WARNING: 1 computed checksum did NOT match`, means the file is damaged;
download it again.

These checks detect corruption. The online installer and self-updater also
require the independent Ed25519 signature for current releases; missing or
failed authentication stops installation.

## From source

Requires Rust ≥ 1.95 (the workspace MSRV).
Linux also needs a C toolchain and these Debian/Ubuntu development packages:

```sh
sudo apt-get install -y build-essential pkg-config libfontconfig1-dev libfreetype6-dev \
  libx11-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev

git clone https://github.com/Reddimus/kettle
cd kettle
cargo build --locked --release -p kettle
cargo build --locked --profile media-worker -p kettle-media-worker
cp target/media-worker/kettle-media-worker target/release/kettle-media-worker
./target/release/kettle
```

Install the equivalent development packages on other Linux distributions.
Runtime rendering uses CPU shared-memory presentation (`wl_shm`/MIT-SHM) by
default; opting into `renderer = gpu` also needs a Vulkan loader and a hardware
or software driver (`libvulkan1` and `mesa-vulkan-drivers` on Debian/Ubuntu).

macOS also needs Apple's command-line developer tools. Run Cargo from the
checkout so it picks up the macOS 11 deployment target for both architectures.
When building from outside the checkout with `--manifest-path`, set
`MACOSX_DEPLOYMENT_TARGET=11.0`. Official universal app packaging has
additional [Xcode and signing requirements](../packaging/macos/README.md).

On Linux and macOS, build the worker separately. Its `media-worker` profile
retains unwinding and keeps its image codecs separate from the terminal's
clipboard TIFF feature.
The commands above use Cargo's default target directory. A custom target
location must also place the worker beside the terminal. `cargo install --path
crates/kettle` installs only the terminal; media reports `worker_missing` until
the sibling worker is installed. Unsigned local macOS workers are unavailable
under the release signature policy.

On Linux, build and install both binaries with:

```sh
./scripts/install.sh
```

Use `./scripts/install.sh --skip-build` only after building both outputs.
Source installs are marked `local-dev`, so stable self-updates cannot replace
them. To record each desktop-launcher session from a source install:

```sh
just install-recording
just install-recording "$HOME/Kettle recordings"
```

This recipe needs [just](https://github.com/casey/just). Stable release installs
should use `record = on` and `record-dir` in config because updates replace the
launcher. See [Recording](RECORDING.md) for limits and retention, and
[Testing](TESTING.md) for build validation.

On Windows 11 x64, install Rust with the `x86_64-pc-windows-msvc` toolchain,
Visual Studio Build Tools with **Desktop development with C++** and a Windows
SDK. From the checkout, build the GUI and console launcher together.

```powershell
cargo build --locked --release -p kettle
.\target\release\kettle-console.exe --version
.\target\release\kettle.exe
```

## Optional media dependencies

On macOS and Linux, GIF, APNG and animated WebP need no external decoder.
macOS also reads MP4 and QuickTime through AVFoundation and HEIF and AVIF
stills through ImageIO. Other
video formats, HEIF and AVIF stills on Linux, and AVIF before macOS 13 need
FFmpeg and ffprobe. Untiled stills need version 7.1 or later and multi-tile
grids need 8.1 or later. For a single-tile grid, use version 9 or later of
both tools. The tile must fill the picture with no crop, offset or transform.

```sh
brew install ffmpeg          # macOS
sudo apt install ffmpeg      # Debian / Ubuntu
sudo dnf install ffmpeg-free # Fedora; codec availability varies
```

Kettle searches only `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`,
`/run/current-system/sw/bin` and `~/.nix-profile/bin`, with trusted ownership
and permissions. A temporary addition to `PATH` does not make a decoder
available. Kettle uses no GStreamer.

Linux video, PDF, HEIF and AVIF decoding need Landlock (kernel 5.13+ with
Landlock enabled). Containers must permit its three syscalls in their seccomp
policy. Without it, other images, SVG and Mermaid remain available, but
videos, PDFs and HEIF and AVIF stills are refused.
Linux sound also needs PulseAudio or a compatible PipeWire server and
`libpulse.so.0` (`libpulse0` on Debian/Ubuntu).

Open videos externally with QuickTime Player on macOS or `/usr/bin/mpv` on Linux
(`sudo apt install mpv` / `sudo dnf install mpv`), and open PDFs with Preview on
macOS or `/usr/bin/papers` / `/usr/bin/evince` on Linux (the external-open item
stays hidden if missing). See [Automation and MCP](AGENT.md) for playback,
previews, and decoder diagnostics.
