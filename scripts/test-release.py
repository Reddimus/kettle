#!/usr/bin/env python3
"""Command-level regression tests for release preparation and packaging."""

from __future__ import annotations

import hashlib
import json
import os
import plistlib
import shutil
import stat
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from unittest import mock
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RELEASE_SCRIPT = ROOT / "scripts" / "release.sh"

README = """Windows support ended with 3.3.0.
Historical source: https://github.com/Reddimus/kettle/blob/v3.3.0/README.md
"""

INSTALL = """Pin a specific version (recommended for reproducible installs):

```sh
curl -fsSL https://raw.githubusercontent.com/Reddimus/kettle/main/scripts/install-online.sh \\
  | KETTLE_VERSION=v3.3.0 sh
```

Every release from **v1.3.4** onward ships a `.sha256` sidecar (current latest: v3.3.0)

```sh
curl -fLO https://github.com/Reddimus/kettle/releases/download/v3.3.0/kettle-linux-x86_64.tar.gz
curl -fLO https://github.com/Reddimus/kettle/releases/download/v3.3.0/kettle-linux-x86_64.tar.gz.sha256
```

Archived [v3.3.0 package](https://github.com/Reddimus/kettle/releases/tag/v3.3.0).
Historical installer: https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/install.ps1
Historical download: https://github.com/Reddimus/kettle/releases/download/v3.3.0/kettle-windows-x86_64.zip
"""

HISTORY = """# Version history

- Latest version in this tree: `v3.3.0`, with matching source version,
- Current workspace version: `3.3.0`
- Release headings inspected: 3 across the root `CHANGELOG.md` and
  `docs/changelog/` archives. That count comprises `[Unreleased]` and 2 dated
  versions from `v0.1.0` through `v3.3.0`.
  During release preparation, the newest dated heading has no tag yet;
  `scripts/tag-release.sh` creates it after the release commit merges.

## Planned platform transition

- `v3.3.0` is the final Windows-supported release.
- `v4.0.0` removes Windows distribution support.
- Historical source: https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/install.ps1

## Release eras

- `v2.29.0` to `v3.3.0` (2026-06-19 to 2026-08-24): final Windows era.
"""


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


@contextmanager
def release_fixture(
    *, install: str = INSTALL, history: str = HISTORY, fuzz: bool = False
) -> Iterator[tuple[Path, dict[str, str], str]]:
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        scripts = root / "scripts"
        scripts.mkdir()
        copied_release = scripts / "release.sh"
        shutil.copy2(RELEASE_SCRIPT, copied_release)
        write(scripts / "install-online.sh", 'INSTALLER_VERSION="v3.3.0"\nPREVIOUS_RELEASE="v3.2.0@1"\n')

        write(
            root / "Cargo.toml",
            """[workspace]
members = []

[workspace.package]
version = "3.3.0"

[workspace.dependencies]
kettle-state = { path = "crates/kettle-state", version = "3.3.0" }
kettle-i18n = { path = "crates/kettle-i18n", version = "3.3.0" }
""",
        )
        write(root / "Cargo.lock", "# fixture lockfile\n")
        write(root / "flake.nix", '          version = "3.3.0";\n')
        write(
            root / "CHANGELOG.md",
            """# Changelog

## [4.0.0] — 2026-08-25
""",
        )
        write(root / "README.md", README)
        write(root / "docs" / "INSTALL.md", install)
        write(root / "docs" / "VERSION-HISTORY.md", history)
        if fuzz:
            write(root / "fuzz" / "Cargo.toml", '[package]\nname = "fixture-fuzz"\n')
            write(
                root / "fuzz" / "Cargo.lock",
                '[[package]]\nname = "kettle-media"\nversion = "3.3.0"\n\n'
                '[[package]]\nname = "libfuzzer-sys"\nversion = "0.4.9"\n',
            )

        real_git = shutil.which("git")
        if real_git is None:
            raise RuntimeError("git is required")
        fake_bin = root / "fake-bin"
        fake_bin.mkdir()
        write(
            fake_bin / "git",
            """#!/usr/bin/env bash
set -euo pipefail
if [ "${1:-}" = commit ]; then
    shift
    args=()
    for arg in "$@"; do
        [ "$arg" = -S ] || args+=("$arg")
    done
    exec "$KETTLE_TEST_REAL_GIT" commit --no-gpg-sign "${args[@]}"
fi
exec "$KETTLE_TEST_REAL_GIT" "$@"
""",
        )
        # `metadata` on the fuzz manifest moves its path crates to the
        # workspace's version, as a real offline re-resolution does, unless
        # the test makes it fail.
        write(
            fake_bin / "cargo",
            """#!/usr/bin/env sh
case "${1:-}" in
build) exit 0 ;;
metadata)
    [ "${KETTLE_TEST_FUZZ_METADATA:-ok}" = ok ] || exit 101
    version=$(sed -n 's/^version = "\\(.*\\)"$/\\1/p' Cargo.toml | head -1)
    sed "/kettle-media/{n;s/^version = .*/version = \\"$version\\"/;}" \
        fuzz/Cargo.lock > fuzz/Cargo.lock.new
    mv fuzz/Cargo.lock.new fuzz/Cargo.lock ;;
*) exit 1 ;;
esac
""",
        )
        for executable in (fake_bin / "git", fake_bin / "cargo", scripts / "install-online.sh"):
            executable.chmod(executable.stat().st_mode | stat.S_IXUSR)

        subprocess.run(
            [real_git, "init", "--quiet", "-b", "release-test"],
            cwd=root,
            check=True,
        )
        subprocess.run(
            [real_git, "config", "user.name", "Kettle fixture"],
            cwd=root,
            check=True,
        )
        subprocess.run(
            [
                real_git,
                "config",
                "user.email",
                "kettle-fixture@example.invalid",
            ],
            cwd=root,
            check=True,
        )
        for key in ("commit.gpgSign", "tag.gpgSign"):
            subprocess.run([real_git, "config", key, "false"], cwd=root, check=True)
        subprocess.run([real_git, "add", "."], cwd=root, check=True)
        subprocess.run(
            [real_git, "commit", "--quiet", "-m", "fixture"],
            cwd=root,
            check=True,
        )
        subprocess.run([real_git, "tag", "v3.3.0"], cwd=root, check=True)

        environment = os.environ.copy()
        environment.update(
            {
                "KETTLE_TEST_REAL_GIT": real_git,
                "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
            }
        )
        yield root, environment, real_git


def run_release(
    root: Path, environment: dict[str, str]
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", "scripts/release.sh", "4.0.0"],
        cwd=root,
        env=environment,
        capture_output=True,
        text=True,
        check=False,
    )


@unittest.skipIf(os.name == "nt", "release.sh requires a Unix shell")
class ReleaseScriptTests(unittest.TestCase):
    def test_fixture_disables_inherited_signing(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            config = Path(raw) / "gitconfig"
            config.write_text("[commit]\n gpgSign = true\n[tag]\n gpgSign = true\n"
                              "[gpg]\n program = /usr/bin/false\n")
            with mock.patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": str(config),
                                             "GIT_CONFIG_NOSYSTEM": "1", "GIT_EDITOR": "/usr/bin/false"}):
                try:
                    with release_fixture() as (root, _environment, git):
                        for key in ("commit.gpgSign", "tag.gpgSign"):
                            result = subprocess.run([git, "config", "--local", "--get", key],
                                                    cwd=root, capture_output=True, text=True, check=True)
                            self.assertEqual(result.stdout.strip(), "false")
                except subprocess.CalledProcessError as error:
                    self.fail(f"fixture inherited signing settings: {error}")

    def test_release_bump_preserves_archived_version_references(self) -> None:
        with release_fixture() as (root, environment, _real_git):
            start = int(time.time())
            result = run_release(root, environment)
            self.assertEqual(result.returncode, 0, result.stderr)

            readme = (root / "README.md").read_text(encoding="utf-8")
            install = (root / "docs" / "INSTALL.md").read_text(encoding="utf-8")
            history = (root / "docs" / "VERSION-HISTORY.md").read_text(encoding="utf-8")

            self.assertEqual(readme, README)
            # Every internal pin moves with the workspace, including crate
            # names with digits.
            manifest = (root / "Cargo.toml").read_text(encoding="utf-8")
            self.assertIn(
                'kettle-state = { path = "crates/kettle-state", version = "4.0.0" }',
                manifest,
            )
            self.assertIn(
                'kettle-i18n = { path = "crates/kettle-i18n", version = "4.0.0" }',
                manifest,
            )
            self.assertNotIn('version = "3.3.0"', manifest)
            installer = root / "scripts/install-online.sh"
            version, previous = installer.read_text().splitlines()
            self.assertEqual(version, 'INSTALLER_VERSION="v4.0.0"')
            self.assertRegex(previous, r'^PREVIOUS_RELEASE="v3\.3\.0@[0-9]+"$')
            self.assertTrue(start <= int(previous.split("@")[1][:-1]) <= time.time())
            self.assertTrue(installer.stat().st_mode & stat.S_IXUSR)
            self.assertIn("KETTLE_VERSION=v4.0.0", install)
            self.assertIn("current latest: v4.0.0", install)
            self.assertEqual(install.count("releases/download/v4.0.0/"), 2)
            self.assertIn(
                "[v3.3.0 package](https://github.com/Reddimus/kettle/releases/tag/v3.3.0)",
                install,
            )
            self.assertIn("blob/v3.3.0/scripts/install.ps1", install)
            self.assertIn("releases/download/v3.3.0/kettle-windows-x86_64.zip", install)
            self.assertIn("Latest version in this tree: `v4.0.0`", history)
            self.assertIn("Current workspace version: `4.0.0`", history)
            self.assertIn(
                "Release headings inspected: 3 across the root `CHANGELOG.md`",
                history,
            )
            self.assertIn("`[Unreleased]` and 2 dated", history)
            self.assertIn("`v0.1.0` through `v4.0.0`", history)
            self.assertIn(
                "During release preparation, the newest dated heading has no tag yet",
                history,
            )
            self.assertIn(
                "`scripts/tag-release.sh` creates it after the release commit merges",
                history,
            )
            self.assertIn("`v3.3.0` is the final Windows-supported release", history)
            self.assertIn("blob/v3.3.0/scripts/install.ps1", history)
            self.assertIn("`v2.29.0` to `v3.3.0`", history)

    def test_release_bump_fails_closed_on_anchor_drift(self) -> None:
        current_latest = (
            "Every release from **v1.3.4** onward ships a `.sha256` sidecar "
            "(current latest: v3.3.0)\n"
        )
        workspace_version = "- Current workspace version: `3.3.0`\n"
        fixtures = (
            ("missing install anchor", INSTALL.replace(current_latest, ""), HISTORY),
            (
                "duplicate history anchor",
                INSTALL,
                HISTORY.replace(workspace_version, workspace_version * 2),
            ),
        )

        for name, install, history in fixtures:
            with (
                self.subTest(name=name),
                release_fixture(install=install, history=history) as (
                    root,
                    environment,
                    real_git,
                ),
            ):
                result = run_release(root, environment)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertIn("expected exactly one matching line", result.stderr)
                status = subprocess.run(
                    [real_git, "status", "--porcelain=v1"],
                    cwd=root,
                    check=True,
                    stdout=subprocess.PIPE,
                    text=True,
                )
                self.assertEqual(status.stdout, "")


@unittest.skipIf(os.name == "nt", "release.sh requires a Unix shell")
class ReleaseFuzzLockTests(unittest.TestCase):
    def test_the_release_commit_refreshes_the_fuzz_lockfile(self) -> None:
        with release_fixture(fuzz=True) as (root, environment, real_git):
            result = run_release(root, environment)
            self.assertEqual(result.returncode, 0, result.stderr)
            lock = (root / "fuzz" / "Cargo.lock").read_text(encoding="utf-8")
            self.assertIn('name = "kettle-media"\nversion = "4.0.0"', lock)
            # Registry pins stay as they were.
            self.assertIn('name = "libfuzzer-sys"\nversion = "0.4.9"', lock)
            committed = subprocess.run(
                [real_git, "show", "--name-only", "--format=", "HEAD"],
                cwd=root,
                check=True,
                stdout=subprocess.PIPE,
                text=True,
            ).stdout.split()
            self.assertIn("fuzz/Cargo.lock", committed)

    def test_a_fuzz_lockfile_that_cannot_refresh_fails_closed(self) -> None:
        with release_fixture(fuzz=True) as (root, environment, real_git):
            environment["KETTLE_TEST_FUZZ_METADATA"] = "fail"
            result = run_release(root, environment)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn("could not refresh fuzz/Cargo.lock", result.stderr)
            status = subprocess.run(
                [real_git, "status", "--porcelain=v1"],
                cwd=root,
                check=True,
                stdout=subprocess.PIPE,
                text=True,
            )
            self.assertEqual(status.stdout, "")


class MacOSPermissionManifestTests(unittest.TestCase):
    def test_only_the_app_can_request_apple_events_permission(self) -> None:
        macos = ROOT / "packaging" / "macos"
        application = plistlib.loads((macos / "kettle.entitlements").read_bytes())
        self.assertEqual(
            application, {"com.apple.security.automation.apple-events": True}
        )
        self.assertIs(application["com.apple.security.automation.apple-events"], True)
        helpers = plistlib.loads((macos / "kettle-helper.entitlements").read_bytes())
        self.assertEqual(helpers, {})
        info = plistlib.loads((macos / "Info.plist").read_bytes())
        purpose = info.get("NSAppleEventsUsageDescription")
        self.assertIsInstance(purpose, str)
        self.assertTrue(purpose.strip())


class ReleaseWorkflowCrossBuildTests(unittest.TestCase):
    def test_aarch64_release_cross_build_installs_arm64_libc_headers(self) -> None:
        # `install-ci-linux-deps.sh` runs apt with `--no-install-recommends`,
        # so installing `gcc-aarch64-linux-gnu` alone omits `libc6-dev-arm64-cross`
        # and breaks C dependencies like `ring`. Keep release.yml in sync with
        # ci.yml's aarch64-linux job.
        workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        step = workflow.split("      - name: Build (Linux aarch64 cross)\n", 1)[1]
        step = step.split("\n      - name:", 1)[0]
        self.assertIn("gcc-aarch64-linux-gnu", step)
        self.assertIn("libc6-dev-arm64-cross", step)


@unittest.skipIf(os.name == "nt", "macOS package loop requires a Unix shell")
class MacOSWorkflowShellTests(unittest.TestCase):
    def test_native_shell_signs_nested_code_before_the_bundle(self) -> None:
        workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        step = workflow.split("      - name: Sign and notarize (macOS)\n", 1)[1]
        first = step.index("          while IFS= read -r -d '' candidate; do\n")
        last = step.index("          codesign --verify --deep --strict", first)
        signing = textwrap.dedent(step[first:last])
        with tempfile.TemporaryDirectory(prefix="kettle-macos-arguments-") as temporary:
            root = Path(temporary)
            app = root / "App with spaces" / "kettle.app"
            paths = [
                app / "Contents/MacOS/kettle",
                app / "Contents/MacOS/kettle-media-worker",
                app / "Contents/Frameworks/fixture library.dylib",
            ]
            for path in paths:
                write(path, "fixture bytes\n")
            fake_bin = root / "fake-bin"
            calls = root / "calls.jsonl"
            write(fake_bin / "file", "#!/bin/sh\nprintf '%s\\n' 'Mach-O fixture'\n")
            write(
                fake_bin / "codesign",
                """#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
calls = Path(os.environ['KETTLE_TEST_SIGN_CALLS'])
previous = [json.loads(line) for line in calls.read_text().splitlines()] if calls.exists() else []
target = sys.argv[-1]
if target in (os.environ['APP'], os.environ['APP'] + '/Contents/MacOS/kettle'):
    nested = set(json.loads(os.environ['KETTLE_TEST_NESTED_CODE']))
    if not nested.issubset({args[-1] for args in previous}):
        print('nested binaries must be signed before the app bundle', file=sys.stderr)
        sys.exit(1)
with calls.open('a', encoding='utf-8') as output:
    output.write(json.dumps(sys.argv[1:]) + '\\n')
""",
            )
            for executable in fake_bin.iterdir():
                executable.chmod(0o700)
            environment = os.environ.copy()
            environment.update(
                {
                    "APP": str(app),
                    "SIGNING_IDENTITY": "fixture signer",
                    "KEYCHAIN": str(root / "fixture keychain"),
                    "KETTLE_TEST_SIGN_CALLS": str(calls),
                    "KETTLE_TEST_NESTED_CODE": json.dumps(list(map(str, paths[1:]))),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                }
            )
            result = subprocess.run(
                ["/bin/bash", "-c", "set -euo pipefail\n" + signing],
                cwd=ROOT,
                env=environment,
                capture_output=True,
                text=True,
                timeout=15,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            commands = [json.loads(line) for line in calls.read_text().splitlines()]
            expected = [*paths[1:], app]
            self.assertEqual(len(commands), len(expected))
            self.assertEqual(commands[-1][-1], str(app))
            by_path = {args[-1]: args for args in commands}
            self.assertEqual(set(by_path), set(map(str, expected)))
            self.assertNotIn(str(paths[0]), by_path)
            for path in expected:
                args = by_path[str(path)]
                self.assertIn("--force", args)
                self.assertIn("--timestamp", args)
                for option, value in (
                    ("--options", "runtime"),
                    (
                        "--entitlements",
                        "packaging/macos/kettle.entitlements"
                        if path == app
                        else "packaging/macos/kettle-helper.entitlements",
                    ),
                    ("--sign", "fixture signer"),
                    ("--keychain", environment["KEYCHAIN"]),
                ):
                    self.assertEqual(args.count(option), 1)
                    self.assertEqual(args[args.index(option) + 1], value)
                if path == paths[1]:
                    self.assertEqual(args.count("--identifier"), 1)
                    self.assertEqual(
                        args[args.index("--identifier") + 1],
                        "org.kettle.terminal.media-worker",
                    )
                else:
                    self.assertNotIn("--identifier", args)


@unittest.skipIf(os.name == "nt", "macOS update smoke requires a Unix shell")
class MacOSUpdateSmokeTests(unittest.TestCase):
    def test_cached_archive_paths_reach_native_verifier(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fake_bin = root / "bin"
            fake_bin.mkdir()
            cache = root / "release cache"
            cache.mkdir()
            archive = cache / "v5.0.0-kettle-macos-universal.zip"
            data = b"archive fixture"
            archive.write_bytes(data)
            archive.with_suffix(".zip.sha256").write_text(
                hashlib.sha256(data).hexdigest() + "  kettle-macos-universal.zip\n"
            )
            programs = {
                "uname": "#!/bin/sh\nprintf '%s\\n' Darwin\n",
                "gh": "#!/bin/sh\nexit 97\n",
                "shasum": f"#!{sys.executable}\n"
                "import hashlib,pathlib,sys\n"
                "assert sys.argv[1:3] == ['-a', '256']\n"
                "print(hashlib.sha256(pathlib.Path(sys.argv[3]).read_bytes()).hexdigest())\n",
                "cargo": f"#!{sys.executable}\n"
                "import os,pathlib,sys\n"
                "assert sys.argv[1:] == ['test', '-p', 'kettle-update', '--lib', "
                "'a_published_archive', '--', '--nocapture']\n"
                "actual = pathlib.Path(os.environ['KETTLE_MACOS_ARCHIVE'])\n"
                "assert actual.resolve() == pathlib.Path(os.environ['EXPECTED_ARCHIVE']).resolve(), str(actual)\n"
                "assert actual.is_file()\n"
                "assert os.environ['KETTLE_MACOS_ARCHIVE_REQUIRED'] == '1'\n",
            }
            for name, text in programs.items():
                executable = fake_bin / name
                executable.write_text(text)
                executable.chmod(0o700)
            for absolute in (False, True):
                with self.subTest(absolute=absolute):
                    environment = os.environ.copy()
                    environment.update(
                        PATH=f"{fake_bin}{os.pathsep}{environment['PATH']}",
                        KETTLE_MACOS_ARCHIVE_CACHE=str(
                            cache if absolute else cache.name
                        ),
                        EXPECTED_ARCHIVE=str(archive),
                    )
                    result = subprocess.run(
                        [
                            "bash",
                            str(ROOT / "scripts/check-macos-update-smoke.sh"),
                            "v5.0.0",
                        ],
                        cwd=root,
                        env=environment,
                        capture_output=True,
                        text=True,
                        timeout=15,
                        check=False,
                    )
                    self.assertEqual(
                        result.returncode, 0, result.stdout + result.stderr
                    )


if __name__ == "__main__":
    unittest.main()
