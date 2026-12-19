#!/usr/bin/env python3
"""Hermetic tests for make-update-manifest.py."""

from __future__ import annotations

import base64
import hashlib
import importlib.util
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest


sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("make-update-manifest.py")
ROOT = SCRIPT.parent.parent
SPEC = importlib.util.spec_from_file_location("make_update_manifest", SCRIPT)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

# A workflow shaped like release.yml, with one extra step between the two
# the changelog test reads. Slicing from one step heading to another
# reports that extra step's script as part of the Linux step.
SPLIT_TRAP_WORKFLOW = """jobs:
  package:
    steps:
      - name: Package (Linux)
        run: |
          mkdir -p dist/kettle/packaging/linux
          cp LICENSE NOTICE README.md CHANGELOG.md dist/kettle/
      - name: Stage extra documentation
        run: |
          mkdir -p dist/kettle/docs
          cp -R docs/changelog dist/kettle/docs/
      - name: Package (macOS .app bundle)
        run: |
          mkdir -p "$APP/Contents/Resources/docs"
          cp -R docs/changelog "$APP/Contents/Resources/docs/"
      - name: Sign and notarize (macOS)
        run: codesign --sign "$SIGNING_IDENTITY" "$APP"
"""

STEP_HEADING = re.compile(r"^(?P<indent> *)- name: (?P<name>.*?) *$")


def workflow_step(workflow: str, name: str) -> str:
    """Return the workflow step named `name`, heading line included.

    Slicing up to the next step's heading, found by that step's name, is
    fragile. A step inserted between the two silently joins the slice, so
    assertions about this step can pass on the inserted step's script.
    Renaming the next step silently runs the slice to the end of the file.
    Instead, this finds the step by its own heading, requires that heading
    to appear exactly once, and ends the step at the first line indented no
    deeper than the heading's `-`.
    """
    lines = workflow.splitlines(keepends=True)
    headings = [
        (index, match)
        for index, line in enumerate(lines)
        if (match := STEP_HEADING.match(line)) and match.group("name") == name
    ]
    if len(headings) != 1:
        raise LookupError(
            f"{len(headings)} workflow steps are named {name!r}, expected 1"
        )
    start, heading = headings[0]
    indent = len(heading.group("indent"))
    for end in range(start + 1, len(lines)):
        body = lines[end].lstrip(" ")
        if not body.strip():
            continue
        if len(lines[end]) - len(body) <= indent:
            return "".join(lines[start:end])
    return "".join(lines[start:])


class ManifestTests(unittest.TestCase):
    def assets(self, root: Path, *, windows=False):
        result = []
        for target, name in MODULE.EXPECTED_NAMES.items():
            if target == "x86_64-pc-windows-msvc" and not windows:
                continue
            path = root / name
            path.write_bytes((target + "\n").encode("ascii"))
            result.append((target, path))
        return result

    def test_timestamp_matches_client_rfc3339_boundary(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            assets = self.assets(root)
            valid = MODULE.build_manifest('v4.1.0', '2026-07-11T00:00:00Z', assets)
            for timestamp in ('now', '', '2026-02-29T00:00:00Z', '2026-07-11 00:00:00Z',
                              '2026-07-11T24:00:00Z', '2026-07-11T00:00:00',
                              '2026-07-11T00:00:00.0000000000Z', '1969-12-31T23:59:59Z',
                              '1970-01-01T00:00:00+02:00', '1970-01-01T01:59:59+02:00',
                              '2026-07-11T00:00:00+24:00', '2026-07-11T00:00:60Z'):
                with self.subTest(timestamp=timestamp):
                    with self.assertRaisesRegex(ValueError, 'RFC 3339'):
                        MODULE.build_manifest('v4.1.0', timestamp, assets)
                    document = {**valid, 'published_at': timestamp}
                    path = root / 'manifest.json'
                    path.write_bytes(MODULE.encode_manifest(document))
                    with self.assertRaisesRegex(ValueError, 'RFC 3339'):
                        MODULE.verify_manifest(path, 'v4.1.0', assets)
            for timestamp in ('1970-01-01T00:00:00Z', '1970-01-01T02:00:00+02:00',
                              '2000-02-29T12:34:56.123456789+02:30',
                              '2026-07-11T00:00:00-07:00', '9999-12-31T23:59:59+23:59'):
                self.assertEqual(MODULE.build_manifest('v4.1.0', timestamp, assets)['published_at'], timestamp)

    def test_documented_verification_binds_archives_and_stops_on_failure(self):
        for command in ("bash", "openssl", "shasum", "python3"):
            if shutil.which(command) is None:
                self.skipTest(f"{command} is required by the documented recipe")
        recipe = (ROOT / "docs/RELEASING.md").read_text().split(
            "## Verify the published artifacts\n", 1
        )[1].split("```bash\n", 1)[1].split("\n```", 1)[0]
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            repository = root / "repo"
            downloads = root / "downloads"
            for directory in ("packaging", "scripts", "tmp"):
                (repository / directory).mkdir(parents=True)
            downloads.mkdir()
            shutil.copy2(SCRIPT, repository / "scripts" / SCRIPT.name)
            assets = self.assets(downloads, windows=True)
            manifest = downloads / "kettle-update-manifest.json"
            manifest.write_bytes(MODULE.encode_manifest(MODULE.build_manifest(
                "v6.2.0", "2026-07-26T10:00:00-07:00", assets
            )))

            def openssl(*arguments):
                result = subprocess.run(
                    ["openssl", *map(str, arguments)],
                    capture_output=True, timeout=10,
                )
                self.assertEqual(result.returncode, 0, result.stderr.decode())
                return result.stdout

            key = root / "private.pem"
            openssl("genpkey", "-algorithm", "ED25519", "-out", key)
            (repository / "packaging/update-public.pem").write_bytes(
                openssl("pkey", "-in", key, "-pubout")
            )
            payload = root / "payload"
            payload.write_bytes(b"kettle-update-manifest-v1\0" + manifest.read_bytes())
            signature = downloads / "kettle-update-manifest.json.sig"
            signature.write_bytes(base64.b64encode(openssl(
                "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", payload
            )) + b"\n")

            def refresh_sidecars():
                for path in list(downloads.iterdir()):
                    if not path.name.endswith(".sha256"):
                        digest = hashlib.sha256(path.read_bytes()).hexdigest()
                        path.with_name(path.name + ".sha256").write_text(
                            f"{digest}  {path.name}\n", encoding="ascii"
                        )

            def verify(tag="v6.2.0"):
                preamble = (
                    'fixture_repo=$1\nfixture_assets=$2\n'
                    'export TMPDIR="$fixture_repo/tmp"\n'
                    'git() { printf "%s\\n" "$fixture_repo"; }\n'
                    'gh() { for destination; do :; done; '
                    'cp "$fixture_assets"/* "$destination"; }\n'
                )
                return subprocess.run(
                    ["bash", "-c", preamble + recipe.replace("tag=vX.Y.Z", f"tag={tag}"),
                     "verify-doc", str(repository), str(downloads)],
                    capture_output=True, text=True, timeout=30,
                )

            refresh_sidecars()
            result = verify()
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            for target, archive in assets:
                with self.subTest(target=target):
                    original = archive.read_bytes()
                    archive.write_bytes(b"x" * len(original))
                    refresh_sidecars()
                    result = verify()
                    self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                    archive.write_bytes(original)
            refresh_sidecars()
            self.assertNotEqual(verify("v6.2.1").returncode, 0)
            (downloads / (manifest.name + ".sha256")).write_text(
                f"{'0' * 64}  {manifest.name}\n", encoding="ascii"
            )
            self.assertNotEqual(verify().returncode, 0)
            signature.write_bytes(base64.b64encode(b"x" * 64) + b"\n")
            refresh_sidecars()
            self.assertNotEqual(verify().returncode, 0)

    def test_manifest_is_complete_deterministic_and_hashed(self):
        with tempfile.TemporaryDirectory() as raw:
            assets = self.assets(Path(raw))
            first = MODULE.build_manifest("v4.0.0", "2026-07-11T00:00:00Z", assets)
            second = MODULE.build_manifest(
                "v4.0.0", "2026-07-11T00:00:00Z", list(reversed(assets))
            )
            self.assertEqual(first, second)
            self.assertEqual(first["version"], "4.0.0")
            self.assertEqual(len(first["assets"]), 3)
            self.assertTrue(all(len(asset["sha256"]) == 64 for asset in first["assets"]))

    def test_windows_only_returns_with_6_2(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            windows = ("x86_64-pc-windows-msvc", root / "kettle-windows-x86_64.zip")
            previous = self.assets(root)
            current = self.assets(root, windows=True)
            self.assertIn(windows, current)
            stamp = "2026-07-11T00:00:00Z"
            path = root / "manifest.json"
            for tag, expected, wrong in (
                ("v4.0.0", previous, current),
                ("v6.1.3", previous, current),
                ("v6.2.0", current, previous),
                ("v6.10.0", current, previous),
                ("v7.0.0", current, previous),
            ):
                with self.subTest(tag=tag):
                    manifest = MODULE.build_manifest(tag, stamp, expected)
                    path.write_bytes(MODULE.encode_manifest(manifest))
                    MODULE.verify_manifest(path, tag, expected)
                    with self.assertRaisesRegex(ValueError, "exactly one"):
                        MODULE.verify_manifest(path, tag, wrong)
            with self.assertRaisesRegex(ValueError, "exactly one"):
                MODULE.build_manifest("v6.2.0", stamp, [*current, windows])
            with self.assertRaisesRegex(ValueError, "requires kettle-windows"):
                MODULE.build_manifest("v6.2.0", stamp, [*previous, (windows[0], path)])

    def test_existing_signed_manifest_binds_exact_local_artifacts(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            assets = self.assets(root)
            manifest = MODULE.build_manifest(
                "v4.1.0",
                "2026-07-26T10:00:00-07:00",
                assets,
            )
            path = root / "kettle-update-manifest.json"
            canonical = MODULE.encode_manifest(manifest)
            path.write_bytes(canonical)
            MODULE.verify_manifest(path, "v4.1.0", assets)

            path.write_bytes(canonical[:-1] + b" \n")
            with self.assertRaisesRegex(ValueError, "exactly bind"):
                MODULE.verify_manifest(path, "v4.1.0", assets)

            path.write_bytes(canonical)
            assets[0][1].write_bytes(b"substituted")
            with self.assertRaisesRegex(ValueError, "exactly bind"):
                MODULE.verify_manifest(path, "v4.1.0", assets)

    def test_rejects_prerelease_missing_and_misnamed_assets(self):
        with tempfile.TemporaryDirectory() as raw:
            assets = self.assets(Path(raw))
            with self.assertRaises(ValueError):
                MODULE.build_manifest("v4.0.0-rc.1", "2026-07-11T00:00:00Z", assets)
            with self.assertRaises(ValueError):
                MODULE.build_manifest("v4.0.0", "2026-07-11T00:00:00Z", assets[:-1])
            wrong = list(assets)
            wrong[0] = (wrong[0][0], Path(raw) / "wrong.zip")
            wrong[0][1].write_bytes(b"wrong")
            with self.assertRaises(ValueError):
                MODULE.build_manifest("v4.0.0", "2026-07-11T00:00:00Z", wrong)

    def test_three_target_manifest_rejects_pre_retirement_releases(self):
        with tempfile.TemporaryDirectory() as raw:
            assets = self.assets(Path(raw))
            with self.assertRaisesRegex(ValueError, "v4.0.0 and later"):
                MODULE.build_manifest("v3.3.0", "2026-07-11T00:00:00Z", assets)

    def test_release_generator_matches_shipped_client_artifact_limit(self):
        feed_source = (
            ROOT / "crates" / "kettle-update" / "src" / "feed.rs"
        ).read_text(encoding="utf-8")
        rust_match = re.search(
            r"const MAX_ARTIFACT_BYTES: u64 = ([0-9]+) \* 1024 \* 1024;",
            feed_source,
        )
        self.assertIsNotNone(rust_match)
        rust_limit = int(rust_match.group(1)) * 1024 * 1024
        self.assertEqual(MODULE.MAX_ARTIFACT_BYTES, rust_limit)

        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            assets = self.assets(root)
            oversized = root / MODULE.EXPECTED_NAMES["aarch64-unknown-linux-gnu"]
            with oversized.open("wb") as stream:
                stream.truncate(MODULE.MAX_ARTIFACT_BYTES + 1)
            with self.assertRaisesRegex(ValueError, "outside the accepted range"):
                MODULE.build_manifest("v4.0.0", "2026-07-11T00:00:00Z", assets)
            real = root / "real.tar.gz"
            real.write_bytes(b"payload")
            oversized.unlink()
            oversized.symlink_to(real)
            with self.assertRaises(ValueError) as ctx:
                MODULE.build_manifest("v4.0.0", "2026-07-11T00:00:00Z", assets)
            self.assertNotIn("outside the accepted range", str(ctx.exception))

    def test_production_trust_root_is_locked_across_release_consumers(self):
        trusted_pem = (ROOT / "packaging" / "update-public.pem").read_text(
            encoding="ascii"
        )
        self.assertTrue(trusted_pem.endswith("\n"))
        pem_lines = trusted_pem.strip().splitlines()
        self.assertEqual(pem_lines[0], "-----BEGIN PUBLIC KEY-----")
        self.assertEqual(pem_lines[-1], "-----END PUBLIC KEY-----")
        public_der = base64.b64decode("".join(pem_lines[1:-1]), validate=True)
        ed25519_spki_prefix = bytes.fromhex("302a300506032b6570032100")
        self.assertTrue(public_der.startswith(ed25519_spki_prefix))
        public_key = public_der[len(ed25519_spki_prefix) :]
        self.assertEqual(len(public_key), 32)
        self.assertEqual(
            hashlib.sha256(public_key).hexdigest(),
            "e8e73619a959b34c24fa255714719a61c9cee810340bf041497c39475ab2dbb7",
        )

        rust_source = (
            ROOT / "crates" / "kettle-update" / "src" / "lib.rs"
        ).read_text(encoding="utf-8")
        rust_match = re.search(
            r"pub const UPDATE_PUBLIC_KEY: \[u8; 32\] = \[(.*?)\];",
            rust_source,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(rust_match)
        rust_key = bytes(
            int(value, 16)
            for value in re.findall(r"0x([0-9a-fA-F]{2})", rust_match.group(1))
        )
        self.assertEqual(rust_key, public_key)

        installer = (ROOT / "scripts" / "install-online.sh").read_text(
            encoding="utf-8"
        )
        installer_match = re.search(
            r"MANIFEST_PUBLIC_KEY_PEM='(-----BEGIN PUBLIC KEY-----\n"
            r".*?\n-----END PUBLIC KEY-----)'",
            installer,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(installer_match)
        self.assertEqual(installer_match.group(1), trusted_pem.strip())

        release_workflow = (
            ROOT / ".github" / "workflows" / "release.yml"
        ).read_text(encoding="utf-8")
        self.assertIn(
            "openssl pkey -pubin -in packaging/update-public.pem",
            release_workflow,
        )
        self.assertIn(
            "openssl pkeyutl -verify -rawin -pubin "
            "-inkey packaging/update-public.pem",
            release_workflow,
        )

    def test_release_finalizer_uses_the_bounded_extractor_and_remote_digests(self):
        release_workflow = (
            ROOT / ".github" / "workflows" / "release.yml"
        ).read_text(encoding="utf-8")
        publication = release_workflow.split("\n  finalize:\n", 1)[1]
        self.assertEqual(
            publication.count("scripts/package-manifest.py extract"),
            6,
        )
        for archive, target in (
            ("dist/kettle-windows-x86_64.zip", "x86_64-pc-windows-msvc"),
            (
                "dist/kettle-linux-x86_64.tar.gz",
                "x86_64-unknown-linux-gnu",
            ),
            (
                "dist/kettle-linux-aarch64.tar.gz",
                "aarch64-unknown-linux-gnu",
            ),
        ):
            self.assertEqual(release_workflow.count(f"--archive {archive}"), 2)
            self.assertGreaterEqual(release_workflow.count(f"--target {target}"), 2)
        self.assertNotIn("tar -xzf dist/kettle-", release_workflow)
        self.assertNotIn("unzip -q dist/kettle-", release_workflow)
        self.assertIn(
            "python3 scripts/verify-release-assets.py",
            release_workflow,
        )
        self.assertIn(
            "--verify-existing dist/kettle-update-manifest.json",
            release_workflow,
        )
        self.assertGreaterEqual(release_workflow.count("cmp -s"), 4)
        # pretest, package, finalize, publish and promote each check out once.
        self.assertEqual(
            release_workflow.count("persist-credentials: false"),
            5,
        )
        finalize = release_workflow.split("\n  finalize:\n", 1)[1].split(
            "\n  publish:\n", 1
        )[0]
        publish = release_workflow.split("\n  publish:\n", 1)[1]
        self.assertIn("environment: release-signing", finalize)
        self.assertIn("contents: read", finalize)
        self.assertNotIn("contents: write", finalize)
        self.assertNotIn("GH_TOKEN:", finalize)
        self.assertIn("contents: write", publish)
        self.assertIn("GH_TOKEN:", publish)
        self.assertNotIn("KETTLE_UPDATE_SIGNING_KEY_PEM", publish)
        promote = release_workflow.split("\n  promote:\n", 1)[1].split(
            "\n  upgrade:\n", 1
        )[0]
        # One promotion at a time across tags, never cancelled midway, and
        # only to a release newer than the current latest.
        self.assertIn("group: release-promote", promote)
        self.assertIn("cancel-in-progress: false", promote)
        self.assertIn("needs: [publish]", promote)
        self.assertIn("contents: write", promote)
        self.assertIn('--require "$tag"', promote)
        self.assertIn('--above "$current"', promote)
        self.assertNotIn("KETTLE_UPDATE_SIGNING_KEY_PEM", promote)
        upgrade = release_workflow.split("\n  upgrade:\n", 1)[1]
        # The upgrade checks expect latest to be this tag already.
        self.assertIn("needs: [publish, promote]", upgrade)
        package = release_workflow.split("\n  package:\n", 1)[1].split(
            "\n  finalize:\n", 1
        )[0]
        linux_package = workflow_step(package, "Package (Linux)")
        self.assertNotIn("tar -C dist -czf", linux_package)
        self.assertEqual(linux_package.count("scripts/package-manifest.py pack"), 1)
        self.assertEqual(linux_package.count("scripts/package-manifest.py extract"), 1)
        self.assertLess(
            linux_package.index("scripts/package-manifest.py pack"),
            linux_package.index("scripts/package-manifest.py extract"),
        )
        self.assertIn("environment: ${{ matrix.environment }}", package)
        self.assertEqual(package.count("environment: release-build"), 3)
        self.assertEqual(package.count("environment: macos-signing"), 1)
        self.assertIn("printf '%s' \"$APPLE_CERT_P12\" | base64 -D", package)
        self.assertIn('-k "$KEYCHAIN_PASSWORD" "$KEYCHAIN"', package)
        self.assertNotIn("APPLE_SIGNING_IDENTITY", package)
        self.assertIn("scripts/select-macos-signing-identity.py", package)
        self.assertIn(
            "scripts/configure-macos-signing-keychain.swift add", package
        )
        self.assertIn(
            "scripts/configure-macos-signing-keychain.swift remove", package
        )
        self.assertIn('--sign "$SIGNING_IDENTITY"', package)
        self.assertIn('SIGNED_TEAM=$(\n', package)
        self.assertIn('!= \"$APPLE_TEAM_ID\"', package)
        final_macos_archive = (
            "ditto -c -k --keepParent dist/kettle.app "
            "${{ matrix.artifact }}"
        )
        self.assertIn(final_macos_archive, package)
        self.assertNotIn("zip -r", package)
        self.assertLess(
            package.index('xcrun stapler staple "$APP"'),
            package.index(final_macos_archive),
        )
        self.assertNotIn("runs-on: ubuntu-latest", release_workflow)
        self.assertNotIn("runs-on: macos-latest", release_workflow)
        self.assertNotIn("runs-on: windows-latest", release_workflow)
        self.assertNotIn("toolchain: stable", release_workflow)
        for cargo_line in re.findall(
            r"^\s*cargo (?:build|test)\b.*$",
            release_workflow,
            flags=re.MULTILINE,
        ):
            self.assertIn("--locked", cargo_line)

    @unittest.skipUnless(shutil.which("sha256sum"), "Linux release checksums")
    def test_release_requires_exact_platform_sidecars(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        step = workflow_step(workflow, "Verify complete platform artifact set")
        check = step.split("run: |\n", 1)[1]
        with tempfile.TemporaryDirectory() as raw:
            dist = Path(raw) / "dist"
            dist.mkdir()
            assets = self.assets(dist, windows=True)
            for _, path in assets:
                digest = hashlib.sha256(path.read_bytes()).hexdigest()
                (dist / (path.name + ".sha256")).write_bytes(f"{digest}  {path.name}\n".encode())

            def verify():
                return subprocess.run(["bash", "-c", check], cwd=raw, capture_output=True)

            result = verify()
            self.assertEqual(result.returncode, 0, result.stderr)
            sidecar = dist / "kettle-windows-x86_64.zip.sha256"
            record = sidecar.read_bytes()
            for malformed in (record[:-1] + b"\r\n", record * 2, b"0" * 64 + record[64:]):
                sidecar.write_bytes(malformed)
                self.assertNotEqual(verify().returncode, 0)
            sidecar.unlink()
            self.assertNotEqual(verify().returncode, 0)

    def test_windows_package_reaches_every_release_gate(self):
        name = "kettle-windows-x86_64.zip"
        asset = f'--asset "x86_64-pc-windows-msvc=dist/{name}"'
        workflows = ROOT / ".github/workflows"
        release = (workflows / "release.yml").read_text(encoding="utf-8")
        self.assertIn(f"artifact: {name}", release)
        for workflow in (release, (workflows / "ci.yml").read_text(encoding="utf-8")):
            self.assertIn("scripts/package-windows.ps1", workflow)
            self.assertIn(
                "powershell.exe -NoProfile -NonInteractive -File scripts/check-windows-installer.ps1",
                workflow,
            )
        self.assertIn(asset, workflow_step(release, "Build deterministic signed update feed"))
        reverify = workflow_step(release, "Reverify the tokenless finalized asset set")
        self.assertIn(asset, reverify)
        self.assertIn(f'"{name}.sha256"', reverify)
        for step in (
            "Stage the exact signed release set for the tokenless boundary",
            "Upload a complete draft, verify it, then publish once",
        ):
            lines = {line.strip() for line in workflow_step(release, step).splitlines()}
            self.assertTrue({f"dist/{name}", f"dist/{name}.sha256"} <= lines, step)

    def test_workflow_step_ends_where_its_own_block_ends(self):
        # The changelog copy lives in the step after the Linux one. Slicing
        # up to a later heading, such as the macOS step's, would absorb that
        # step, so the copy must not be found in the Linux slice.
        linux = workflow_step(SPLIT_TRAP_WORKFLOW, "Package (Linux)")

        self.assertIn("mkdir -p dist/kettle/packaging/linux", linux)
        self.assertNotIn("cp -R docs/changelog dist/kettle/docs/", linux)
        self.assertNotIn("Stage extra documentation", linux)
        self.assertNotIn("Package (macOS .app bundle)", linux)

    def test_workflow_step_keeps_the_whole_step_it_was_asked_for(self):
        macos = workflow_step(SPLIT_TRAP_WORKFLOW, "Package (macOS .app bundle)")

        self.assertIn('mkdir -p "$APP/Contents/Resources/docs"', macos)
        self.assertIn(
            'cp -R docs/changelog "$APP/Contents/Resources/docs/"', macos
        )
        self.assertNotIn("Sign and notarize (macOS)", macos)

    def test_workflow_step_refuses_a_name_it_cannot_place_exactly_once(self):
        # Slicing on a missing name returns the rest of the file instead
        # of failing, which is the silent half of the same defect.
        with self.assertRaises(LookupError):
            workflow_step(SPLIT_TRAP_WORKFLOW, "Package (Windows)")
        with self.assertRaises(LookupError):
            workflow_step(
                SPLIT_TRAP_WORKFLOW + SPLIT_TRAP_WORKFLOW, "Package (Linux)"
            )

    def test_release_packages_complete_changelog_history(self):
        release_workflow = (
            ROOT / ".github" / "workflows" / "release.yml"
        ).read_text(encoding="utf-8")
        linux_package = workflow_step(release_workflow, "Package (Linux)")
        macos_package = workflow_step(
            release_workflow, "Package (macOS .app bundle)"
        )

        self.assertIn("mkdir -p dist/kettle/docs", linux_package)
        self.assertIn("cp -R docs/changelog dist/kettle/docs/", linux_package)
        self.assertIn(
            'mkdir -p "$APP/Contents/Resources/docs"', macos_package
        )
        self.assertIn(
            'cp -R docs/changelog "$APP/Contents/Resources/docs/"',
            macos_package,
        )
        # Each step carries its own copy; neither assertion above may be
        # satisfied by the other step's text.
        self.assertNotIn("$APP/Contents/Resources", linux_package)
        self.assertNotIn("dist/kettle/docs", macos_package)

    def test_macos_signing_selector_requires_one_distribution_identity(self):
        selector = ROOT / "scripts" / "select-macos-signing-identity.py"
        first = "A" * 40
        second = "b" * 40

        def select(output: str):
            return subprocess.run(
                [sys.executable, str(selector)],
                input=output,
                text=True,
                capture_output=True,
                check=False,
            )

        selected = select(
            f'  1) {first} "Apple Development: Test (TEAMID)"\n'
            f'  2) {second} "Developer ID Application: Test (TEAMID)"\n'
            "     2 valid identities found\n"
        )
        self.assertEqual(selected.returncode, 0, selected.stderr)
        self.assertEqual(selected.stdout, f"{second}\n")

        missing = select(f'1) {first} "Apple Development: Test (TEAMID)"\n')
        self.assertNotEqual(missing.returncode, 0)
        self.assertIn("found 0", missing.stderr)

        ambiguous = select(
            f'1) {first} "Developer ID Application: First (TEAMID)"\n'
            f'2) {second} "Developer ID Application: Second (TEAMID)"\n'
        )
        self.assertNotEqual(ambiguous.returncode, 0)
        self.assertIn("found 2", ambiguous.stderr)

    def test_macos_signing_keychain_search_list_is_reversible(self):
        if sys.platform != "darwin":
            self.skipTest("the search-list helper uses macOS Security.framework")

        helper = ROOT / "scripts" / "configure-macos-signing-keychain.swift"
        with tempfile.TemporaryDirectory() as directory:
            original = subprocess.run(
                [
                    "xcrun",
                    "swift",
                    "-suppress-warnings",
                    str(helper),
                    "list-json",
                ],
                check=True,
                capture_output=True,
                text=True,
            ).stdout
            command = [
                "xcrun",
                "swift",
                "-suppress-warnings",
                str(helper),
                "self-test",
                directory,
            ]
            subprocess.run(
                command,
                check=True,
                capture_output=True,
                text=True,
            )
            after = subprocess.run(
                [
                    "xcrun",
                    "swift",
                    "-suppress-warnings",
                    str(helper),
                    "list-json",
                ],
                check=True,
                capture_output=True,
                text=True,
            ).stdout
            self.assertEqual(after, original)

    def test_online_installer_shares_the_signed_channel_bounds(self):
        installer = (ROOT / "scripts" / "install-online.sh").read_text(
            encoding="utf-8"
        )
        constants = dict(
            re.findall(
                r"^((?:MAX|CURL)_[A-Z_]+)=([0-9]+)$",
                installer,
                flags=re.MULTILINE,
            )
        )
        self.assertEqual(
            int(constants["MAX_ARCHIVE_BYTES"]),
            MODULE.MAX_ARTIFACT_BYTES,
        )
        self.assertEqual(int(constants["MAX_MANIFEST_BYTES"]), 128 * 1024)
        self.assertEqual(int(constants["MAX_SIGNATURE_BYTES"]), 1024)
        self.assertEqual(int(constants["MAX_ARCHIVE_ENTRIES"]), 128)
        self.assertEqual(int(constants["MAX_UNPACKED_BYTES"]), 512 * 1024 * 1024)
        self.assertEqual(int(constants["MAX_LATEST_HEADERS_BYTES"]), 128 * 1024)
        self.assertEqual(int(constants["CURL_CONNECT_TIMEOUT_SECONDS"]), 15)
        self.assertEqual(int(constants["CURL_TOTAL_TIMEOUT_SECONDS"]), 600)
        self.assertIn("ulimit -f", installer)
        self.assertIn("--proto-redir =https", installer)
        self.assertIn("--max-redirs ${CURL_MAX_REDIRECTS}", installer)
        self.assertIn("LC_ALL=C", installer)
        self.assertIn("PACKAGE_MANIFEST_REQUIRED=", installer)
        self.assertIn("Install OpenSSL 3.0 or newer", installer)
        self.assertNotIn("OpenSSL 1.1.1", installer)
        self.assertIn(
            "Refusing to downgrade to the weaker same-origin checksum. Aborting.",
            installer,
        )
        self.assertIn(
            "authenticated archive failed the bounded structural preflight.",
            installer,
        )


if __name__ == "__main__":
    unittest.main()
