#!/usr/bin/env python3
import re
import subprocess
import sys

APPROVAL_LABEL = 'tekst-akkoord'
AGENT_TEXT = re.compile(r'^(AGENTS\.md|CLAUDE\.md|\.claude/|\.agents/)')
USER_TEXT = re.compile(r'^(docs/[^/]+\.md|examples/.+\.md)$')
SHOWN = 5
VERB = {'A': 'added', 'D': 'deleted', 'R': 'moved', 'C': 'copied'}


def locked_changes(name_status):
    changed = []
    for line in filter(None, name_status.splitlines()):
        status, *paths = line.split('\t')
        for path in paths:
            if AGENT_TEXT.match(path):
                changed.append(f'{path} {VERB.get(status[0], "changed")}')
        added = paths[-1] if status[0] in 'ARC' else None
        if added and added.endswith('.md') and not USER_TEXT.match(added):
            changed.append(f'{added} added')
    return list(dict.fromkeys(changed))


def main(base, labels):
    diff = subprocess.run(['git', 'diff', '--name-status', '-M', base, 'HEAD'],
                          capture_output=True, text=True, check=True).stdout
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
