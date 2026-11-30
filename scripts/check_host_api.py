#!/usr/bin/env python3
"""Conservative release gate: both plugins must use the latest released host API.

Equal sources are stricter than equal wire schemas, intentionally: a new host
release requires an explicit pin update and validation before publishing Infra.
Requires Python 3.11+ and gh (GH_TOKEN in Actions); fails closed on API errors.
"""
import json
import re
from pathlib import Path
import subprocess
import sys
import tomllib

HOST = 'HakanSeven12/OpenCADStudio'
# These packages generate the serde type registry hashed by wire_schema().
CODEC = ('opencaddocument', 'acadrust', 'serde-reflection')


def gh(path):
    return json.loads(subprocess.check_output(['gh', 'api', f'repos/{HOST}/{path}']))


def check(root, revision, host_lock, api_version):
    for name in ('Cargo.toml', 'civiel/Cargo.toml'):
        manifest = tomllib.loads((root / name).read_text())
        api = manifest['dependencies']['ocs_plugin_api']
        if api.get('git') != f'https://github.com/{HOST}' or api.get('rev') != revision:
            raise ValueError(f'{name}: pin ocs_plugin_api to released host {revision}')
    for name in ('plugin.toml', 'civiel/plugin.toml'):
        manifest = tomllib.loads((root / name).read_text())
        if manifest['opencad']['api_version'] != api_version:
            raise ValueError(f'{name}: api_version must equal exported API {api_version}')
    packages = tomllib.loads((root / 'Cargo.lock').read_text())['package']
    api = [p for p in packages if p['name'] == 'ocs_plugin_api']
    expected = f'git+https://github.com/{HOST}?rev={revision}#{revision}'
    if len(api) != 1 or api[0].get('source') != expected:
        raise ValueError('Cargo.lock: resolved ocs_plugin_api differs from released host')
    for name in CODEC:
        host = [p for p in host_lock['package'] if p['name'] == name]
        if len(host) != 1:
            raise ValueError(f'Host lockfile: expected one {name}')
        identity = lambda p: (p['version'], p.get('source'), p.get('checksum'))
        if identity(host[0]) not in [identity(p) for p in packages if p['name'] == name]:
            raise ValueError(f'Cargo.lock: {name} differs from released host')


def latest_host():
    """The latest Open CAD Studio release: tag, commit, lockfile and exported API version."""
    import base64
    release = gh('releases/latest')['tag_name']
    revision = gh(f'commits/{release}')['sha']
    content = gh(f'contents/Cargo.lock?ref={revision}')['content']
    host_lock = tomllib.loads(base64.b64decode(content).decode())
    source = gh(f'contents/crates/ocs_plugin_api/src/manifest.rs?ref={revision}')['content']
    source = base64.b64decode(source).decode()
    api_version = int(re.search(r'^pub const API_VERSION: u32 = (\d+);$', source, re.M)[1])
    return {'release': release, 'revision': revision, 'host_lock': host_lock, 'api_version': api_version}


def main():
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent
    host = latest_host()
    check(root, host['revision'], host['host_lock'], host['api_version'])
    print(f"Both plugins match {host['release']} ({host['revision']}), including locked codec sources")

if __name__ == '__main__':
    main()
