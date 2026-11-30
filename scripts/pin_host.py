#!/usr/bin/env python3
"""Move both plugins to the latest Open CAD Studio release, as #161 and #181 did by hand.

  pin_host.py status            release=… and pinned=true|false, for $GITHUB_OUTPUT
  pin_host.py pin BODY          pin manifests, Cargo.lock and README to the latest release,
                                set the next version, add release notes, write the PR body
                                to BODY and print release=, api=, version= (no-op when pinned)
  pin_host.py schema            put the wire-schema hash this build reports into src/lib.rs
  pin_host.py failed LOG        the lines of a failed cargo log worth reading, as Markdown

The host lookup and the final check are those of check_host_api.py, which
release.yml runs as its gate. The workflow host-pin.yml runs this hourly.
Requires Python 3.11+, gh (GH_TOKEN in Actions), git and cargo.
"""
import base64
import difflib
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('check_host_api', ROOT / 'scripts/check_host_api.py')
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)
HOST = gate.HOST
REPO = os.environ.get('GITHUB_REPOSITORY', 'OpenAEC-Foundation/Open-Infra-Studio')
PATCH_BUDGET = 50000
# Host crate files that define what a plugin sees, shown first in the PR body.
CONTRACT = ('src/manifest.rs', 'src/host.rs', 'src/version_info.rs', 'src/lib.rs', 'src/ipc/protocol.rs')  # characters of host diff in the PR body; GitHub allows 65536 in all


def sub1(pattern, repl, text, name):
    """re.sub that must hit exactly once, so a moved line fails loudly instead of silently."""
    out, n = re.subn(pattern, repl, text, flags=re.M)
    if n != 1:
        raise ValueError(f'{name}: expected one match for {pattern!r}, found {n}')
    return out


# ---------- edits, as pure functions of the file text ----------

def old_pin(cargo_toml):
    """(release, api) the root manifest's pin comment names, or (None, None)."""
    m = re.search(r'Open CAD Studio (v[\d.]+) release tag \(API (\d+)\)', cargo_toml)
    return (m[1], int(m[2])) if m else (None, None)


def set_manifest(text, revision, release, api, name):
    text = sub1(r'^(ocs_plugin_api = \{.*\brev = ")[0-9a-f]{40}"', rf'\g<1>{revision}"', text, name)
    text = re.sub(r'Open CAD Studio v[\d.]+ release tag \(API \d+\)', f'Open CAD Studio {release} release tag (API {api})', text)
    return re.sub(r'\bAPI \d+ checks\b', f'API {api} checks', text)


def set_plugin_toml(text, api, name):
    text = sub1(r'^api_version = \d+$', f'api_version = {api}', text, name)
    return re.sub(r'\bAPI \d+ checks\b', f'API {api} checks', text)


def set_readme(text, release, api, version):
    text = sub1(r'(badge/Open%20CAD%20Studio-)v[\d.]+(-)', rf'\g<1>{release}\g<2>', text, 'README badge')
    text = sub1(r'(badge/plugin%20API-)\d+(-)', rf'\g<1>{api}\g<2>', text, 'README badge')
    text = sub1(r'(pin `ocs_plugin_api` to the Open CAD Studio )v[\d.]+( release tag)', rf'\g<1>{release}\g<2>', text, 'README pin')
    row = (f'| {release} (API {api}) | [v{version}](https://github.com/{REPO}/releases/tag/v{version}) |')
    return sub1(r'^(\| Open CAD Studio \| Open Infra Studio download \|\n\| --- \| --- \|\n)', rf'\g<1>{row}\n', text, 'README table')


def notes_entry(version, release, api, old_release, previous, changes):
    lines = [f'**New in {version} — Open CAD Studio {release}**', '',
             f'- **Requires Open CAD Studio {release} or newer** (plugin API {api}). Neither the GIS nor the '
             'Civiel plugin loads in older versions.'
             + (f' For Open CAD Studio {old_release}, download [Open Infra Studio {previous}]'
                f'(https://github.com/{REPO}/releases/tag/{previous}).' if old_release and previous else '')]
    lines += [f'- {title} (#{number}).' for number, title in changes]
    return '\n'.join(lines) + '\n\n'


def set_notes(text, entry, release, api):
    text = sub1(r'(for \*\*Open CAD Studio )v[\d.]+(\*\* \(plugin API )\d+\)', rf'\g<1>{release}\g<2>{api})', text, 'notes intro')
    text = sub1(r'(Update Open CAD Studio to \[)v[\d.]+(\]\(https://github\.com/HakanSeven12/OpenCADStudio/releases/tag/)v[\d.]+\)',
                rf'\g<1>{release}\g<2>{release})', text, 'notes install')
    return entry + text


def set_schema(text, digest):
    return sub1(r'(wire_schema\(\), ")[0-9a-f]+("\);)', rf'\g<1>{digest}\g<2>', text, 'src/lib.rs schema')


def set_schema_comment(text, release, revision):
    return sub1(r'^(// OCS )v[\d.]+, revision [0-9a-f]+;', rf'\g<1>{release}, revision {revision[:12]};', text, 'src/lib.rs comment')


def reported_schema(output):
    """The hash the build reports, from a failing released_host_wire_schema test."""
    m = re.search(r'^\s*left: "([0-9a-f]{16})"', output, re.M)
    return m[1] if m else None


def merged_changes(log):
    """(number, title) of the pull requests in `git log --first-parent --format=%s%x1f%b%x1e`."""
    out = []
    for entry in filter(str.strip, log.split('\x1e')):
        subject, _, body = entry.strip('\n').partition('\x1f')
        if m := re.match(r'Merge pull request #(\d+) ', subject):
            out.append((int(m[1]), (body.strip().splitlines() or [subject])[0]))
        elif m := re.match(r'(.+) \(#(\d+)\)$', subject):
            out.append((int(m[2]), m[1]))
    return out[::-1]  # oldest first


def codec_updates(ours, host):
    """`cargo update` arguments that move each codec package in our lockfile to the host's."""
    def kind(p):  # registry, or the git repository without rev
        return re.split(r'[?#]', p.get('source', ''))[0]
    out = []
    for name in gate.CODEC:
        theirs = [p for p in host if p['name'] == name]
        if len(theirs) != 1:
            raise ValueError(f'Host lockfile: expected one {name}')
        want = theirs[0]
        mine = [p for p in ours if p['name'] == name]
        if any((p['version'], p.get('source')) == (want['version'], want.get('source')) for p in mine):
            continue
        same = [p for p in mine if kind(p) == kind(want)]
        if len(same) != 1:
            raise ValueError(f'Cargo.lock: no single {name} from {kind(want)} to move')
        precise = want['source'].rsplit('#', 1)[1] if want['source'].startswith('git+') else want['version']
        out.append(['-p', f"{name}@{same[0]['version']}", '--precise', precise])
    return out


def crate_diff(texts, old, new, old_api, api):
    """Markdown for the PR body from path -> (old text, new text) of the changed host crate files."""
    out = ['## Host API changes', '',
           f'`crates/ocs_plugin_api` between `{old[:12]}` and `{new[:12]}` '
           f'([compare](https://github.com/{HOST}/compare/{old}...{new})), plugin API {old_api} → {api}.', '']
    if not texts:
        return '\n'.join(out + ['The host crate did not change.', ''])
    rows, diffs = [], {}
    for path, (a, b) in sorted(texts.items()):
        status = 'added' if not a else 'removed' if not b else 'modified'
        diff = list(difflib.unified_diff(a.splitlines(), b.splitlines(), f'a/{path}', f'b/{path}', n=2, lineterm=''))
        plus = sum(1 for l in diff if l.startswith('+') and not l.startswith('+++'))
        minus = sum(1 for l in diff if l.startswith('-') and not l.startswith('---'))
        rows.append(f'| `{path}` | {status} | {plus} | {minus} |')
        diffs[path] = '\n'.join(diff)
    # The plugin-facing contract first, then the smallest, so the budget shows the most that
    # matters; the compare link has the rest.
    patches, used, left_out = [], 0, []
    for path, patch in sorted(diffs.items(), key=lambda d: (d[0] not in CONTRACT, len(d[1]))):
        if used + len(patch) > PATCH_BUDGET:
            left_out.append(path)
        else:
            patches.append((path, f'```diff\n{patch}\n```'))
            used += len(patch)
    patches = [text for _, text in sorted(patches)]
    out += ['| File | Status | + | − |', '| --- | --- | --- | --- |', *rows,
            '', '<details><summary>Diff of the host crate</summary>', '', *patches]
    if left_out:
        out += ['', 'Not shown here (over the size limit of this body): ' + ', '.join(f'`{n}`' for n in sorted(left_out))]
    return '\n'.join(out + ['', '</details>', ''])


def failure_summary(log, limit=60, width=6000):
    """The compiler errors, failed tests and panics of a cargo log, then its last lines, as Markdown."""
    keep = [l for l in log.splitlines()
            if re.match(r'(error(\[E\d+\])?:|test \S+ \.\.\. FAILED|---- |thread .* panicked|test result:)', l.strip())]
    tail = log.splitlines()[-25:]
    text = '\n'.join((keep[:limit] + ['…'] + tail) if keep else tail)
    return '```text\n' + text[-width:].replace('```', "'''") + '\n```\n'


# ---------- the world: GitHub, git, cargo ----------

def run(*cmd):
    proc = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if proc.returncode:
        sys.exit(f"{' '.join(cmd)} failed:\n{proc.stderr[-6000:]}")
    return proc.stdout


def crate_blobs(revision):
    """path -> blob sha of every file in the host's crates/ocs_plugin_api at one revision."""
    crate = next(e['sha'] for e in gate.gh(f'contents/crates?ref={revision}') if e['name'] == 'ocs_plugin_api')
    tree = gate.gh(f'git/trees/{crate}?recursive=1')
    if tree.get('truncated'):
        raise ValueError('The host crate tree is too large to list')
    return {t['path']: t['sha'] for t in tree['tree'] if t['type'] == 'blob'}


def blob_text(sha):
    return base64.b64decode(gate.gh(f'git/blobs/{sha}')['content']).decode(errors='replace')


def api_changes(old, new, old_api, api):
    """Markdown summary of crates/ocs_plugin_api between two host revisions, for the reviewer."""
    before, after = crate_blobs(old), crate_blobs(new)
    changed = [p for p in before.keys() | after.keys() if before.get(p) != after.get(p)]
    texts = {p: (blob_text(before[p]) if p in before else '', blob_text(after[p]) if p in after else '') for p in changed}
    return crate_diff(texts, old, new, old_api, api)


def status():
    host = gate.latest_host()
    pinned = tomllib.loads((ROOT / 'Cargo.toml').read_text())['dependencies']['ocs_plugin_api']['rev'] == host['revision']
    print(f"release={host['release']}\npinned={str(pinned).lower()}")


def pin(body_path):
    host = gate.latest_host()
    release, revision, api = host['release'], host['revision'], host['api_version']
    cargo = (ROOT / 'Cargo.toml').read_text()
    old = tomllib.loads(cargo)['dependencies']['ocs_plugin_api']['rev']
    if old == revision:
        print(f'Already pinned to {release} ({revision}); nothing to do', file=sys.stderr)
        return
    old_release, _ = old_pin(cargo)
    old_api = tomllib.loads((ROOT / 'plugin.toml').read_text())['opencad']['api_version']

    for name in ('Cargo.toml', 'civiel/Cargo.toml'):
        p = ROOT / name
        p.write_text(set_manifest(p.read_text(), revision, release, api, name))
    for name in ('plugin.toml', 'civiel/plugin.toml'):
        p = ROOT / name
        p.write_text(set_plugin_toml(p.read_text(), api, name))
    run('cargo', 'update', '-p', 'ocs_plugin_api')
    ours = tomllib.loads((ROOT / 'Cargo.lock').read_text())['package']
    for args in codec_updates(ours, host['host_lock']['package']):
        run('cargo', 'update', *args)
    gate.check(ROOT, revision, host['host_lock'], api)
    lib = ROOT / 'src/lib.rs'
    lib.write_text(set_schema_comment(lib.read_text(), release, revision))

    version = run('bash', 'scripts/version.sh').strip()
    previous = json.loads(run('gh', 'api', f'repos/{REPO}/releases/latest'))['tag_name']
    changes = merged_changes(run('git', 'log', '--first-parent', '--format=%s%x1f%b%x1e', f'{previous}..HEAD'))
    readme = ROOT / 'README.md'
    readme.write_text(set_readme(readme.read_text(), release, api, version))
    notes = ROOT / 'RELEASE_NOTES.md'
    notes.write_text(set_notes(notes.read_text(), notes_entry(version, release, api, old_release, previous, changes), release, api))

    lock_lines = [f"- {p['name']} {p['version']} from `{p.get('source', '')}`" for p in host['host_lock']['package'] if p['name'] in gate.CODEC]
    Path(body_path).write_text('\n'.join([
        f'Open CAD Studio released {release} (plugin API {api}) at `{revision[:12]}`. Its wire-schema check refuses '
        f'plugins built for {old_release or old[:12]}, so this pull request pins both plugins to it and makes main a '
        f'release: once it merges, `release-tag.yml` tags v{version} and starts the release.', '',
        '## What changes',
        f'- `ocs_plugin_api` in `Cargo.toml` and `civiel/Cargo.toml` → `{revision}`; `api_version = {api}` in both `plugin.toml` files.',
        '- `Cargo.lock`: `cargo update -p ocs_plugin_api`, with the codec packages that feed the wire schema moved to the host\'s lockfile:',
        *[f'  {l}' for l in lock_lines],
        '- `src/lib.rs`: the wire-schema hash this build reports (see Checked).',
        f'- Version {version} (`scripts/version.sh`), a release-notes entry, the README badges, pin sentence and download table.',
        '',
        api_changes(old, revision, old_api, api),
        '## Checked', '']))
    print(f'release={release}\napi={api}\nversion={version}')


def schema():
    lib = ROOT / 'src/lib.rs'
    proc = subprocess.run(['cargo', 'test', '--lib', '--locked', '-p', 'open-infra', 'released_host_wire_schema'],
                          cwd=ROOT, capture_output=True, text=True)
    if proc.returncode == 0:
        print('The wire-schema hash in src/lib.rs already matches this build')
        return
    digest = reported_schema(proc.stdout + proc.stderr)
    if not digest:
        sys.stderr.write(proc.stdout[-4000:] + proc.stderr[-8000:])
        sys.exit('The wire-schema test did not report a hash (build failure?)')
    lib.write_text(set_schema(lib.read_text(), digest))
    print(f'The wire schema of this build is {digest}')


def main():
    cmd, *args = sys.argv[1:] or ['']
    if cmd == 'status':
        status()
    elif cmd == 'pin' and len(args) == 1:
        pin(args[0])
    elif cmd == 'schema':
        schema()
    elif cmd == 'failed' and len(args) == 1:
        print(failure_summary(Path(args[0]).read_text(errors='replace')))
    else:
        sys.exit(__doc__)


if __name__ == '__main__':
    main()
