#!/usr/bin/env python3
"""Check benchmark build selection with fake executables and a recording Cargo."""

import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


HERE = Path(__file__).resolve().parent
STANDING_SPEC = importlib.util.spec_from_file_location("macos_standing", HERE / "macos-standing.py")
standing = importlib.util.module_from_spec(STANDING_SPEC)
STANDING_SPEC.loader.exec_module(standing)

CARGO_SHIM = """#!/usr/bin/env python3
import json
import os
from pathlib import Path
import shutil
import sys
import tomllib

args = sys.argv[1:]
with Path("cargo.log").open("a") as log:
    print(json.dumps(args), file=log)
package = args[args.index("-p") + 1]
profile = args[args.index("--profile") + 1] if "--profile" in args else "release"
build = tomllib.loads(Path(".cargo/config.toml").read_text())["build"]
output = Path(os.environ.get("CARGO_TARGET_DIR", build["target-dir"]))
target = os.environ.get("CARGO_BUILD_TARGET", build["target"])
binary = output / target / profile / package
binary.parent.mkdir(parents=True, exist_ok=True)
shutil.copy2("fresh", binary)
print(json.dumps({"reason": "compiler-artifact", "target": {"name": "kettle-console", "kind": ["bin"]},
                  "executable": str(Path("target/release/kettle").resolve())}))
mode = os.environ.get("FIXTURE_CARGO_MODE")
if mode != "missing":
    print(json.dumps({"reason": "compiler-artifact", "target": {"name": package, "kind": ["bin"]},
                      "executable": str(binary.resolve()), "fresh": True}))
if mode == "ambiguous":
    print(json.dumps({"reason": "compiler-artifact", "target": {"name": package, "kind": ["bin"]},
                      "executable": str(Path("target/release/kettle").resolve())}))
sys.exit(42 if mode == "failed" else 0)
"""


class BuildSelection(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="kettle-perf-build-")
        self.addCleanup(directory.cleanup)
        self.repo = Path(directory.name).resolve()
        self.perf = self.repo / "scripts" / "perf"
        self.perf.mkdir(parents=True)
        for name in ("linux-compare.sh", "macos-compare.sh", "cargo_artifact.py"):
            if (HERE / name).exists():
                shutil.copy2(HERE / name, self.perf / name)
        self.tools = self.repo / "bin"
        self.tools.mkdir()
        self.executable(self.tools / "cargo", CARGO_SHIM)
        self.executable(self.tools / "uname", "#!/bin/sh\nprintf 'Darwin\\n'\n")
        for name in ("hyperfine", "terminator", "ghostty", "osascript", "time"):
            self.executable(self.tools / name, "#!/bin/sh\nexit 99\n")
        self.stale = self.repo / "target" / "release" / "kettle"
        self.stale.parent.mkdir(parents=True)
        for path, name in ((self.stale, "stale"), (self.repo / "fresh", "fresh")):
            self.executable(path, f"""#!/bin/sh
printf '%s %s\\n' {name} "$0" >> "$FIXTURE_LAUNCH_LOG"
if [ -n "${{COMPLETION_MARKER:-}}" ]; then
  printf '73\\n' > "$COMPLETION_MARKER"
fi
exit 73
""")
        config = self.repo / ".cargo"
        config.mkdir()
        (config / "config.toml").write_text('[build]\ntarget-dir = "config target"\ntarget = "config-triple"\n')
        self.env = {
            key: value for key, value in os.environ.items()
            if not key.startswith("CARGO_") and key not in {"KETTLE_BIN", "ALACRITTY_BIN", "BASH_ENV"}
        }
        self.env.update(
            PATH=f"{self.tools}{os.pathsep}{os.environ['PATH']}",
            TIME_BIN=str(self.tools / "time"),
            FIXTURE_LAUNCH_LOG=str(self.repo / "launch.log"),
        )
        self.env_target = self.repo / "environment target"
        self.config_target = self.repo / "config target"

    @staticmethod
    def executable(path, script):
        path.write_text(script, encoding="utf-8")
        path.chmod(0o755)

    def log(self, name):
        path = self.repo / f"{name}.log"
        return path.read_text().splitlines() if path.exists() else []

    def clear_logs(self):
        for name in ("cargo", "launch"):
            (self.repo / f"{name}.log").unlink(missing_ok=True)

    def compare(self, platform, *args, **env):
        return subprocess.run(
            ["/bin/bash", str(self.perf / f"{platform}-compare.sh"), *args],
            cwd=self.repo, env=self.env | env, check=False, capture_output=True, text=True, timeout=15,
        )

    def assert_build(self, *profile, package="kettle"):
        self.assertEqual([json.loads(line) for line in self.log("cargo")], [
            ["build", "--locked", *profile, "-p", package, "--bin", package,
             "--message-format=json-render-diagnostics"],
        ])

    def test_comparators_select_the_artifact_under_cargo_overrides(self):
        for platform in ("linux", "macos"):
            for overrides, root, triple in (
                ({}, self.config_target, "config-triple"),
                ({"CARGO_TARGET_DIR": str(self.env_target), "CARGO_BUILD_TARGET": "env-triple"},
                 self.env_target, "env-triple"),
            ):
                with self.subTest(platform=platform, overrides=overrides):
                    self.clear_logs()
                    result = self.compare(platform, **overrides)
                    binary = root / triple / "release" / "kettle"
                    self.assertEqual(self.log("launch"), [f"fresh {binary}"], result.stderr)
                    self.assert_build("--release")

    def test_comparators_preserve_explicit_and_no_build_paths(self):
        for platform in ("linux", "macos"):
            for args, overrides, expected in (
                (["--no-build"], {}, f"stale {self.stale}"),
                ([], {"KETTLE_BIN": str(self.repo / "fresh")}, f"fresh {self.repo / 'fresh'}"),
                (["--kettle-bin", "fresh"], {"KETTLE_BIN": str(self.stale)},
                 f"fresh {self.repo / 'fresh'}"),
            ):
                with self.subTest(platform=platform, args=args, overrides=overrides):
                    self.clear_logs()
                    result = self.compare(platform, *args, **overrides)
                    self.assertEqual(self.log("launch"), [expected], result.stderr)
                    self.assertEqual(self.log("cargo"), [])

    def test_comparator_never_launches_the_stale_binary_after_an_unusable_build(self):
        for mode in ("missing", "ambiguous", "failed"):
            with self.subTest(mode=mode):
                self.clear_logs()
                result = self.compare("linux", FIXTURE_CARGO_MODE=mode)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.log("launch"), [])
                self.assert_build("--release")

    def standing_run(self, *args):
        class Selected(Exception):
            pass

        argv = ["macos-standing.py", "--workloads", "startup", "--peers", "", *args]
        bundle = self.repo / "target" / "perf-tools" / "macos-standing" / "kettle-local.app"
        with (
            patch.dict(os.environ, self.env, clear=True),
            patch.object(sys, "platform", "darwin"),
            patch.object(sys, "argv", argv),
            patch.object(standing, "REPO", self.repo),
            patch.object(standing, "DEFAULT_KETTLE", self.stale),
            patch.object(standing, "installed_template", return_value=None),
            patch.object(standing, "bundle_kettle", return_value=bundle / "Contents" / "MacOS" / "kettle") as bundler,
            patch.object(standing, "require_bundles", wraps=standing.require_bundles) as checked,
            patch.object(standing, "build_probes", side_effect=Selected),
            self.assertRaises(Selected),
        ):
            standing.main()
        return bundler, checked

    def test_standing_bundles_cargos_executable(self):
        bundler, checked = self.standing_run("--kettle-variant", "trial=tab-bar = off")
        expected = self.config_target / "config-triple" / "release" / "kettle"
        self.assertEqual(bundler.call_args.args[0], expected)
        self.assertEqual(expected.read_bytes(), (self.repo / "fresh").read_bytes())
        selected = str(bundler.return_value)
        self.assertEqual(checked.call_args.args[0], {"kettle": selected, "kettle-trial": selected})
        self.assert_build("--release")

    def test_standing_bare_mode_passes_the_built_path(self):
        bundler, checked = self.standing_run("--allow-bare", "--kettle-b-config", "tab-bar = off")
        expected = str(self.config_target / "config-triple" / "release" / "kettle")
        bundler.assert_not_called()
        self.assertEqual(checked.call_args.args[0], {"kettle-a": expected, "kettle-b": expected})
        self.assert_build("--release")

    def test_standing_preserves_explicit_paths_and_no_build(self):
        explicit = str(self.repo / "fresh")
        for args, expected in (
            (["--kettle", str(self.stale)], {"kettle": str(self.stale)}),
            (["--kettle-bin", explicit], {"kettle": explicit}),
            (["--no-build"], {"kettle": str(self.stale)}),
            (["--kettle-b", explicit], {"kettle-a": str(self.stale), "kettle-b": explicit}),
        ):
            with self.subTest(args=args):
                bundler, checked = self.standing_run("--allow-bare", *args)
                bundler.assert_not_called()
                self.assertEqual(checked.call_args.args[0], expected)
                self.assertEqual(self.log("cargo"), [])

    @unittest.skipUnless(sys.platform == "darwin", "macos-avsync is a macOS just recipe")
    def test_avsync_uses_fresh_terminal_and_worker_with_separate_profiles(self):
        shutil.copy2(HERE.parents[1] / "justfile", self.repo / "justfile")
        stale_worker = self.repo / "target" / "media-worker" / "kettle-media-worker"
        stale_worker.parent.mkdir()
        shutil.copy2(self.stale, stale_worker)
        (self.perf / "macos-avsync.py").write_text("import json, sys\nprint(json.dumps(sys.argv[1:]))\n")
        result = subprocess.run(
            ["just", "macos-avsync", "--runs", "5"], cwd=self.repo, env=self.env,
            capture_output=True, text=True, check=False, timeout=15,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        target = self.config_target / "config-triple"
        self.assertEqual(json.loads(result.stdout.splitlines()[-1]), [
            "run", "--kettle", str(target / "release" / "kettle"),
            "--worker", str(target / "media-worker" / "kettle-media-worker"), "--runs", "5",
        ])
        cargo_calls = [json.loads(line) for line in self.log("cargo")]
        self.assertEqual(cargo_calls, [
            ["build", "--locked", "--release", "-p", "kettle", "--bin", "kettle",
             "--message-format=json-render-diagnostics"],
            ["build", "--locked", "--profile", "media-worker", "-p", "kettle-media-worker",
             "--bin", "kettle-media-worker", "--message-format=json-render-diagnostics"],
        ])


if __name__ == "__main__":
    unittest.main()
