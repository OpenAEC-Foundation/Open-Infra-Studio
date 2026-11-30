#!/usr/bin/env python3
"""Commit files to a branch through the GitHub API, as Nozzit's noreply address.

  api_commit.py BRANCH MESSAGE_FILE PATH...

The commit's parent is the local HEAD. BRANCH is created there when it does not
exist; otherwise it must point at HEAD, so this never rewrites history. A PATH
that no longer exists on disk is deleted. Prints the new commit.

Machines and runners here have no git identity, on purpose; this is how
host-pin.yml commits. Uses gh (GH_TOKEN in Actions) and GITHUB_REPOSITORY,
or the repository gh sees from the current directory.
"""
import base64
import json
import os
from pathlib import Path
import subprocess
import sys

IDENTITY = {'name': 'Nozzit', 'email': '150452728+Nozzit@users.noreply.github.com'}


def git(*args):
    return subprocess.check_output(['git', *args], text=True).strip()


def gh(method, path, body=None):
    cmd = ['gh', 'api', '-X', method, path] + (['--input', '-'] if body is not None else [])
    out = subprocess.run(cmd, input=json.dumps(body) if body is not None else None,
                         capture_output=True, text=True)
    if out.returncode:
        raise RuntimeError(f'{method} {path}: {out.stderr.strip() or out.stdout.strip()}')
    return json.loads(out.stdout or 'null')


def main():
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    branch, message, paths = sys.argv[1], Path(sys.argv[2]).read_text(), sys.argv[3:]
    repo = os.environ.get('GITHUB_REPOSITORY') or subprocess.check_output(
        ['gh', 'repo', 'view', '--json', 'nameWithOwner', '-q', '.nameWithOwner'], text=True).strip()
    top = Path(git('rev-parse', '--show-toplevel'))
    head = git('rev-parse', 'HEAD')
    entries = []
    for name in paths:
        rel = (Path.cwd() / name).resolve().relative_to(top).as_posix()
        p = top / rel
        if not p.exists():
            entries.append({'path': rel, 'mode': '100644', 'type': 'blob', 'sha': None})
            continue
        blob = gh('POST', f'repos/{repo}/git/blobs',
                  {'content': base64.b64encode(p.read_bytes()).decode(), 'encoding': 'base64'})
        mode = '100755' if os.access(p, os.X_OK) else '100644'
        entries.append({'path': rel, 'mode': mode, 'type': 'blob', 'sha': blob['sha']})
    tree = gh('POST', f'repos/{repo}/git/trees', {'base_tree': git('rev-parse', 'HEAD^{tree}'), 'tree': entries})
    commit = gh('POST', f'repos/{repo}/git/commits', {'message': message, 'tree': tree['sha'], 'parents': [head],
                                                      'author': IDENTITY, 'committer': IDENTITY})
    try:
        current = gh('GET', f'repos/{repo}/git/ref/heads/{branch}')['object']['sha']
    except RuntimeError as e:
        if 'Not Found' not in str(e):
            raise
        current = None
    if current is None:
        gh('POST', f'repos/{repo}/git/refs', {'ref': f'refs/heads/{branch}', 'sha': commit['sha']})
    elif current == head:
        gh('PATCH', f'repos/{repo}/git/refs/heads/{branch}', {'sha': commit['sha'], 'force': False})
    else:
        sys.exit(f'{branch} is at {current}, not at the local HEAD {head}: fetch it first')
    print(commit['sha'])


if __name__ == '__main__':
    main()
