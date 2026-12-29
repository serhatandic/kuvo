"""Release tool preparation and release build settings through the actual shell commands,
with only network/compiler stand-ins on PATH.
The real archives are checked separately by fetch-tools in an empty BUILD_HOME."""
import json
import os
import platform
import select
import shutil
import subprocess
import tempfile
import time
import unittest

import marketplace_fixture
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = Path(__file__).resolve().with_name("rust-release.sh")
TARGETS = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-pc-windows-gnullvm",
    "aarch64-pc-windows-gnullvm",
]
TOOL_ENV_KEYS = [
    "CC_x86_64_unknown_linux_musl",
    "AR_x86_64_unknown_linux_musl",
    "CFLAGS_x86_64_unknown_linux_musl",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS",
    "CC_aarch64_unknown_linux_musl",
    "AR_aarch64_unknown_linux_musl",
    "CFLAGS_aarch64_unknown_linux_musl",
    "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER",
    "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS",
    "CC_x86_64_pc_windows_gnullvm",
    "AR_x86_64_pc_windows_gnullvm",
    "CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER",
    "CC_aarch64_pc_windows_gnullvm",
    "AR_aarch64_pc_windows_gnullvm",
    "CARGO_TARGET_AARCH64_PC_WINDOWS_GNULLVM_LINKER",
    "MACOSX_DEPLOYMENT_TARGET",
]


def write_executable(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\n" + body + "\n")
    path.chmod(0o700)


@unittest.skipUnless(platform.system() == "Darwin" and platform.machine() == "arm64",
                     "release compilers are for Apple silicon")
class FetchTools(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="kuvo-release-tools.")
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.tools = self.home / ".kuvo-code-build/tools"
        self.bin = self.home / "bin"
        self.bin.mkdir()
        write_executable(self.bin / "curl", """
printf called > "$HOME/downloaded"
while [ "$1" != "-o" ]; do shift; done
printf 'corrupt download' > "$2"
""")

    def fetch(self):
        return subprocess.run(["sh", str(SCRIPT), "fetch-tools"], capture_output=True, text=True,
                              env={"HOME": str(self.home), "TMPDIR": str(self.home),
                                   "PATH": f"{self.bin}:/usr/bin:/bin"})

    def test_existing_pinned_tools_are_kept_without_downloading(self):
        write_executable(self.tools / "ziglang/zig", "echo 0.17.1")
        for arch in ("x86_64", "aarch64"):
            write_executable(
                self.tools / f"llvm-mingw-20261117-ucrt-macos-universal/bin/{arch}-w64-mingw32-clang",
                "exit 0",
            )
        result = self.fetch()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.home / "downloaded").exists())
        self.assertFalse((self.home / ".kuvo-code").exists())

    def test_a_bad_download_is_not_installed_and_leaves_no_staging(self):
        result = self.fetch()
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue((self.home / "downloaded").exists())
        self.assertIn("FAILED", result.stdout + result.stderr)
        self.assertEqual(list(self.tools.iterdir()), [])
        self.assertFalse((self.home / ".kuvo-code").exists())

    def test_an_older_default_zig_does_not_pass_the_pin(self):
        zig = self.tools / "ziglang/zig"
        write_executable(zig, "echo 0.16.0")
        result = self.fetch()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("is not 0.17.1", result.stderr)
        self.assertFalse((self.home / "downloaded").exists())
        self.assertIn("0.16.0", zig.read_text())


@unittest.skipUnless(platform.system() == "Darwin" and platform.machine() == "arm64",
                     "release builds run on Apple silicon")
class ReleaseBuild(unittest.TestCase):
    def setUp(self):
        node = shutil.which("node")
        self.assertIsNotNone(node, "node is needed to check the signed bridge")
        self.node_dir = str(Path(node).parent)

        scratch = tempfile.TemporaryDirectory(prefix="kuvo-release-run.")
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name).resolve()
        self.home = self.scratch / "home"
        self.home.mkdir()
        # Include a space in BUILD_HOME to verify wrapper quoting and path handling.
        self.build_home = self.scratch / "build home"
        self.out = self.scratch / "out"
        self.heavy_dir = self.scratch / "heavy"
        self.heavy_dir.mkdir()
        self.target_dir = self.scratch / "target"
        self.ephemeral_tmp = self.home / ".kuvo-code/run/agents/tmp/session"
        self.ephemeral_tmp.mkdir(parents=True)

        # Isolated clean git repo holding the real scripts under test.
        self.repo = self.scratch / "repo"
        (self.repo / "scripts").mkdir(parents=True)
        (self.repo / "box").mkdir(parents=True)
        self.marketplace_key = marketplace_fixture.pin_marketplace_key(self.repo, self.home)
        for name in ("rust-release.sh", "marketplace-pin.sh", "marketplace-list.mjs", "cargo-box.sh", "cargo-worktree.sh", "compile-limit.sh", "sccache-server.sh", "heavy.sh", "release-version.mjs", "stamp-programs.py", "linked-programs.py"):
            shutil.copy2(ROOT / "scripts" / name, self.repo / "scripts" / name)
        (self.repo / "box/source.rs").write_text("fn main() {}\n")
        self.git_env = git_env = {
            "HOME": str(self.home),
            "PATH": "/usr/bin:/bin",
            "GIT_AUTHOR_NAME": "Test",
            "GIT_AUTHOR_EMAIL": "test@example.com",
            "GIT_COMMITTER_NAME": "Test",
            "GIT_COMMITTER_EMAIL": "test@example.com",
        }
        subprocess.run(["git", "init", "-q"], cwd=self.repo, env=git_env, check=True)
        subprocess.run(["git", "add", "."], cwd=self.repo, env=git_env, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "fixture"], cwd=self.repo, env=git_env, check=True)
        self.commit = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=self.repo, env=git_env, text=True
        ).strip()

        # Signed TypeScript bridge fixture checked by the real check_bridge() function.
        self.bridge = self.scratch / "bridge"
        self.bridge.mkdir()
        subprocess.run(
            [
                node,
                "--input-type=module",
                "-e",
                """
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
const dir = process.argv[1];
const packName = "box-0.8.0-beta.1.tar.gz";
const packData = Buffer.from("fake-bridge-pack");
fs.writeFileSync(path.join(dir, packName), packData);
const sha256 = crypto.createHash("sha256").update(packData).digest("hex");
const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
const pubDer = publicKey.export({ type: "spki", format: "der" });
const key = pubDer.subarray(pubDer.length - 32).toString("base64url");
const manifest = Buffer.from(JSON.stringify({
  kuvo: "box/1",
  version: "0.8.0-beta.1",
  spreads: true,
  pack: { url: `https://example.invalid/${packName}`, sha256, size: packData.length },
}));
const sig = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\\n"), manifest]), privateKey);
fs.writeFileSync(path.join(dir, "boxes.json"), JSON.stringify({
  key,
  manifest: manifest.toString("base64"),
  signature: sig.toString("base64"),
}));
""",
                str(self.bridge),
            ],
            check=True,
        )

        # Fake cross-compilers inside BUILD_HOME/tools and fake sysroot with rust-lld.
        tools = self.build_home / "tools"
        write_executable(
            tools / "ziglang/zig",
            """
if [ "${1:-}" = version ]; then
    echo 0.17.1
    exit 0
fi
printf 'zig cache=%s args=%s\\n' "${ZIG_GLOBAL_CACHE_DIR:-}" "$*"
""",
        )
        llvm = tools / "llvm-mingw-20261117-ucrt-macos-universal"
        for arch in ("x86_64", "aarch64"):
            write_executable(llvm / f"bin/{arch}-w64-mingw32-clang", "exit 0")
            dll = llvm / f"{arch}-w64-mingw32/bin/libunwind.dll"
            dll.parent.mkdir(parents=True, exist_ok=True)
            dll.write_text(f"PE32+ executable ({arch})\\n")

        self.sysroot = self.scratch / "sysroot"
        write_executable(
            self.sysroot / "lib/rustlib/aarch64-apple-darwin/bin/rust-lld",
            'printf \'lld dyld=%s args=%s\\n\' "${DYLD_LIBRARY_PATH:-}" "$*"',
        )

        # Stand-ins on PATH for rustc, cargo, and file.
        self.bin = self.scratch / "bin"
        self.bin.mkdir()
        write_executable(
            self.bin / "rustc",
            f"""
if [ "${{1:-}}" = "--print" ] && [ "${{2:-}}" = "sysroot" ]; then
    printf '%s\\n' "{self.sysroot}"
    exit 0
fi
exit 1
""",
        )
        write_executable(
            self.bin / "file",
            """
[ "${1:-}" = "-b" ] && shift
case "$1" in
    *aarch64-apple-darwin*) echo "Mach-O 64-bit executable arm64" ;;
    *x86_64-apple-darwin*) echo "Mach-O 64-bit executable x86_64" ;;
    *x86_64-unknown-linux-musl*) echo "ELF 64-bit LSB executable, x86-64, statically linked" ;;
    *aarch64-unknown-linux-musl*) echo "ELF 64-bit LSB executable, ARM aarch64, statically linked" ;;
    *x86_64-pc-windows-gnullvm*) echo "PE32+ executable (console) x86-64" ;;
    *aarch64-pc-windows-gnullvm*) echo "PE32+ executable (console) Aarch64" ;;
    *) echo "data" ;;
esac
""",
        )
        write_executable(
            self.bin / "cargo",
            f"""
exec /usr/bin/python3 - "$@" <<'PY'
import json, os, pathlib, sys, time

args = sys.argv[1:]
target_dir = pathlib.Path({str(self.target_dir)!r})
if args and args[0] == "metadata":
    print(json.dumps({{"target_directory": str(target_dir)}}))
    sys.exit(0)

log_path = os.environ.get("TEST_CARGO_LOG")
if log_path:
    record = {{
        "argv": args,
        "env": dict(os.environ),
    }}
    pathlib.Path(log_path).write_text(json.dumps(record))

sleep_for = float(os.environ.get("TEST_CARGO_SLEEP", "0"))
if sleep_for > 0:
    time.sleep(sleep_for)

if os.environ.get("TEST_CARGO_FAIL") == "1":
    # What Cargo and the wrapper leave of a crate that didn't compile, while others still did.
    print("   Compiling serde v1.0.0\\nerror[E0308]: mismatched types\\n --> src/lib.rs:7:5\\n\\n"
          "error: could not compile `kuvo_work` (lib) due to 1 previous error\\nwarning: build failed, waiting for other jobs to finish...", file=sys.stderr)
    with open(os.environ["KUVO_FAILED_COMPILES"], "a") as failed:
        print("kuvo_work for x86_64-pc-windows-gnullvm", file=failed)
    sys.exit(101)

# Cargo finding nothing to do, rightly or not.
if os.environ.get("TEST_CARGO_FRESH") == "1":
    sys.exit(0)

held = "kuvo-release-stamp-v1:::" + "-" * 48 + " {self.marketplace_key}"
targets = []
i = 0
while i < len(args):
    if args[i] == "--target" and i + 1 < len(args):
        targets.append(args[i + 1])
        i += 2
    else:
        i += 1

if "TEST_ORDER" in os.environ:
    order = pathlib.Path(os.environ["TEST_ORDER"])
    first = not order.exists()
    with order.open("a") as log:
        print(*targets, file=log)
    if first:
        print("compiling", file=sys.stderr, flush=True)
        deadline = time.monotonic() + 15
        while not order.with_suffix(".go").exists():
            if time.monotonic() >= deadline:
                sys.exit("no session queued")
            time.sleep(0.05)

# A build that's stopped after so many systems.
links = os.environ.get("TEST_CARGO_LINKS", " ".join(targets)).split()
for target in links[:int(os.environ.get("TEST_CARGO_STOPS_AFTER", 6))]:
    out_dir = target_dir / target / "release"
    out_dir.mkdir(parents=True, exist_ok=True)
    if "windows" in target:
        for name in ("kuvo-box.exe", "kuvo-keeper.exe", "kuvo-starter.exe"):
            (out_dir / name).write_text(f"stub {{held}}\\n")
    else:
        for name in ("kuvo-box", "kuvo-keeper"):
            p = out_dir / name
            p.write_text(f"#!/bin/sh\\n# {{held}}\\ncase \\"${{1:-}}\\" in selftest) echo ok ;; --build-stamp) sed -n 2p \\"$0\\" | cut -c27-38 ;; esac\\n")
            p.chmod(0o755)
    for name in ("kuvo-box", "kuvo-keeper"):
        built = out_dir / (name + (".exe" if "windows" in target else ""))
        (out_dir / (name + ".d")).write_text(f"{{built}}: {self.repo}/box/source.rs {{out_dir}}/build/out/map.json\\n")
if "TEST_CARGO_STOPS_AFTER" in os.environ:
    sys.exit(143)
PY
""",
        )

    def release_env(self, log_path: Path):
        return {
            "HOME": str(self.home),
            "BUILD_HOME": str(self.build_home),
            "OUT": str(self.out),
            "TMPDIR": str(self.ephemeral_tmp),
            "KUVO_HEAVY_DIR": str(self.heavy_dir),
            "KUVO_HEAVY_CANONICAL": "",
            "KUVO_HEAVY_MEMORY": "0",
            "TEST_CARGO_LOG": str(log_path),
            "PATH": f"{self.bin}:{self.node_dir}:/usr/bin:/bin",
        }

    def run_release(self, version: str, log_path: Path, extra_env=None):
        env = self.release_env(log_path)
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["sh", str(self.repo / "scripts/rust-release.sh"), version, str(self.bridge)],
            capture_output=True,
            text=True,
            env=env,
        )

    def test_a_release_stops_before_anything_is_built_unless_the_pinned_key_signed_a_list(self):
        log = self.scratch / "cargo.json"

        def refused(why):
            run = self.run_release("0.9.0-beta.1", log)
            self.assertNotEqual(run.returncode, 0)
            self.assertIn(why, run.stderr)
            self.assertFalse(log.exists() or self.out.exists())

        marketplace_fixture.sign(self.home)
        refused("isn't signed with the Marketplace key")
        marketplace_fixture.signed_list(self.home).unlink()
        refused("no list signed with the pinned key")
        marketplace_fixture.pin(self.repo, marketplace_fixture.PLACEHOLDER)
        refused("still the test key")

    def test_the_six_are_one_cargo_run_that_goes_before_a_session_waiting_in_the_lane(self):
        order = self.scratch / "order"
        env = self.release_env(self.scratch / "cargo.json")
        # A session has the lane, another waits, and the release comes last.
        session = 'echo "$2" >> "$1"; echo started >&2; while [ -n "${3:-}" ] && [ ! -e "$3" ]; do sleep 0.05; done'
        go = self.scratch / "go"
        def lane(name, *until):
            return subprocess.Popen([str(self.repo / "scripts/heavy.sh"), "rust-box", "sh", "-c", session, "sh", str(order), name, *until],
                                    env=env, stderr=subprocess.PIPE, text=True)
        def heard(process, words):
            while select.select([process.stderr], [], [], 15)[0]:
                line = process.stderr.readline()
                if words in line:
                    return
                if not line:
                    break
            self.fail(f"never said {words}")
        order.with_suffix(".go").touch()
        with lane("first", str(go)) as first:
            try:
                heard(first, "started")
                with lane("second") as second:
                    heard(second, "Waiting")
                    with subprocess.Popen(
                        ["sh", str(self.repo / "scripts/rust-release.sh"), "0.9.0-beta.1", str(self.bridge)],
                        env=dict(env, TEST_ORDER=str(order)), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                    ) as release:
                        heard(release, "Waiting")
                        go.touch()
                        said = release.communicate(timeout=30)[1]
                        self.assertEqual(release.returncode, 0, said)
                    self.assertEqual(second.wait(timeout=15), 0)
            finally:
                go.touch()
        self.assertEqual(order.read_text().splitlines(), ["first", " ".join(TARGETS), "second"])

    def test_a_failed_compile_is_named_with_its_system_and_error_at_the_end(self):
        run = self.run_release("0.9.0-beta.1", self.scratch / "cargo.json", {"TEST_CARGO_FAIL": "1"})
        self.assertEqual(run.returncode, 101)
        self.assertTrue(run.stderr.endswith(
            "waiting for other jobs to finish...\n\nrust-release: kuvo_work for x86_64-pc-windows-gnullvm didn't compile.\n"
            "error[E0308]: mismatched types\n --> src/lib.rs:7:5\n\nerror: could not compile `kuvo_work` (lib) due to 1 previous error\n"), run.stderr)
        self.assertFalse(self.out.exists())
        self.assertEqual([path.name for path in (self.target_dir / "turns").iterdir()], [])

    def test_a_stopped_build_goes_on_with_what_it_had_linked(self):
        log = self.scratch / "cargo.json"
        stopped = self.run_release("0.9.0-beta.1", log, {"TEST_CARGO_STOPS_AFTER": "2"})
        self.assertEqual(stopped.returncode, 143)
        linked = [self.target_dir / target / "release/kuvo-box" for target in TARGETS[:2]]
        # (A while ago, so that they aren't of the second run.)
        for path in linked:
            os.utime(path, (time.time() - 3, time.time() - 3))
        starts = self.target_dir / "release-starts.json"
        begun = json.loads(starts.read_text())
        begun[0]["since"] -= 60
        starts.write_text(json.dumps(begun))
        # A script changed in between, which no program is built from.
        (self.repo / "scripts/later.sh").write_text("")
        subprocess.run(["git", "add", "."], cwd=self.repo, env=self.git_env, check=True)
        self.commit_again("later")
        run = self.run_release("0.9.0-beta.1", log, {"TEST_CARGO_LINKS": " ".join(TARGETS[2:])})
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertFalse(starts.exists())

    def test_a_stopped_build_of_other_source_leaves_nothing_a_release_takes(self):
        log = self.scratch / "cargo.json"
        self.run_release("0.9.0-beta.1", log, {"TEST_CARGO_STOPS_AFTER": "6"})
        starts = self.target_dir / "release-starts.json"
        begun = json.loads(starts.read_text())
        begun[0]["since"] -= 60
        starts.write_text(json.dumps(begun))
        for path in self.target_dir.glob("*/release/kuvo-*"):
            os.utime(path, (time.time() - 3, time.time() - 3))
        (self.repo / "box/source.rs").write_text("fn main() { new() }\n")
        self.commit_again("changed")
        run = self.run_release("0.9.0-beta.1", log, {"TEST_CARGO_FRESH": "1"})
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("isn't known to be of this source", run.stderr)

    def test_a_release_gone_on_with_later_scripts_is_built_from_the_commit_it_was_started_from(self):
        started = "0123456789abcdef" * 2 + "01234567"
        run = self.run_release("0.9.0-beta.1", self.scratch / "cargo.json", {"RELEASE_COMMIT": started})
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertTrue((self.out / "0.9.0-beta.1/built-from").read_text().startswith(f"commit {started}\n"))

    def commit_again(self, message):
        subprocess.run(["git", "commit", "-q", "--allow-empty", "-am", message], cwd=self.repo, env=self.git_env, check=True)
        return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=self.repo, env=self.git_env, text=True).strip()

    def test_a_release_of_source_built_ahead_takes_it_with_its_own_commit_and_version(self):
        log = self.scratch / "cargo.json"
        ahead = subprocess.run(["sh", str(self.repo / "scripts/rust-release.sh"), "prebuild"],
                               capture_output=True, text=True, env=self.release_env(log))
        self.assertEqual(ahead.returncode, 0, ahead.stderr)
        self.assertFalse(self.out.exists())
        cargo = json.loads(log.read_text())["env"]
        self.assertFalse({"GITHUB_SHA", "KUVO_APP_VERSION"} & cargo.keys(), "Cargo would build again for each")
        built = self.target_dir / "x86_64-unknown-linux-musl/release/kuvo-box"
        linked = built.read_bytes()

        for version in ("0.9.0-beta.1", "0.9.0-beta.2"):
            commit = self.commit_again(version)
            run = self.run_release(version, log, {"TEST_CARGO_FRESH": "1"})
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertIn("was built from this source already", run.stdout)
            staged = self.out / version / "programs/rust-program-x86_64-unknown-linux-musl/kuvo-box"
            stamp = f"kuvo-release-stamp-v1:::{commit[:12]}{version}".encode()
            self.assertIn(stamp.ljust(72, b"-") + b" ", staged.read_bytes())
            self.assertEqual(built.read_bytes(), linked, "Cargo's own program was changed")

    def test_a_program_cargo_wrongly_took_for_current_is_refused(self):
        log = self.scratch / "cargo.json"
        self.assertEqual(self.run_release("0.9.0-beta.1", log).returncode, 0)
        source = self.repo / "box/source.rs"
        source.write_text("fn main() { new() }\n")
        self.commit_again("changed")
        run = self.run_release("0.9.0-beta.2", log, {"TEST_CARGO_FRESH": "1"})
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("isn't known to be of this source", run.stderr)
        self.assertFalse((self.out / "0.9.0-beta.2").exists())

    def test_retry_reuses_same_tool_paths_and_wrappers_work_with_spaces(self):
        log1 = self.scratch / "cargo-run1.json"
        log2 = self.scratch / "cargo-run2.json"

        # Simulate a failed first build followed by a retry.
        r1 = self.run_release("0.9.0-beta.1", log1, extra_env={"TEST_CARGO_FAIL": "1"})
        self.assertNotEqual(r1.returncode, 0)
        r2 = self.run_release("0.9.0-beta.1", log2)
        self.assertEqual(r2.returncode, 0, r2.stderr)

        env1 = json.loads(log1.read_text())["env"]
        env2 = json.loads(log2.read_text())["env"]
        for key in TOOL_ENV_KEYS:
            self.assertEqual(env1.get(key), env2.get(key), f"{key} changed between runs")

        tools_root = str((self.build_home / "tools").resolve())
        for key in (
            "CC_x86_64_unknown_linux_musl",
            "CC_aarch64_unknown_linux_musl",
            "AR_x86_64_unknown_linux_musl",
            "AR_aarch64_unknown_linux_musl",
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER",
            "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER",
        ):
            path = Path(env2[key])
            self.assertTrue(str(path).startswith(tools_root + os.sep), f"{key}={path} not under BUILD_HOME/tools")
            self.assertTrue(path.is_file() and os.access(path, os.X_OK), f"{key}={path} missing or not executable")

        # Run the generated wrappers to confirm quoting works with spaces in BUILD_HOME.
        cc_out = subprocess.check_output(
            [env2["CC_x86_64_unknown_linux_musl"], "--target=ignored", "-O2", "foo.c"], text=True
        )
        self.assertIn("cc -target x86_64-linux-musl -O2 foo.c", cc_out)
        self.assertNotIn("--target=ignored", cc_out)
        self.assertIn(f"cache={Path(env2['CC_x86_64_unknown_linux_musl']).parent}/zig-cache", cc_out)

        ar_out = subprocess.check_output([env2["AR_x86_64_unknown_linux_musl"], "rcs", "liba.a"], text=True)
        self.assertIn("ar rcs liba.a", ar_out)

        lld_wrapper = Path(env2["CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"])
        self.assertIn(f"export DYLD_LIBRARY_PATH='{self.sysroot}/lib'\n", lld_wrapper.read_text())
        lld_out = subprocess.check_output([str(lld_wrapper), "-flavor", "gnu"], text=True)
        self.assertIn("args=-flavor gnu", lld_out)

        # Already-staged version is still refused.
        refused = self.run_release("0.9.0-beta.1", self.scratch / "cargo-refused.json")
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("never replaced", refused.stderr)

    def test_limits_reach_cargo_and_heavy_and_caller_values_win(self):
        default_log = self.scratch / "cargo-default.json"
        (self.home / ".cargo").mkdir(exist_ok=True)
        (self.home / ".cargo/config.toml").write_text('[build]\nrustc-wrapper = "/cache/bin/sccache"\n')
        r_default = self.run_release("0.9.0-beta.1", default_log)
        self.assertEqual(r_default.returncode, 0, r_default.stderr)
        default_env = json.loads(default_log.read_text())["env"]
        self.assertEqual(default_env.get("CARGO_BUILD_JOBS"), "12")
        self.assertEqual(default_env.get("KUVO_BUILD_ORDER"), " ".join(TARGETS))
        self.assertEqual(default_env.get("RUSTC_WRAPPER"), str(self.repo.resolve() / "scripts/rustc-in-turn.sh"))
        self.assertEqual(default_env.get("KUVO_RUSTC_NEXT"), "/cache/bin/sccache")
        self.assertTrue(Path(default_env["KUVO_BIG_TURNS"]).is_dir())
        for target in TARGETS:
            flags = default_env.get(f"CARGO_TARGET_{target.upper().replace('-', '_')}_RUSTFLAGS", "")
            self.assertEqual("-enable-machine-outliner=never" in flags, target.startswith("aarch64"), target)
            self.assertEqual("linker-flavor=ld.lld" in flags, "linux" in target, target)
        self.assertEqual(default_env.get("KUVO_HEAVY_LIMIT"), "5h")

        override_log = self.scratch / "cargo-override.json"
        r_override = self.run_release(
            "0.9.0-beta.2",
            override_log,
            extra_env={"CARGO_BUILD_JOBS": "4", "KUVO_HEAVY_LIMIT": "2h"},
        )
        self.assertEqual(r_override.returncode, 0, r_override.stderr)
        override_env = json.loads(override_log.read_text())["env"]
        self.assertEqual(override_env.get("CARGO_BUILD_JOBS"), "4")
        self.assertEqual(override_env.get("KUVO_HEAVY_LIMIT"), "2h")

        # Prove KUVO_HEAVY_LIMIT actually governs heavy.sh (not ignored or overwritten).
        timeout_log = self.scratch / "cargo-timeout.json"
        r_timeout = self.run_release(
            "0.9.0-beta.3",
            timeout_log,
            extra_env={"KUVO_HEAVY_LIMIT": "1s", "TEST_CARGO_SLEEP": "4"},
        )
        self.assertEqual(r_timeout.returncode, 124, r_timeout.stderr)
        self.assertIn("ran past its time limit (1s)", r_timeout.stderr)

    def test_a_program_that_kept_its_symbols_is_refused(self):
        write_executable(self.bin / "nm", 'case "$1" in *x86_64-apple-darwin/kuvo-box) seq 400000 ;; *) seq 300 ;; esac')
        run = self.run_release("0.9.0-beta.1", self.scratch / "cargo.json")
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("x86_64-apple-darwin: kuvo-box still has its symbols", run.stderr)
        self.assertEqual(run.stderr.count("still has its symbols"), 1)
        self.assertFalse((self.out / "0.9.0-beta.1").exists())

    def test_no_path_handed_to_sccache_is_deleted_after_run(self):
        log_path = self.scratch / "cargo-tmpdir.json"
        res = self.run_release("0.9.0-beta.1", log_path)
        self.assertEqual(res.returncode, 0, res.stderr)
        cargo_env = json.loads(log_path.read_text())["env"]

        tmpdir = Path(cargo_env["TMPDIR"]).resolve()
        self.assertTrue(tmpdir.is_dir(), f"TMPDIR handed to cargo was deleted: {tmpdir}")
        self.assertFalse(
            str(tmpdir).startswith(str(self.build_home.resolve())),
            f"TMPDIR handed to cargo must not live in BUILD_HOME work dir: {tmpdir}",
        )
        self.assertNotEqual(
            tmpdir,
            self.ephemeral_tmp.resolve(),
            f"TMPDIR handed to cargo must not inherit Kuvo's ephemeral agent TMPDIR: {tmpdir}",
        )
        # No path handed to cargo/sccache lives inside a deleted .release.* work folder.
        for key, value in cargo_env.items():
            self.assertNotIn("/.release.", value, f"{key} pointed into a deleted release work dir: {value}")
        for key in (
            "CC_x86_64_unknown_linux_musl",
            "CC_aarch64_unknown_linux_musl",
            "AR_x86_64_unknown_linux_musl",
            "AR_aarch64_unknown_linux_musl",
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER",
            "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER",
        ):
            self.assertTrue(Path(cargo_env[key]).is_file(), f"{key} was deleted after run: {cargo_env[key]}")
        # No leftover .release.* temporary work directories after exit.
        leftovers = list(self.build_home.glob(".release.*"))
        self.assertEqual(leftovers, [], f"leftover release work dirs: {leftovers}")

    def test_stale_wrappers_are_replaced_and_concurrent_runs_do_not_corrupt_them(self):
        log1 = self.scratch / "cargo-stale.json"
        res1 = self.run_release("0.9.0-beta.1", log1)
        self.assertEqual(res1.returncode, 0, res1.stderr)
        env1 = json.loads(log1.read_text())["env"]
        wrapper_paths = [
            Path(env1["CC_x86_64_unknown_linux_musl"]),
            Path(env1["CC_aarch64_unknown_linux_musl"]),
            Path(env1["AR_x86_64_unknown_linux_musl"]),
            Path(env1["CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"]),
        ]
        originals = {p: p.read_text() for p in wrapper_paths}

        # Overwrite wrappers with stale content to simulate an older script version.
        for p in wrapper_paths:
            p.write_text("#!/bin/sh\necho stale-wrapper\n")
            p.chmod(0o755)

        # Start two runs at once; both update wrappers before heavy.sh serializes Cargo.
        log_a = self.scratch / "cargo-conc-a.json"
        log_b = self.scratch / "cargo-conc-b.json"
        env_base = {
            "HOME": str(self.home),
            "BUILD_HOME": str(self.build_home),
            "OUT": str(self.out),
            "TMPDIR": str(self.ephemeral_tmp),
            "KUVO_HEAVY_DIR": str(self.heavy_dir),
            "KUVO_HEAVY_CANONICAL": "",
            "KUVO_HEAVY_MEMORY": "0",
            "PATH": f"{self.bin}:{self.node_dir}:/usr/bin:/bin",
        }
        pa = subprocess.Popen(
            ["sh", str(self.repo / "scripts/rust-release.sh"), "0.9.0-beta.2", str(self.bridge)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env={**env_base, "TEST_CARGO_LOG": str(log_a)},
        )
        pb = subprocess.Popen(
            ["sh", str(self.repo / "scripts/rust-release.sh"), "0.9.0-beta.3", str(self.bridge)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env={**env_base, "TEST_CARGO_LOG": str(log_b)},
        )
        out_a, err_a = pa.communicate(timeout=30)
        out_b, err_b = pb.communicate(timeout=30)
        self.assertEqual(pa.returncode, 0, err_a)
        self.assertEqual(pb.returncode, 0, err_b)

        for p, expected in originals.items():
            self.assertEqual(p.read_text(), expected, f"{p} was not replaced cleanly")
            self.assertTrue(os.access(p, os.X_OK), f"{p} is not executable")
            # No leftover temporary files from atomic writes.
            temp_files = [f for f in p.parent.iterdir() if f.name.startswith(".")]
            self.assertEqual(temp_files, [], f"leftover temp files in {p.parent}: {temp_files}")


if __name__ == "__main__":
    unittest.main()

