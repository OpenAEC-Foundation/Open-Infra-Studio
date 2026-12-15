#!/usr/bin/env python3
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
AGENTS_MAX_LINES = 40
USER_TEXT = re.compile(r'(docs/[^/]+|examples/.+)\.md')
AGENT_FILE = re.compile(r'(AGENTS|CLAUDE)[^/]*\.md')


def new_documents(raw):
    paths = [os.fsdecode(path) for path in raw.split(b'\0') if path]
    return [path for path in paths if path.endswith('.md')
            and (not USER_TEXT.fullmatch(path) or AGENT_FILE.fullmatch(path.rsplit('/', 1)[-1]))]


def main(base):
    problems = []
    agents = ROOT / 'AGENTS.md'
    lines = len(agents.read_text().splitlines()) if agents.exists() else 0
    if lines > AGENTS_MAX_LINES:
        problems.append(f'AGENTS.md has {lines} lines, at most {AGENTS_MAX_LINES}')
    added = subprocess.run(['git', 'diff', '-z', '--name-only', '--diff-filter=ACR', base, 'HEAD'],
                           cwd=ROOT, capture_output=True, check=True).stdout
    problems += [f'{path} is a new document' for path in new_documents(added)]
    if not problems:
        print('OK  text lock')
        return 0
    for problem in problems:
        print(f'XX  text lock: {problem}.')
    print('    Make AGENTS.md shorter, or say it in code, a type or a test instead of a new document.')
    return 1


if __name__ == '__main__':
    sys.exit(main(sys.argv[1]))
