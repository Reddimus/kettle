#!/usr/bin/env python3
"""Check the vendored clipboard patches.

The URI-list parser tests need no display. The live X11 tests run under
`xvfb-run` when both it and xclip are installed.
"""

import os
import platform
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parent.parent


def run(*args, timeout=600):
    subprocess.run(["cargo", *args], cwd=ROOT, check=True, timeout=timeout)


def main():
    run("fmt", "--manifest-path", "vendor/Cargo.toml", "-p", "arboard", "--check", timeout=60)
    common = [
        "--locked", "--manifest-path", "vendor/Cargo.toml",
        "--target-dir", "target/vendor-check", "-p", "arboard",
    ]
    run("test", *common, "--lib", "--", "platform::", "file_uri_list::tests::")
    # The X11 tests take the clipboard, so they run only on a private X
    # server; on a desktop the run above skips it.
    if platform.system() != "Linux":
        print("SKIP: live X11 clipboard tests require Linux")
    elif shutil.which("xvfb-run") and shutil.which("xclip"):
        x11 = ["xvfb-run", "-a", "env", "-u", "WAYLAND_DISPLAY", "-u", "WAYLAND_SOCKET",
               "KETTLE_X11_CLIPBOARD_TEST=1", "cargo", "test"]
        subprocess.run(
            [*x11, *common,
             "--lib", "platform::linux::x11::incr_tests", "--", "--nocapture"],
            cwd=ROOT, check=True, timeout=600,
        )
        name = "default_paste_times_out_on_unterminated_x11_media"
        # Match the stable workspace build so this replay reuses its test binary.
        profile = ["--config", ".github/ci-build.toml"] if os.getenv("GITHUB_ACTIONS") == "true" else []
        result = subprocess.run(
            [*x11, "--locked", "--workspace", *profile, "--test", "clipboard_transfer", name,
             "--", "--exact", "--nocapture", "--color", "never"],
            cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=600,
        )
        print(result.stdout, end="")
        result.check_returncode()
        if f"test {name} ... ok" not in result.stdout.splitlines() or "SKIP:" in result.stdout:
            raise SystemExit(f"missing live X11 test: {name}")
    else:
        print("SKIP: the X11 INCR test needs xvfb-run and xclip")
    run("clippy", *common, "--all-targets", "--", "-D", "warnings")


if __name__ == "__main__":
    main()
