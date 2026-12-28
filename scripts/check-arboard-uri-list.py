#!/usr/bin/env python3
"""Check the vendored clipboard patches.

The URI-list parser tests need no display. The live X11 tests run under
`xvfb-run` with xclip. Linux CI requires both tools.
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
    # An inherited opt-in must never send the live tests to a desktop clipboard.
    incr = "platform::linux::x11::incr_tests"
    run("test", *common, "--lib", "--", "platform::", "file_uri_list::tests::", "--skip", incr)
    actions = os.getenv("GITHUB_ACTIONS") == "true"
    if platform.system() != "Linux":
        print("SKIP: live X11 clipboard tests require Linux")
    elif shutil.which("xvfb-run") and shutil.which("xclip"):
        x11 = ["xvfb-run", "-a", "-s", "-screen 0 1280x1024x24 -noreset",
               "env", "-u", "WAYLAND_DISPLAY", "-u", "WAYLAND_SOCKET",
               "KETTLE_X11_CLIPBOARD_TEST=1", "cargo", "test"]
        # Match the stable workspace build so the paste test reuses its binary.
        profile = ["--config", ".github/ci-build.toml"] if actions else []
        paste = "default_paste_times_out_on_unterminated_x11_media"
        for args, names in [
            ([*common, "--lib", incr, "--"], [
                f"{incr}::an_incr_owner_that_sends_another_type_is_drained",
                f"{incr}::an_x11_file_copy_reads_localhost_as_an_absolute_path",
            ]),
            (["--locked", "--workspace", *profile, "--test", "clipboard_transfer",
              paste, "--", "--exact"], [paste]),
        ]:
            result = subprocess.run(
                [*x11, *args, "--show-output", "--color", "never"],
                cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=600,
            )
            print(result.stdout, end="")
            result.check_returncode()
            for name in names:
                if f"test {name} ... ok" not in result.stdout.splitlines() or "SKIP:" in result.stdout:
                    raise SystemExit(f"missing live X11 test: {name}")
    elif actions:
        raise SystemExit("live X11 clipboard tests require xvfb-run and xclip")
    else:
        print("SKIP: live X11 clipboard tests need xvfb-run and xclip")
    run("clippy", *common, "--all-targets", "--", "-D", "warnings")


if __name__ == "__main__":
    main()
