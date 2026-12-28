"""On an Apple silicon Mac run python3 -I scripts/measure-rust-profiles.py [<lto>/<units>/<jobs>…].

One cold native build for each (unless given, the likely winners, then what a release has used).
Nothing is installed, signed, packaged or kept. BUILT is printed as each build ends. The programs
run one after the other once all are built (RAN), so waiting for that lane delays no build. Other work on the
Mac is noise in the times: a row says how many seconds it ran under memory pressure and what was
swapped out. It stops when memory is critical, when swapping goes on, or when the disk is low.
With more than two jobs the largest crates take turns (scripts/rustc-in-turn.sh).
RSS is sampled across the whole Cargo process tree, so shared pages can count
twice. Gzip is the sum for the three executables, not a distribution pack.
"""
import base64
import http.client
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess as sp
import sys
import tempfile
from time import monotonic

TARGET = 'aarch64-apple-darwin'
PROGRAMS = ('kuvo-box', 'kuvo-keeper', 'kuvo-starter')
ROWS = [('thin', 4, 10), ('thin', 1, 10), ('fat', 1, 2)]
SWAPPING = 5  # samples in a row, a second apart, that each found more pages swapped out


def output(*args, **kw):
    return sp.check_output(args, text=True, **kw).strip()


def memory():
    level = int(output('sysctl', '-n', 'kern.memorystatus_vm_pressure_level'))
    pages = int(re.search(r'^Swapouts:\s+(\d+)', output('vm_stat'), re.M)[1])
    return level, pages


class Guard:
    """Looks at memory and disk; stops the comparison when going on would hurt the Mac."""

    def __init__(self):
        self.began = self.pages = memory()[1]
        self.growing = self.pressed = 0

    def look(self, folder, minimum):
        pressure, pages = memory()
        self.growing = self.growing + 1 if pages > self.pages else 0
        self.pages = pages
        self.pressed += pressure > 1
        if pressure >= 4 or self.growing >= SWAPPING:
            raise RuntimeError(f'Memory pressure {pressure}, {self.growing} samples of growing swap. Stopping.')
        if shutil.disk_usage(folder).free < minimum * 1024**3:
            raise RuntimeError(f'Less than {minimum} GiB free. Stopping.')

    def seen(self):
        return [self.pressed, self.pages - self.began]


def rss(root):
    children = {}
    for line in output('ps', '-axo', 'pid=,ppid=,rss=').splitlines():
        pid, parent, size = map(int, line.split())
        children.setdefault(parent, []).append((pid, size))
    todo, total = [root], 0
    while todo:
        for pid, size in children.get(todo.pop(), []):
            todo.append(pid)
            total += size
    return total


def build(folder, commit, lto, units, jobs):
    guard = Guard()
    guard.look(folder, 35)
    command = ['scripts/cargo-box.sh', 'build', '--locked', '--offline', '--profile', 'measure',
               '--config', 'profile.measure.inherits="release"',
               '--config', f'profile.measure.lto="{lto}"',
               '--config', f'profile.measure.codegen-units={units}',
               '--target', TARGET, '-p', 'kuvo-box', '-p', 'kuvo_keeper']
    for name in PROGRAMS:
        command.extend(['--bin', name])
    turns = folder/'turns'
    turns.mkdir(parents=True, exist_ok=True)
    wrapper = str(Path('scripts/rustc-in-turn.sh').resolve()) if int(jobs) > 2 else ''
    env = dict(os.environ, KUVO_RELEASE_BUILD='1', CARGO_INCREMENTAL='0', CARGO_BUILD_JOBS=str(jobs),
               MACOSX_DEPLOYMENT_TARGET='13.0',  # Same as rust-release.sh.
               CARGO_TARGET_DIR=str(folder/'target'), RUSTC_WRAPPER=wrapper, RUSTC_WORKSPACE_WRAPPER='',
               KUVO_BIG_TURNS=str(turns))
    peak, start = 0, monotonic()
    proc = sp.Popen(command, env=env, start_new_session=True)
    try:
        while proc.poll() is None:
            peak = max(peak, rss(os.getpid()))
            guard.look(folder, 35)
            try:
                proc.wait(timeout=1)
            except sp.TimeoutExpired:
                pass
        if proc.returncode:
            raise RuntimeError(f'Cargo exited with {proc.returncode}')
        return [round(monotonic()-start, 2), round(peak/1024), *guard.seen()]
    finally:
        if proc.poll() is None:
            # Only the private process group started above, including its compilers.
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=10)
            except sp.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()


def ready(record):
    # As in conformance/adapter.mjs, a bound port alone doesn't mean ready.
    client = http.client.HTTPConnection('127.0.0.1', record['port'], timeout=15)
    try:
        auth = base64.b64encode(('opencode:'+record['password']).encode()).decode()
        client.request('GET', '/kuvo/info', headers={'Authorization': 'Basic '+auth, 'x-kuvo-route-version': '1'})
        reply = client.getresponse()
        if reply.status != 200:
            raise RuntimeError(f'Resident answered with HTTP {reply.status}')
        info = json.loads(reply.read())
        if record.get('generation') and info.get('serverGeneration') != record['generation']:
            raise RuntimeError('Unexpected resident generation')
    finally:
        client.close()


def probe(folder):
    bins = [folder/name for name in PROGRAMS]
    sizes = [program.stat().st_size for program in bins]
    compressed = 0
    for program in bins:
        with sp.Popen(['gzip', '-n', '-9', '-c', program], stdout=sp.PIPE) as gz:
            compressed += sum(len(chunk) for chunk in iter(lambda: gz.stdout.read(1024**2), b''))
        if gz.returncode:
            raise RuntimeError('gzip failed')
    if compressed >= 100_000_000 or sum(sizes) >= 500_000_000:
        raise RuntimeError('Programs alone exceed the pack budget')
    home = folder/'resident'
    shutil.rmtree(home, ignore_errors=True)
    home.mkdir(mode=0o700)
    env = dict(HOME=str(folder), TMPDIR=str(folder)+'/', PATH='/usr/bin:/bin',
               KUVO_HOME=str(home), KUVO_TEST_PATH_ONLY='1', DO_NOT_TRACK='1',
               KUVO_TEST_PRICE_FEEDS='off', KUVO_TEST_VAULT_STORE='1')
    # A disposable nonstandard home has no setup. Restrict outbound connections
    # too, including any made by a child of the resident.
    exe = ['/usr/bin/sandbox-exec', '-p', '(version 1)(allow default)(deny network-outbound)(allow network-outbound (remote ip "localhost:*"))', bins[0]]
    if output(*exe, 'selftest', env=env, cwd=home, timeout=60) != 'ok':
        raise RuntimeError('Self-test failed')
    start = monotonic()
    proc = sp.Popen([*exe, 'serve'], cwd=home, env=env, stdin=sp.DEVNULL, stdout=sp.DEVNULL)
    try:
        path = home/'run/serve.json'
        while not path.exists():
            if monotonic()-start > 30 or proc.poll() is not None:
                raise RuntimeError('No listener within 30 seconds')
            try:
                proc.wait(timeout=.02)
            except sp.TimeoutExpired:
                pass
        record = json.loads(path.read_text())
        if record['pid'] != proc.pid:
            raise RuntimeError('Unexpected listener')
        ready(record)
        startup = round((monotonic()-start)*1000)
        try:
            proc.wait(timeout=30)  # Fixed idle sample, measured from a successful request.
            raise RuntimeError('Resident exited during idle sample')
        except sp.TimeoutExpired:
            pass
        idle = round(int(output('ps', '-o', 'rss=', '-p', str(proc.pid)))/1024, 1)
        return [*sizes, compressed, 'ok', startup, idle]
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except sp.TimeoutExpired:
                proc.kill()
                proc.wait()


def lane(kind, folder, env, *args):
    start = monotonic()
    sp.run(['scripts/heavy.sh', kind, sys.executable, '-I', 'scripts/measure-rust-profiles.py',
            '--worker', kind, str(start), *map(str, args)], env=env, check=True)
    return json.loads((folder/'result').read_text())


def worker(kind, queued, *args):
    if not os.getenv('KUVO_HEAVY_HELD') or kind not in ('rust-box', 'box'):
        sys.exit('The script starts its own workers.')
    wait = round(monotonic()-float(queued), 2)
    folder = Path.home()
    if folder.parent != Path.cwd().parent or not folder.parent.name.startswith('measure-'):
        sys.exit('Expected the disposable measurement home.')
    values = build(folder, *args) if kind == 'rust-box' else probe(folder)
    (folder/'result').write_text(json.dumps([wait, *values]))


def compare(chosen):
    if (sys.platform, platform.machine()) != ('darwin', 'arm64'):
        sys.exit('Needs a native Apple silicon Mac.')
    os.chdir(Path(__file__).resolve().parents[1])
    commit = output('git', 'rev-parse', '--verify', 'HEAD')
    root = Path.home()/'.kuvo-code-build'
    root.mkdir(exist_ok=True)
    tools = Path.home()/'.kuvo-code/tools'
    cargo = Path(os.getenv('CARGO_HOME') or (tools/'cargo' if (tools/'cargo').is_dir() else Path.home()/'.cargo'))
    rustup = os.getenv('RUSTUP_HOME') or str(tools/'rustup' if (tools/'rustup').is_dir() else Path.home()/'.rustup')
    pin = None
    built = []
    print('BUILT profile/jobs queue_s cargo_s peakRSS_MiB pressured_s swapOutPages box_B keeper_B starter_B\n'
          'RAN profile/jobs queue_s box_B keeper_B starter_B gzip_B selftest ready_ms idleRSS_MiB', flush=True)
    with tempfile.TemporaryDirectory(dir=root, prefix='measure-') as temp:
        tree = Path(temp)/'source'
        sp.run(['git', 'worktree', 'add', '--detach', tree, commit], check=True)
        here = Path.cwd()
        try:
            os.chdir(tree)
            for lto, units, jobs in chosen:
                with tempfile.TemporaryDirectory(dir=temp) as home:
                    folder = Path(home)
                    cache = folder/'cargo'
                    cache.mkdir()
                    for name in ('registry', 'git'):
                        if (cargo/name).is_dir():
                            (cache/name).symlink_to(cargo/name)
                    env = dict(PATH=str(cargo/'bin')+':'+os.environ['PATH'], HOME=home,
                               TMPDIR=home+'/', CARGO_HOME=str(cache), RUSTUP_HOME=rustup,
                               CARGO_NET_OFFLINE='true', KUVO_HEAVY_LIMIT='5h')
                    compiler = output('rustc', '-Vv', env=env, cwd='box')
                    if pin is None:
                        print(commit, compiler, flush=True)
                        pin = compiler
                    if compiler != pin or f'host: {TARGET}' not in compiler:
                        raise RuntimeError('Unexpected compiler')
                    print(f'Measuring {lto}/{units} with {jobs} jobs', flush=True)
                    if output('git', 'rev-parse', 'HEAD') != commit or output('git', 'status', '--porcelain'):
                        raise RuntimeError('The measurement checkout changed')
                    stats = lane('rust-box', folder, env, commit, lto, units, jobs)
                    # (Beside the homes, so a finished build's target folder can go.)
                    kept = Path(temp)/f'{lto}-{units}-{jobs}'
                    kept.mkdir()
                    for name in PROGRAMS:
                        shutil.copy2(folder/'target'/TARGET/'measure'/name, kept)
                    print(f'BUILT {lto}/{units}/{jobs}', *stats, *[(kept/name).stat().st_size for name in PROGRAMS], flush=True)
                    built.append((f'{lto}/{units}/{jobs}', kept, env))
            for row, kept, env in built:
                print(f'RAN {row}', *lane('box', kept, dict(env, HOME=str(kept), TMPDIR=str(kept)+'/')), flush=True)
        finally:
            os.chdir(here)
            sp.run(['git', 'worktree', 'remove', tree], check=True)


if __name__ == '__main__':
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    rows = [re.fullmatch(r'(fat|thin)/(\d+)/(\d+)', arg) for arg in sys.argv[1:]]
    if all(rows):
        compare([row.groups() for row in rows] or ROWS)
    elif sys.argv[1] == '--worker':
        worker(*sys.argv[2:])
    else:
        sys.exit(__doc__)
