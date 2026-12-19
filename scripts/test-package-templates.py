#!/usr/bin/env python3
"""Hermetic tests for release package-template rendering."""

from __future__ import annotations

import hashlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).with_name("render-package-templates.py")
ROOT = SCRIPT.parent.parent


class PackageTemplateTests(unittest.TestCase):
    def assert_asset_notices(self, path: Path) -> None:
        notice = path.read_bytes()
        for relative in ("assets/themes/LICENSE", "assets/fonts/fira-sans/OFL.txt"):
            original = (ROOT / relative).read_bytes()
            # The combined NOTICE uses LF and omits upstream trailing spaces.
            license_text = b"\n".join(line.rstrip() for line in original.splitlines()) + b"\n"
            self.assertTrue(license_text in notice, f"missing {relative} in {path}")

        self.assertIn(b'with Reserved Font Name "Fira".', notice)
        self.assertIn(b"Copyright (c) 2014, Ryan L McIntyre (https://ryanlmcintyre.com).", notice)
        # Nerd Fonts v3.4.0 patched-fonts/JetBrainsMono/Ligatures/{Regular,Bold,
        # Italic,BoldItalic}/OFL.txt share this digest after whitespace normalization.
        jetbrains_start = b"JetBrains Mono Nerd Font (OFL-1.1)\n\n"
        jetbrains_end = b"\nFira Sans (OFL-1.1)\n"
        self.assertIn(jetbrains_start, notice)
        jetbrains = notice.split(jetbrains_start, 1)[1].split(jetbrains_end, 1)[0]
        self.assertEqual(
            hashlib.sha256(jetbrains).hexdigest(),
            "60d55f23c6ce05a81099a762cb67ca2c9b6ea251c7912720998b4c89ebfd4faa",
            f"JetBrains Mono Nerd Font license differs from upstream in {path}",
        )

    def stage_release_documents(
        self, root: Path, job: str, destination: str, end: str, setup: str = ""
    ) -> Path:
        workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        package = workflow.split(f"- name: Package ({job})", 1)[1]
        copy = "cp LICENSE NOTICE README.md CHANGELOG.md "
        docs, _ = package.split(copy, 1)[1].split(end, 1)
        staged = root / destination
        staged.mkdir(parents=True, exist_ok=True)
        for name in ("LICENSE", "NOTICE", "README.md", "CHANGELOG.md"):
            shutil.copy2(ROOT / name, root / name)
        shutil.copytree(ROOT / "docs/changelog", root / "docs/changelog")
        shutil.copytree(ROOT / "docs/licenses", root / "docs/licenses")
        result = subprocess.run(
            ["bash", "-eu", "-c", setup + copy + docs], cwd=root,
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((staged / "LICENSE").read_bytes(), (ROOT / "LICENSE").read_bytes())
        self.assert_installed_licenses(ROOT, staged)
        self.assert_asset_notices(staged / "NOTICE")
        return staged

    def test_linux_archive_notice_carries_licenses_for_existing_updaters(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            (root / "dist/kettle/docs").mkdir(parents=True)
            staged = self.stage_release_documents(
                root, "Linux", "dist/kettle", "# Desktop integration assets",
            )
            expected = (ROOT / "docs/licenses/tokyonight.nvim/LICENSE").read_bytes()
            self.assertTrue((staged / "NOTICE").read_bytes().endswith(expected))

    def test_macos_bundle_notice_carries_asset_licenses(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            self.stage_release_documents(
                Path(raw), "macOS .app bundle", "dist/kettle.app/Contents/Resources",
                "# Shell-integration snippets", "APP=dist/kettle.app\n",
            )

    def test_nix_installs_license_bytes_on_both_platforms(self) -> None:
        install = shutil.which("ginstall") or shutil.which("install")
        if not install or sys.platform == "win32" or (sys.platform == "darwin" and not shutil.which("ginstall")):
            self.skipTest("GNU install is required to execute the Nix install hook")
        flake = (ROOT / "flake.nix").read_text(encoding="utf-8")
        hook = flake.split("postInstall = ", 1)[1]
        # Only the unconditional part runs on Darwin as well as Linux.
        common = hook.split("''", 2)[1] if hook.startswith("''") else ""
        with tempfile.TemporaryDirectory() as raw:
            prefix = Path(raw) / "out"
            result = subprocess.run(
                ["bash", "-e", "-c", 'out=$1; install_tool=$2\n'
                 'install() { command "$install_tool" "$@"; }\n' + common,
                 "bash", str(prefix), install],
                cwd=ROOT, capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            expected = [Path("LICENSE"), Path("NOTICE")] + [
                path.relative_to(ROOT)
                for path in sorted((ROOT / "docs/licenses").rglob("*"))
                if path.is_file()
            ]
            for relative in expected:
                installed = prefix / "share/doc/kettle" / relative
                self.assertTrue(installed.is_file(), f"missing installed {relative}")
                self.assertEqual(installed.read_bytes(), (ROOT / relative).read_bytes())
                self.assertEqual(installed.stat().st_mode & 0o777, 0o644)
            self.assert_asset_notices(prefix / "share/doc/kettle/NOTICE")

    def test_update_manual_describes_supported_layouts(self) -> None:
        manual = (ROOT / "packaging/linux/kettle.1").read_text(encoding="utf-8")
        update = manual.rsplit(".B kettle update", 1)[1].split(".SH KEY BINDINGS", 1)[0]
        update = " ".join(update.split())
        self.assertIn("official installer-owned Linux x86_64/aarch64 layouts", update)
        self.assertIn("eligible official macOS kettle.app bundles", update)
        self.assertIn("Homebrew-managed copies must update through Homebrew", update)

    def test_manual_lists_every_kettle_exec_exit_code(self) -> None:
        manual = (ROOT / "packaging/linux/kettle.1").read_text(encoding="utf-8")
        exec_entry = manual.split(".B kettle exec ", 1)[1].split("Options:", 1)[0]
        source = (ROOT / "crates/kettle/src/exec.rs").read_text(encoding="utf-8")
        exit_codes = re.findall(r"^pub const (EXIT_\w+): i32 = (\d+);$", source, re.MULTILINE)
        self.assertTrue(exit_codes)
        for name, code in exit_codes:
            self.assertRegex(exec_entry, rf"\b{code}\b", name)

    def seed_package(self, root: Path) -> Path:
        source = root / "source" / "kettle"
        source.mkdir(parents=True)
        for name in ("kettle", "kettle-media-worker", "README.md", "CHANGELOG.md"):
            (source / name).write_text(name, encoding="utf-8")
        for name in ("LICENSE", "NOTICE"):
            shutil.copy2(ROOT / name, source / name)
        (source / "packaging/linux").mkdir(parents=True)
        for name in ("kettle.desktop", "kettle.svg", "kettle-256.png", "kettle.1"):
            (source / "packaging/linux" / name).write_text(name, encoding="utf-8")
        (source / "docs/changelog").mkdir(parents=True)
        (source / "docs/changelog/1.0.md").write_text("history", encoding="utf-8")
        shutil.copytree(ROOT / "docs/licenses", source / "docs/licenses")
        snippets = source / "shell-integration"
        snippets.mkdir()
        for name in ("kettle.bash", "kettle.zsh", "kettle.fish", "kettle.ps1",
                     "kettle-media-worker.bin", "kettle-media-worker.json"):
            (snippets / name).write_text(name, encoding="utf-8")
        return source

    def assert_installed_licenses(self, source: Path, docs: Path) -> None:
        for original in sorted((source / "docs/licenses").rglob("*")):
            if original.is_file():
                relative = original.relative_to(source)
                installed = docs / relative
                self.assertTrue(installed.is_file(), f"missing installed {relative}")
                self.assertEqual(installed.read_bytes(), original.read_bytes(), str(relative))

    def test_arch_preserves_renderer_licenses(self) -> None:
        install = shutil.which("ginstall") or shutil.which("install")
        if not install or sys.platform == "win32" or (sys.platform == "darwin" and not shutil.which("ginstall")):
            self.skipTest("GNU install is required to execute the Arch package function")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = self.seed_package(root)
            result = subprocess.run(
                ["bash", "-e", "-c", 'srcdir=$2; pkgdir=$3; install_tool=$4\n'
                 'install() { command "$install_tool" "$@"; }\nsource "$1"\npackage',
                 "bash", str(ROOT / "packaging/arch/PKGBUILD.in"),
                 str(source.parent), str(root / "package"), install],
                check=False, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            docs = root / "package/usr/share/doc/kettle"
            self.assert_installed_licenses(source, docs)
            self.assertEqual((docs / "NOTICE").read_bytes(), (source / "NOTICE").read_bytes())
            installed_license = root / "package/usr/share/licenses/kettle-bin/LICENSE"
            self.assertEqual(installed_license.read_bytes(), (source / "LICENSE").read_bytes())
            snippets = docs / "shell-integration"
            self.assertEqual(
                {path.name for path in snippets.iterdir()},
                {"kettle.bash", "kettle.zsh", "kettle.fish", "kettle.ps1"},
            )

    @unittest.skipUnless(shutil.which("ruby"), "Ruby is required to execute the Homebrew install method")
    def test_homebrew_preserves_licenses_without_copying_the_linux_capsule(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = self.seed_package(root)
            result = subprocess.run(
                ["ruby", "-e", '''
require "pathname"
require "fileutils"
module OS
  def self.mac?
    false
  end
end
class Pathname
  def install(*sources)
    mkpath
    sources.each do |source|
      if source.is_a?(Hash)
        source.each { |from, to| FileUtils.cp_r(from, self/to) }
      else
        FileUtils.cp_r(source, self)
      end
    end
  end
end
class Formula
  def self.method_missing(*)
    nil
  end
  def self.test
  end
  def prefix
    Pathname.new(ARGV[1])
  end
  def bin
    prefix/"bin"
  end
  def man1
    prefix/"share/man/man1"
  end
  def resource(*)
    self
  end
  def stage
    yield
  end
end
load ARGV[0]
Kettle.new.install
''', str(ROOT / "packaging/homebrew/kettle.rb.in"), str(root / "prefix")],
                cwd=source, check=False, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            docs = root / "prefix/share/doc/kettle"
            self.assert_installed_licenses(source, docs)
            for name in ("LICENSE", "NOTICE"):
                self.assertEqual((docs / name).read_bytes(), (source / name).read_bytes())
            self.assertEqual(
                {path.name for path in (docs / "shell-integration").iterdir()},
                {"kettle.bash", "kettle.zsh", "kettle.fish", "kettle.ps1"},
            )
            self.assertFalse(list(docs.rglob("kettle-media-worker.*")))

    def run_renderer(
        self, root: Path, version: str = "9.8.7"
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--version",
                version,
                "--release-manifest",
                str(root / "manifest.json"),
                "--macos-archive",
                str(root / "mac.zip"),
                "--linux-aarch64-archive",
                str(root / "linux-aarch64.tar.gz"),
                "--linux-x86-64-archive",
                str(root / "linux.tar.gz"),
                "--output-dir",
                str(root / "out"),
            ],
            check=False,
            capture_output=True,
            text=True,
        )

    def test_renders_exact_archive_hashes_deterministically(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest = b'{"schema_version":1}\n'
            macos = b"macos release archive\n"
            linux_aarch64 = b"linux aarch64 release archive\n"
            linux = b"linux release archive\n"
            (root / "manifest.json").write_bytes(manifest)
            (root / "mac.zip").write_bytes(macos)
            (root / "linux-aarch64.tar.gz").write_bytes(linux_aarch64)
            (root / "linux.tar.gz").write_bytes(linux)

            first = self.run_renderer(root)
            self.assertEqual(first.returncode, 0, first.stderr)
            formula = (root / "out" / "kettle.rb").read_text(encoding="utf-8")
            pkgbuild = (root / "out" / "PKGBUILD").read_text(encoding="utf-8")
            first_bytes = (formula.encode(), pkgbuild.encode())

            self.assertIn(
                '  url "https://github.com/Reddimus/kettle/releases/download/'
                'v9.8.7/kettle-update-manifest.json",\n'
                "      using: :nounzip\n"
                f'  sha256 "{hashlib.sha256(manifest).hexdigest()}"',
                formula,
            )
            self.assertIn(
                '      url "https://github.com/Reddimus/kettle/releases/download/'
                'v9.8.7/kettle-macos-universal.zip"\n'
                f'      sha256 "{hashlib.sha256(macos).hexdigest()}"',
                formula,
            )
            self.assertIn(
                '        url "https://github.com/Reddimus/kettle/releases/download/'
                'v9.8.7/kettle-linux-aarch64.tar.gz"\n'
                f'        sha256 "{hashlib.sha256(linux_aarch64).hexdigest()}"',
                formula,
            )
            self.assertIn(
                '        url "https://github.com/Reddimus/kettle/releases/download/'
                'v9.8.7/kettle-linux-x86_64.tar.gz"\n'
                f'        sha256 "{hashlib.sha256(linux).hexdigest()}"',
                formula,
            )
            self.assertIn("pkgver=9.8.7", pkgbuild)
            depends = pkgbuild.split("depends=(", 1)[1].split(")", 1)[0]
            self.assertIn("'wayland'", depends, "Arch provides libwayland-client in wayland")
            self.assertNotIn("'libwayland-client'", depends)
            self.assertIn(hashlib.sha256(linux).hexdigest(), pkgbuild)
            self.assertNotIn("@VERSION@", formula + pkgbuild)
            self.assertIn(
                '    share_dir = prefix/"share"\n'
                '    resource("binary").stage do\n'
                "      if OS.mac?",
                formula,
            )
            self.assertNotIn('\n      share = prefix/"share"\n', formula)
            self.assertIn(
                '(share_dir/"doc/kettle").install "#{doc_dir}/#{f}"',
                formula,
            )
            self.assertIn(
                '(share_dir/"doc/kettle/docs").install "#{doc_dir}/docs/changelog"',
                formula,
            )
            self.assertIn(
                'install -m644 docs/changelog/*.md',
                pkgbuild,
            )
            self.assertIn('bin.install "kettle", "kettle-media-worker"', formula)
            self.assertIn('install -Dm755 kettle-media-worker "${pkgdir}/usr/bin/kettle-media-worker"', pkgbuild)

            second = self.run_renderer(root)
            self.assertEqual(second.returncode, 0, second.stderr)
            self.assertEqual(first_bytes[0], (root / "out" / "kettle.rb").read_bytes())
            self.assertEqual(first_bytes[1], (root / "out" / "PKGBUILD").read_bytes())

    def test_rejects_non_stable_version(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "manifest.json").write_bytes(b"{}\n")
            (root / "mac.zip").write_bytes(b"mac")
            (root / "linux-aarch64.tar.gz").write_bytes(b"linux-aarch64")
            (root / "linux.tar.gz").write_bytes(b"linux")
            result = self.run_renderer(root, "9.8.7-rc.1")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("invalid stable version", result.stderr)

    def test_remote_query_failure_is_not_missing_tag(self) -> None:
        source = (ROOT / "scripts/check-package-templates.sh").read_text(encoding="utf-8")
        marker = 'tag="v${version}"\nremote="https://github.com/${repo}.git"\n'
        start = source.index(marker)
        end = source.index('if [ "$MODE" = "auto" ]; then')
        snippet = source[start + len(marker) : end]
        for mode in ("auto", "require-release"):
            for status in (2, 128):
                with self.subTest(mode=mode, status=status):
                    command = (
                        f"MODE={mode}\nrepo=Reddimus/kettle\nversion=1.0.0\n"
                        'fail() { echo "$*" >&2; exit 1; }\n'
                        f'git() {{ echo remote-diagnostic >&2; return {status}; }}\n'
                        + snippet
                    )
                    result = subprocess.run(
                        ["bash", "-ec", command],
                        capture_output=True, text=True, check=False,
                    )
                    expected = 0 if (mode == "auto" and status == 2) else 1
                    self.assertEqual(result.returncode, expected, result.stderr)
                    if status == 128:
                        self.assertIn("remote-diagnostic", result.stderr)
                        self.assertIn("git exit 128", result.stderr)
                    elif mode == "require-release":
                        self.assertIn("does not exist", result.stderr)


if __name__ == "__main__":
    unittest.main()
