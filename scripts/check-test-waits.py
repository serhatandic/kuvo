"""Refuse new unexplained test sleeps in a merge (or tracked edits with no arguments).

With a second commit, the merge is judged as it stands there: a wait explained since is fine.
"""
import re
import subprocess
import sys
from pathlib import Path

WAIT = re.compile(r'\b(?:sleep|sleep_for|usleep|delay|setTimeout|sleep_until)\s*\(|(?:^|[;&|]\s*)sleep\s+')
TEST = re.compile(r'(^|/)(tests?|conformance|__tests__)/|(^|[./_-])tests?([._/-]|$)|Tests?\.swift$')
HUNK = re.compile(r'^@@ .*?\+(\d+)')

def git(*args):
    return subprocess.check_output(['git', *args], text=True)


def test_line(path, lines, index):
    if TEST.search(path):
        return True
    if path.endswith('.rs'):
        # A test function or inline module ends back at its attribute's indentation.
        for i in range(index - 1, -1, -1):
            if not lines[i].strip():
                continue
            if lines[i].startswith('}'):
                break
            if re.match(r'\s*#\[(?:cfg\(test\)|(?:\w+::)*test\b)', lines[i]):
                return True
    return False


def check(commit=None, later=None):
    if commit:
        tip = git('rev-parse', '--verify', commit + '^{commit}').strip()
        parents = git('rev-list', '--parents', '-1', tip).split()
        if later and len(parents) > 1:
            tip = git('rev-parse', '--verify', later + '^{commit}').strip()
        diff = ['diff', parents[1], tip] if len(parents) > 1 else ['diff-tree', '--root', '-r', tip]
    else:
        diff = ['diff', 'HEAD']
    changes = git('-c', 'core.quotePath=false', *diff, '-U0', '--dst-prefix=b/',
                  '--no-color', '--no-ext-diff', '--', '*.rs', '*.py', '*.swift',
                  '*.js', '*.mjs', '*.ts', '*.tsx', '*.sh')
    bad = False
    for line in changes.splitlines():
        if line.startswith('+++ b/'):
            path, lines = line[6:].rstrip('\t'), None
        elif match := HUNK.match(line):
            index = int(match[1]) - 1
        elif line.startswith('+') and not line.startswith('+++'):
            i = index
            index += 1
            code = line[1:].strip()
            if not WAIT.search(code) or code.startswith(('//', '#', '*')):
                continue
            if lines is None:
                text = git('show', tip + ':' + path) if commit else Path(path).read_text()
                lines = text.splitlines()
            if not test_line(path, lines, i):
                continue
            comment = '#' if path.endswith(('.py', '.sh')) else '//'
            previous = lines[i-1].strip() if i else ''
            reason = code.partition(comment)[2] or (previous[len(comment):] if previous.startswith(comment) else '')
            if not re.search(r'[a-zA-Z]', reason):
                print(f'{path}:{i+1}  Wait for a condition or explain the time being measured in a comment.')
                bad = True
    return bad


if __name__ == '__main__':
    sys.exit(check(*sys.argv[1:]))
