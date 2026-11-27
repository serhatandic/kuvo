"""Stream a worktree and generated test fixtures to the Windows SSH runner."""

import base64
from datetime import datetime, timezone
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import uuid


def git(root, *args):
    return subprocess.check_output(["git", "--no-optional-locks", "-C", root, *args])


def settings(root, kind, args):
    pattern = None
    if kind == "bridge" and args and args[0].startswith("--test-name-pattern="):
        pattern = args.pop(0)
    folder, extension = ("test", "ts") if kind == "box" else ("bridge-tests", "js")
    files = []
    for given in args:
        file = given.removeprefix("box/").removeprefix(folder + "/")
        if "/" not in file and kind == "box" and not (root / "box" / folder / file).is_file():
            file = "agents/" + file
        if not re.fullmatch(r"(?:[a-zA-Z0-9_][a-zA-Z0-9_.-]*/)*[a-zA-Z0-9_][a-zA-Z0-9_.-]*\.test\." + extension, file):
            raise ValueError(f"Invalid test file: {given}")
        if not (root / "box" / folder / file).is_file():
            raise ValueError(f"No {kind} test: {given}")
        files.append(f"{folder}/{file}")
    return {"kind": kind, "files": list(dict.fromkeys(files)), "pattern": pattern}


def history(root, selected, cache):
    """Give tests the same pinned builds lokum stages for a checkout without .git."""
    link = "kuvo-link.js"
    bridge = root / "box/bridge-tests"
    fixtures = [
        ("devices-two-boxes failure-bench-legacy", "failure-bench-legacy-ref.txt", "failure-bench-legacy.mjs", link),
        ("folder-version updates", "4330569c2f1c39eef166f65d2abb1b7256ef7dcb", "layout-4.mjs", link),
        ("update-real-keeper", "11323b39316e0ec1f9b6281ab9bba9153db8e822", "layout-0.mjs", link),
        ("setup-handover", "recovery-neighbor-ref.txt", "recovery-neighbor.mjs", link),
        ("setup-handover", "fccda2de1", "beta35-owner.mjs", link),
        ("setup-handover resident-update-pilot", "split-launch-ref.txt", "split-launch.mjs", link),
        ("setup-handover resident-update-pilot", "split-launch-ref.txt", "split-keeper.sh", "box/src/keeper/kuvo-start"),
    ]
    for tests, ref, name, source in fixtures:
        if selected and not any(f"bridge-tests/{test}.test.js" in selected for test in tests.split()):
            continue
        if ref.endswith(".txt"):
            ref = (bridge / ref).read_text().strip()
        if not re.fullmatch(r"[a-f0-9]{8,40}", ref):
            raise ValueError(f"Invalid revision for {name}")
        if source == link:
            dist = subprocess.check_output(["sh", "scripts/built-at.sh", ref], cwd=root, text=True,
                                           env={**os.environ, "BUILT_AT_CACHE": str(cache)}).strip()
            data = (Path(dist) / source).read_bytes()
        else:
            data = git(root, "show", f"{ref}:{source}")
        yield f"box/bridge-tests/.{name}", data


def snapshot(output, root, runner, config, wsl, binary=None):
    # Match the Linux runners' test inputs, including sibling sources and built resources.
    scopes = ("box", "catalog", "protocol", "scripts", "mac/helper/Sources", "docs/architecture/stored-formats.md")
    tracked = {Path(os.fsdecode(name)) for name in git(root, "ls-files", "-z", "--", *scopes).split(b"\0") if name}
    with tarfile.open(fileobj=output, mode="w|gz", format=tarfile.PAX_FORMAT, dereference=not wsl) as tar:
        for name in sorted(tracked):
            file = root / name
            if set(name.parts) & {".git", "node_modules"}:
                continue
            if not (file.is_file() or file.is_symlink()):
                continue
            target = file.resolve()
            if not target.is_relative_to(root) or target.relative_to(root) not in tracked or not target.is_file():
                raise ValueError(f"Refusing to stage {name}: it resolves outside tracked regular files")
            if file.parent.resolve() != file.parent:
                raise ValueError(f"Refusing linked parent of {name}")
            tar.add(file, arcname=name.as_posix(), recursive=False)
        generated = ("box/dist/.built", "box/dist/kuvo-link.js", "box/dist/kuvo-agents.js",
                     "box/dist/kuvo-browser.js", "protocol/vectors/routes/features.json",
                     "protocol/vectors/routes/shapes/answers.json", "protocol/vectors/wire.json", "protocol/ROUTES.md")
        for name in generated:
            tar.add(root / name, arcname=name, recursive=False)
        platform_scripts = ("wsl.sh",) if wsl else ("native.ps1", "job.ps1")
        for name in ("run.mjs", "pins.json", "prepare-browser.mjs", *platform_scripts):
            tar.add(runner / name, arcname=f".windows-checks/{name}", recursive=False)
        data = json.dumps(config).encode()
        selection = tarfile.TarInfo(".windows-checks/selection.json")
        selection.size = len(data)
        tar.addfile(selection, io.BytesIO(data))
        if config["kind"] == "bridge":
            with tempfile.TemporaryDirectory(prefix="kuvo-built-at-") as cache:
                for name, data in history(root, config["files"], cache):
                    entry = tarfile.TarInfo(name)
                    entry.size = len(data)
                    tar.addfile(entry, io.BytesIO(data))
        if config["kind"] == "conformance":
            # The compatibility scenarios read these released sources. The
            # remote snapshot has no Git history or worktree metadata.
            link = "Packages/KuvoLink/Sources/KuvoLink/Resources/kuvo-link.js"
            engine = "Packages/OpenCodeKit/Sources/OpenCodeKit/Engine/RemoteEngine.swift"
            for tag in ("v0.7.2", "v0.8.0-beta.1"):
                tagged_files = [link, engine]
                if tag == "v0.7.2":
                    tagged_files.append("KuvoCode/Stores/PhoneLink.swift")
                if tag == "v0.8.0-beta.1":
                    tagged_files += ["Packages/OpenCodeKit/Sources/OpenCodeKit/OpenCodeKit.swift",
                                     "KuvoCode/Stores/MachineBox.swift"]
                data = [(file, git(root, "show", f"refs/tags/{tag}:{file}")) for file in tagged_files]
                data.append((".commit", git(root, "rev-parse", f"refs/tags/{tag}^{{commit}}")))
                for file, contents in data:
                    entry = tarfile.TarInfo(f".windows-checks/tagged/{tag}/{file}")
                    entry.size = len(contents)
                    tar.addfile(entry, io.BytesIO(contents))
        if binary is not None:
            name = "kuvo-box" if wsl else "kuvo-box.exe"
            tar.add(binary, arcname=f".windows-checks/{name}", recursive=False)
            if not wsl:
                dll = binary.with_name("libunwind.dll")
                tar.add(dll, arcname=".windows-checks/libunwind.dll", recursive=False)
                starter = binary.with_name("kuvo-starter.exe")
                if starter.is_file():
                    tar.add(starter, arcname=".windows-checks/kuvo-starter.exe", recursive=False)
        tar.addfile(tarfile.TarInfo(".windows-checks/ready"))


def native_run(ssh, sftp, root, runner, config, item, binary=None):
    stamp = datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S")
    name = f"{item}-{stamp}-{uuid.uuid4().hex[:8]}"
    bootstrap = (runner / "bootstrap.ps1").read_text()

    def remote(action):
        settings = f"$action='{action}'; $name='{name}'\n"
        encoded = base64.b64encode((settings + bootstrap).encode("utf-16le")).decode()
        command = "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand " + encoded
        if len(command) > 8000:
            raise ValueError("The native bootstrap exceeds cmd.exe's length limit.")
        return subprocess.run([*ssh, command], stdin=subprocess.DEVNULL).returncode

    with tempfile.TemporaryDirectory(prefix=".windows-check-", dir=root) as scratch:
        archive = Path(scratch) / "repo.tar.gz"
        with archive.open("wb") as output:
            snapshot(output, root, runner, config, wsl=False, binary=binary)
        status = remote("create")
        if status:
            return status
        # Pass SFTP a relative local path to avoid quoting the worktree path in its batch language.
        try:
            status = subprocess.run(sftp, cwd=scratch, text=True,
                                    input=f"put repo.tar.gz kuvo-checks/{name}/repo.tar.gz\n").returncode
        except (KeyboardInterrupt, OSError):
            remote("discard")
            raise
        if status:
            remote("discard")
            return status
    return remote("run")


def wsl_run(ssh, root, runner, config, item, binary=None):
    bootstrap = base64.b64encode((runner / "bootstrap.sh").read_bytes()).decode()
    name = f"{item}-{datetime.now(timezone.utc):%Y%m%d-%H%M%S}-{uuid.uuid4().hex[:8]}"
    command = f"""wsl.exe -d Ubuntu-24.04 --exec /bin/bash -c "source <(base64 -d <<<'{bootstrap}')" -- {name}"""
    cancel = f"""wsl.exe -d Ubuntu-24.04 --exec /bin/bash -c "source <(base64 -d <<<'{bootstrap}')" -- --cancel {name}"""
    if len(command) > 8000:
        raise ValueError("The WSL bootstrap exceeds cmd.exe's length limit.")
    try:
        with subprocess.Popen([*ssh, command], stdin=subprocess.PIPE) as remote:
            transfer_error = None
            try:
                snapshot(remote.stdin, root, runner, config, wsl=True, binary=binary)
            except (OSError, ValueError, subprocess.CalledProcessError) as error:
                transfer_error = error
            finally:
                try:
                    remote.stdin.close()
                except BrokenPipeError as error:
                    transfer_error = transfer_error or error
            status = remote.wait()
    except KeyboardInterrupt:
        subprocess.call([*ssh, cancel])
        raise
    if status == 255:
        subprocess.call([*ssh, cancel])
    if transfer_error is not None:
        print(f"Checkout transfer: {transfer_error}", file=sys.stderr)
    return status or int(transfer_error is not None)


def main(kind, worktree, item, *args):
    if not re.fullmatch(r"[a-zA-Z0-9_-]{1,40}", item):
        raise ValueError("Item must contain 1–40 letters, digits, underscores or hyphens")
    wsl = bool(args and args[0] == "--wsl")
    root = Path(worktree).resolve(strict=True)
    args = list(args[1:] if wsl else args)
    binary = None
    if kind == "conformance":
        if not args:
            raise ValueError("Supply the unsigned platform binary")
        binary = Path(args.pop(0)).resolve(strict=True)
        if not binary.is_file() or (not wsl and not binary.with_name("libunwind.dll").is_file()):
            raise ValueError("The unsigned Windows build needs kuvo-box.exe and libunwind.dll")
        pattern = args.pop(0) if args and args[0].startswith("--test-name-pattern=") else None
        if any(not re.fullmatch(r"[a-z0-9-]+", area) for area in args):
            raise ValueError("Invalid conformance area")
        if wsl and (not args or "ssh-adding" in args) and binary.stat().st_size > 128 * 1024 * 1024:
            print("The SSH installer refuses binaries over 128 MiB. Build with "
                  "CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_STRIP=symbols "
                  "CARGO_PROFILE_DEV_OPT_LEVEL=1 for its conformance cases.", file=sys.stderr)
        config = {"kind": kind, "files": args, "pattern": pattern}
    else:
        config = settings(root, kind, args)
    subprocess.run(["sh", "scripts/build-built.sh"], cwd=root, check=True)
    runner = Path(__file__).resolve().parent
    host = os.environ.get("KUVO_WIN_HOST") or "100.101.128.69"
    if "@" not in host:
        host = "kuvo@" + host
    key = Path(os.environ.get("KUVO_WIN_KEY") or "~/.ssh/id_ed25519_wintest").expanduser()
    transport = ["-o", "BatchMode=yes", "-i", key, "--", host]
    ssh = ["ssh", "-T", *transport]
    if wsl:
        status = wsl_run(ssh, root, runner, config, item, binary)
    else:
        status = native_run(ssh, ["sftp", "-b", "-", *transport], root, runner, config, item, binary)
    return 128 - status if status < 0 else status


if __name__ == "__main__":
    try:
        sys.exit(main(*sys.argv[1:]))
    except (TypeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"{error}\nUsage: <check script> <worktree> <item> [--wsl] [test files…]", file=sys.stderr)
        sys.exit(64)
