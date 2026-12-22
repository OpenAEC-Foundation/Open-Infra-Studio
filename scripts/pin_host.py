#!/usr/bin/env python3
"""Move both plugins to the latest Open CAD Studio release, as #161 and #181 did by hand.

host-pin.yml runs this in two jobs. The build job runs cargo against the new,
unreviewed host, so it gets no write token; it only hands over a directory:

  pin_host.py status                 release=… and pinned=true|false, for $GITHUB_OUTPUT
  pin_host.py pin OUT                pin manifests, Cargo.lock, rust-toolchain.toml and README to the latest release,
                                     set the next version, add release notes; write OUT/result.json
                                     with the PR body (no-op when already pinned)
  pin_host.py ahead                  move only ocs_plugin_api and the codec packages to the head of the host's
                                     default branch, for host-ahead.yml; prints revision=
  pin_host.py schema                 put the wire-schema hash this build reports into both plugin.toml files
  pin_host.py package OUT LOG BUILD TESTS
                                     copy the changed files (only those in ALLOWED) to OUT/files and
                                     record the outcomes of the build and test steps

The publishing job, on a fresh checkout and with the token, trusts nothing in OUT:

  pin_host.py apply OUT BODY         check OUT (paths, sizes, fields), copy its files in, check
                                     them against the released host, write the PR body to BODY
                                     and print title= and branch=

The host lookup and the final check are those of check_host_api.py, which
release.yml runs as its gate. Requires Python 3.11+, gh (GH_TOKEN in Actions),
git and cargo.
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
CONTRACT = ('src/manifest.rs', 'src/host.rs', 'src/version_info.rs', 'src/lib.rs', 'src/ipc/protocol.rs')
ALLOWED = ('Cargo.toml', 'gis/Cargo.toml', 'civiel/Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'plugin.toml', 'civiel/plugin.toml',
           'README.md', 'RELEASE_NOTES.md', 'mcp/open_infra_mcp.py')
MAX_FILE = 1_000_000
FIELDS = {
    'release': lambda v: isinstance(v, str) and re.fullmatch(r'v\d{4}\.\d{1,2}(\.\d{1,3})?', v),
    'api': lambda v: type(v) is int and 0 < v < 10000,
    'version': lambda v: isinstance(v, str) and re.fullmatch(r'\d{4}\.[1-9]\d?\.\d{1,3}', v),
    'body': lambda v: isinstance(v, str) and len(v) <= 60000,
    'build': lambda v: type(v) is bool,
    'tests': lambda v: type(v) is bool,
    'schema': lambda v: isinstance(v, str) and len(v) <= 300 and '\n' not in v,
    'failure': lambda v: isinstance(v, str) and len(v) <= 8000,
}


def sub1(pattern, repl, text, name):
    out, n = re.subn(pattern, repl, text, flags=re.M)
    if n != 1:
        raise ValueError(f'{name}: expected one match for {pattern!r}, found {n}')
    return out


def old_pin(cargo_toml):
    m = re.search(r'Open CAD Studio (v[\d.]+) release tag \(API (\d+)\)', cargo_toml)
    return (m[1], int(m[2])) if m else (None, None)


def set_manifest(text, revision, release, api, name):
    text = sub1(r'^(ocs_plugin_api = \{.*\brev = ")[0-9a-f]{40}"', rf'\g<1>{revision}"', text, name)
    text = re.sub(r'Open CAD Studio v[\d.]+ release tag \(API \d+\)', f'Open CAD Studio {release} release tag (API {api})', text)
    return re.sub(r'\bAPI \d+ checks\b', f'API {api} checks', text)


def set_plugin_toml(text, api, name):
    text = sub1(r'^api_version = \d+$', f'api_version = {api}', text, name)
    return re.sub(r'\bAPI \d+ checks\b', f'API {api} checks', text)


def set_toolchain(text, rustc):
    return sub1(r'^channel = "[^"]*"$', f'channel = "{rustc.split()[1]}"', text, 'rust-toolchain.toml')


def set_readme(text, release, api, version):
    text = sub1(r'(badge/Open%20CAD%20Studio-)v[\d.]+(-)', rf'\g<1>{release}\g<2>', text, 'README badge')
    text = sub1(r'(badge/plugin%20API-)\d+(-)', rf'\g<1>{api}\g<2>', text, 'README badge')
    text = sub1(r'(pin `ocs_plugin_api` to the Open CAD Studio )v[\d.]+( release tag)', rf'\g<1>{release}\g<2>', text, 'README pin')
    row = (f'| {release} (API {api}) | [v{version}](https://github.com/{REPO}/releases/tag/v{version}) |')
    return sub1(r'^(\| Open CAD Studio \| Open Infra Studio download \|\n\| --- \| --- \|\n)', rf'\g<1>{row}\n', text, 'README table')


def notes_entry(version, release, api, old_release, previous, changes):
    lines = [f'**New in {version} — Open CAD Studio {release}**', '',
             f'- **Requires Open CAD Studio {release}** (plugin API {api}), the release it is built and tested '
             'against; neither the GIS nor the Civiel plugin loads in older versions. For other versions, see '
             f'the compatibility table in the [README](https://github.com/{REPO}#readme).'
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
    return sub1(r'^(wire_schema = ")[0-9a-f]+"$', rf'\g<1>{digest}"', text, 'plugin.toml schema')


def reported_schema(output):
    m = re.search(r'^\s*left: "([0-9a-f]{16})"', output, re.M)
    return m[1] if m else None


def merged_changes(log):
    out = []
    for entry in filter(str.strip, log.split('\x1e')):
        subject, _, body = entry.strip('\n').partition('\x1f')
        if m := re.match(r'Merge pull request #(\d+) ', subject):
            out.append((int(m[1]), (body.strip().splitlines() or [subject])[0]))
        elif m := re.match(r'(.+) \(#(\d+)\)$', subject):
            out.append((int(m[2]), m[1]))
    return out[::-1]


def codec_updates(ours, host):
    def kind(p):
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
    keep = [l for l in log.splitlines()
            if re.match(r'(error(\[E\d+\])?:|test \S+ \.\.\. FAILED|---- |thread .* panicked|test result:)', l.strip())]
    tail = log.splitlines()[-25:]
    text = '\n'.join((keep[:limit] + ['…'] + tail) if keep else tail)
    return '```text\n' + text[-width:].replace('```', "'''") + '\n```\n'


def run(*cmd):
    proc = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if proc.returncode:
        sys.exit(f"{' '.join(cmd)} failed:\n{proc.stderr[-6000:]}")
    return proc.stdout


def crate_blobs(revision):
    crate = next(e['sha'] for e in gate.gh(f'contents/crates?ref={revision}') if e['name'] == 'ocs_plugin_api')
    tree = gate.gh(f'git/trees/{crate}?recursive=1')
    if tree.get('truncated'):
        raise ValueError('The host crate tree is too large to list')
    return {t['path']: t['sha'] for t in tree['tree'] if t['type'] == 'blob'}


def blob_text(sha):
    return base64.b64decode(gate.gh(f'git/blobs/{sha}')['content']).decode(errors='replace')


def api_changes(old, new, old_api, api):
    before, after = crate_blobs(old), crate_blobs(new)
    changed = [p for p in before.keys() | after.keys() if before.get(p) != after.get(p)]
    texts = {p: (blob_text(before[p]) if p in before else '', blob_text(after[p]) if p in after else '') for p in changed}
    return crate_diff(texts, old, new, old_api, api)


def status():
    host = gate.latest_host()
    pinned = tomllib.loads((ROOT / 'Cargo.toml').read_text())['dependencies']['ocs_plugin_api']['rev'] == host['revision']
    print(f"release={host['release']}\npinned={str(pinned).lower()}")


def pin(out):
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
    rustc = gate.host_rustc(release)
    p = ROOT / 'rust-toolchain.toml'
    p.write_text(set_toolchain(p.read_text(), rustc))
    run('rustup', 'toolchain', 'install', '--no-self-update')
    run('cargo', 'update', '-p', 'ocs_plugin_api')
    ours = tomllib.loads((ROOT / 'Cargo.lock').read_text())['package']
    for args in codec_updates(ours, host['host_lock']['package']):
        run('cargo', 'update', *args)
    gate.check(ROOT, revision, host['host_lock'], api, rustc)

    version = run('bash', 'scripts/version.sh').strip()
    previous = json.loads(run('gh', 'api', f'repos/{REPO}/releases/latest'))['tag_name']
    changes = merged_changes(run('git', 'log', '--first-parent', '--format=%s%x1f%b%x1e', f'{previous}..HEAD'))
    readme = ROOT / 'README.md'
    readme.write_text(set_readme(readme.read_text(), release, api, version))
    notes = ROOT / 'RELEASE_NOTES.md'
    notes.write_text(set_notes(notes.read_text(), notes_entry(version, release, api, old_release, previous, changes), release, api))

    lock_lines = [f"- {p['name']} {p['version']} from `{p.get('source', '')}`" for p in host['host_lock']['package'] if p['name'] in gate.CODEC]
    body = '\n'.join([
        f'Open CAD Studio released {release} (plugin API {api}) at `{revision[:12]}`. Its wire-schema check refuses '
        f'plugins built for {old_release or old[:12]}, so this pull request pins both plugins to it and makes main a '
        f'release: once it merges, `release-tag.yml` tags v{version} and starts the release.', '',
        '## What changes',
        f'- `ocs_plugin_api` in `Cargo.toml` and `civiel/Cargo.toml` → `{revision}`; `api_version = {api}` in both `plugin.toml` files.',
        '- `Cargo.lock`: `cargo update -p ocs_plugin_api`, with the codec packages that feed the wire schema moved to the host\'s lockfile:',
        *[f'  {l}' for l in lock_lines],
        f'- `rust-toolchain.toml` → the compiler that built the host, `{rustc}`: the host loads no plugin built with another.',
        '- `wire_schema` in both `plugin.toml` files: the hash this build reports (see Checked), which the host reads before it offers or loads a plugin.',
        f'- Version {version} (`scripts/version.sh`), a release-notes entry, the README badges, pin sentence and download table.',
        '',
        api_changes(old, revision, old_api, api),
        '## Checked', ''])
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    (out / 'result.json').write_text(json.dumps({'release': release, 'api': api, 'version': version, 'body': body}))
    print(f'release={release}\napi={api}\nversion={version}')


def ahead():
    host = gate.host_at('HEAD')
    print(f"revision={host['revision']}\napi={host['api_version']}", flush=True)
    for name in ('Cargo.toml', 'civiel/Cargo.toml'):
        p = ROOT / name
        p.write_text(sub1(r'^(ocs_plugin_api = \{.*\brev = ")[0-9a-f]{40}"', rf'\g<1>{host["revision"]}"', p.read_text(), name))
    run('cargo', 'update', '-p', 'ocs_plugin_api')
    ours = tomllib.loads((ROOT / 'Cargo.lock').read_text())['package']
    for args in codec_updates(ours, host['host_lock']['package']):
        run('cargo', 'update', *args)


def schema():
    proc = subprocess.run(['cargo', 'test', '--lib', '--locked', '-p', 'open-infra', 'released_host_wire_schema'],
                          cwd=ROOT, capture_output=True, text=True)
    if proc.returncode == 0:
        print('The wire-schema hash in plugin.toml already matches this build')
        return
    digest = reported_schema(proc.stdout + proc.stderr)
    if not digest:
        sys.stderr.write(proc.stdout[-4000:] + proc.stderr[-8000:])
        sys.exit('The wire-schema test did not report a hash (build failure?)')
    for name in ('plugin.toml', 'civiel/plugin.toml'):
        p = ROOT / name
        p.write_text(set_schema(p.read_text(), digest))
    print(f'The wire schema of this build is {digest}')


def package(out, log, build, tests):
    out = Path(out)
    changed = run('git', 'diff', '--name-only').split()
    if stray := sorted(set(changed) - set(ALLOWED)):
        sys.exit(f'The pin changed files outside the allow-list: {stray}')
    for name in changed:
        dest = out / 'files' / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes((ROOT / name).read_bytes())
    text = Path(log).read_text(errors='replace') if Path(log).exists() else ''
    result = json.loads((out / 'result.json').read_text())
    schema_line = next((l for l in text.splitlines() if 'wire schema' in l or 'wire-schema' in l), '')
    result.update(build=build == 'success', tests=tests == 'success', schema=schema_line[:300],
                  failure='' if build == tests == 'success' else failure_summary(text))
    (out / 'result.json').write_text(json.dumps(result))


def validate(out):
    out = Path(out)
    found = sorted(p for p in out.rglob('*') if p.is_file() or p.is_symlink())
    allowed = {out / 'result.json'} | {out / 'files' / n for n in ALLOWED}
    if bad := [str(p.relative_to(out)) for p in found if p not in allowed or p.is_symlink()]:
        raise ValueError(f'Not allowed in the pin: {bad}')
    if big := [str(p.relative_to(out)) for p in found if p.stat().st_size > MAX_FILE]:
        raise ValueError(f'Too large: {big}')
    result = json.loads((out / 'result.json').read_text(encoding='utf-8'))
    if not isinstance(result, dict) or set(result) != set(FIELDS):
        raise ValueError(f'result.json must have exactly the fields {sorted(FIELDS)}')
    if bad := [k for k, ok in FIELDS.items() if not ok(result[k])]:
        raise ValueError(f'result.json: invalid {bad}')
    files = {str(p.relative_to(out / 'files')): p.read_text(encoding='utf-8') for p in found if p != out / 'result.json'}
    if not files:
        raise ValueError('The pin changes no file')
    return result, files


def pr_text(result, run_url):
    title = (f"Pin both plugins to Open CAD Studio {result['release']} (API {result['api']}), "
             f"version {result['version']}")
    ok = result['build'] and result['tests']
    if ok:
        checks = [
            f"- `pin_host.py` ran the check of `scripts/check_host_api.py` on the result, and the publishing job ran it "
            f"again: both plugins match {result['release']}, including the locked codec sources and the host's compiler.",
            f"- {result['schema']}.",
            '- `cargo test --lib --tests --locked -p open-infra -p nlcspp`, `cargo test --lib --locked -p open-infra-civiel` '
            f'and `tests.test_host_api` pass in [the run that opened this]({run_url}). The full CI runs on this pull request.']
    else:
        checks = [f"**The plugins do not build or pass their tests against {result['release']}.** "
                  f'The pin itself is done; what fails needs a person. From [the run that opened this]({run_url}):',
                  '', result['failure']]
    by_hand = [
        '', '', '## Before you mark this ready', '',
        'This stays a draft until somebody has checked, on the released host and not on a build of its source:', '',
        f"- [ ] {result['release']} loads both add-ons built from this branch, and a command of each works.",
        '- [ ] Writing object data (`WriteRecord`) takes no longer than on the host main is pinned to now: the same '
        'drawing with some thousands of objects, both times here.',
        '- [ ] The release notes name what main merged since this opened.', '',
        f"Until this merges, {result['release']} refuses the add-ons already released when its wire schema differs. "
        'Main keeps its checks and can still release for the host it is pinned to.']
    body = result['body'] + '\n'.join(checks + by_hand) + '\n\nOpened by `.github/workflows/host-pin.yml`.\n'
    return title, body


def apply(out, body_path):
    result, files = validate(out)
    for name, text in files.items():
        (ROOT / name).write_text(text, encoding='utf-8')
    host = gate.latest_host()
    if host['release'] != result['release']:
        sys.exit(f"The pin is for {result['release']}, but the latest host release is {host['release']}")
    gate.check(ROOT, host['revision'], host['host_lock'], host['api_version'], gate.host_rustc(host['release']))
    version = tomllib.loads((ROOT / 'Cargo.toml').read_text())['package']['version']
    if version != result['version']:
        sys.exit(f"Cargo.toml has version {version}, the pin says {result['version']}")
    run_url = f"{os.environ.get('GITHUB_SERVER_URL', 'https://github.com')}/{REPO}/actions/runs/{os.environ.get('GITHUB_RUN_ID', '')}"
    title, body = pr_text(result, run_url)
    Path(body_path).write_text(body)
    print(f"title={title}\nbranch=host-pin/{result['release']}")


def main():
    cmd, *args = sys.argv[1:] or ['']
    if cmd == 'status':
        status()
    elif cmd == 'pin' and len(args) == 1:
        pin(args[0])
    elif cmd == 'ahead':
        ahead()
    elif cmd == 'schema':
        schema()
    elif cmd == 'package' and len(args) == 4:
        package(*args)
    elif cmd == 'apply' and len(args) == 2:
        apply(*args)
    else:
        sys.exit(__doc__)


if __name__ == '__main__':
    main()
