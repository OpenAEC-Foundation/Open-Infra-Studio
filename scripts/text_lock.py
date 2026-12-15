#!/usr/bin/env python3
import os
import re
import subprocess
import sys

APPROVAL_LABEL = 'tekst-akkoord'
AGENT_DIRS = {'.claude', '.agents'}
AGENT_FILE = re.compile(r'(AGENTS|CLAUDE)(\.[^/]+)?\.md')
USER_TEXT = re.compile(r'^(docs/[^/]+\.md|examples/.+\.md)$')
SHOWN = 5
VERB = {'A': 'added', 'D': 'deleted', 'R': 'moved', 'C': 'copied'}


def is_agent_text(path):
    parts = path.split('/')
    return any(part in AGENT_DIRS for part in parts[:-1]) or bool(AGENT_FILE.fullmatch(parts[-1]))


def records(raw):
    fields = [os.fsdecode(field) for field in raw.split(b'\0')]
    i = 0
    while i < len(fields) and fields[i]:
        status = fields[i]
        count = 2 if status[0] in 'RC' else 1
        yield status, fields[i + 1:i + 1 + count]
        i += 1 + count


def locked_changes(raw):
    changed = []
    for status, paths in records(raw):
        for path in paths:
            if is_agent_text(path):
                changed.append(f'{path} {VERB.get(status[0], "changed")}')
        added = paths[-1] if status[0] in 'ARC' else None
        if added and added.endswith('.md') and not USER_TEXT.match(added):
            changed.append(f'{added} added')
    return list(dict.fromkeys(changed))


def main(base, labels):
    diff = subprocess.run(['git', 'diff', '-z', '--name-status', '-M', base, 'HEAD'],
                          capture_output=True, check=True).stdout
    changes = locked_changes(diff)
    if not changes:
        print('OK  text lock: no agent text changed or added')
    elif APPROVAL_LABEL in labels:
        print(f'OK  text lock: label {APPROVAL_LABEL}')
    else:
        more = f' and {len(changes) - SHOWN} more' if len(changes) > SHOWN else ''
        print(f'XX  text lock: {", ".join(changes[:SHOWN])}{more}.')
        print(f'    This needs the label {APPROVAL_LABEL} from the owner; then re-run this job.')
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1], sys.argv[2:]))
