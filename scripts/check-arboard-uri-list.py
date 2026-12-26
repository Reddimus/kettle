#!/usr/bin/env python3
"""Check the vendored clipboard patches.

The URI-list parser tests need no display. The live X11 tests run under
`xvfb-run` when both it and xclip are installed.
"""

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
    if platform.system() != "Linux":
        print("SKIP: live X11 clipboard tests require Linux")
        if platform.system() == "Darwin":
            run("test", *common, "--lib", "file_uri_list::tests::")
            run("test", *common, "--lib", "platform::osx::tests::")
        elif platform.system() == "Windows":
            run("test", *common, "--lib", "platform::windows::image_data::")
        run("clippy", *common, "--all-targets", "--", "-D", "warnings")
        return
    run("test", *common, "--lib", "platform::linux::")
    run("test", *common, "--lib", "file_uri_list::tests::")
    # The X11 tests take the clipboard, so they run only on a private X
    # server; on a desktop the run above skips it.
    if shutil.which("xvfb-run") and shutil.which("xclip"):
        subprocess.run(
            ["xvfb-run", "-a", "env", "KETTLE_X11_CLIPBOARD_TEST=1", "cargo", "test", *common,
             "--lib", "platform::linux::x11::incr_tests", "--", "--nocapture"],
            cwd=ROOT, check=True, timeout=600,
        )
        subprocess.run(
            ["xvfb-run", "-a", "env", "KETTLE_X11_CLIPBOARD_TEST=1", "cargo", "test",
             "--locked", "-p", "kettle-ui", "--test", "clipboard_transfer",
             "default_paste_x11_owner_cannot_renew_media_incr_forever", "--", "--nocapture"],
            cwd=ROOT, check=True, timeout=600,
        )
    else:
        print("SKIP: the X11 INCR test needs xvfb-run and xclip")
    run("clippy", *common, "--all-targets", "--", "-D", "warnings")


if __name__ == "__main__":
    main()
