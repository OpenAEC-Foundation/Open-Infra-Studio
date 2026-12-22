#!/usr/bin/env python3
import base64
import json
import re
from pathlib import Path
import subprocess
import sys
import tomllib
import urllib.request

HOST = 'HakanSeven12/OpenCADStudio'
REPO = 'OpenAEC-Foundation/Open-Infra-Studio'
CODEC = ('opencaddocument', 'acadrust', 'serde-reflection')
BINARY = '-windows-x86_64-portable.exe'
TYPE_NAMES = 'crates/ocs_model/src/entities/names.rs'
QUERIED = re.compile(r'"type": "([A-Z0-9_]+)"|for \(?kind\b.*')
VERSION_INFO = re.compile(rb'\{"acadrust_source":"[^"]*"[^{}]{0,800}?"rustc_version":"([^"]+)"[^{}]{0,200}\}')


def gh(path, repo=HOST):
    return json.loads(subprocess.check_output(['gh', 'api', f'repos/{repo}/{path}']))


def toolchain(root):
    return tomllib.loads((root / 'rust-toolchain.toml').read_text())['toolchain']['channel']


def check(root, revision, host_lock, api_version, rustc):
    if rustc.split()[1:2] != [toolchain(root)]:
        raise ValueError(f'rust-toolchain.toml: channel must be the host compiler, {rustc}')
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


def check_types(root, host_names):
    for path in sorted((root / 'src').rglob('*.rs')):
        for query in QUERIED.finditer(path.read_text()):
            for name in [query[1]] if query[1] else re.findall(r'"([A-Z0-9_]+)"', query[0]):
                if name not in host_names:
                    raise ValueError(f'{path.relative_to(root)}: the host has no entity type {name}')


def version_info(chunks):
    tail = b''
    for chunk in chunks:
        tail = tail[-2048:] + chunk
        if m := VERSION_INFO.search(tail):
            return json.loads(m[0])
    raise ValueError('The host binary embeds no plugin version info')


def host_rustc(release):
    assets = gh(f'releases/tags/{release}')['assets']
    url = next(a['browser_download_url'] for a in assets if a['name'].endswith(BINARY))
    with urllib.request.urlopen(url, timeout=120) as response:
        return version_info(iter(lambda: response.read(1 << 20), b''))['rustc_version']


def host_types(ref):
    source = gh(f'contents/{TYPE_NAMES}?ref={ref}')['content']
    return set(re.findall(r'=> "([A-Z0-9_]+)"', base64.b64decode(source).decode()))


def host_at(ref):
    revision = gh(f'commits/{ref}')['sha']
    content = gh(f'contents/Cargo.lock?ref={revision}')['content']
    host_lock = tomllib.loads(base64.b64decode(content).decode())
    source = gh(f'contents/crates/ocs_plugin_api/src/manifest.rs?ref={revision}')['content']
    source = base64.b64decode(source).decode()
    api_version = int(re.search(r'^pub const API_VERSION: u32 = (\d+);$', source, re.M)[1])
    return {'revision': revision, 'host_lock': host_lock, 'api_version': api_version}


def latest_host():
    release = gh('releases/latest')['tag_name']
    return {'release': release, **host_at(release)}


def version_and_pin(cargo_toml):
    manifest = tomllib.loads(cargo_toml)
    return manifest['package']['version'], manifest['dependencies']['ocs_plugin_api']['rev']


def numbers(version):
    return tuple(map(int, version.split('.')))


def newest_release():
    tags = [ref['ref'].removeprefix('refs/tags/v') for ref in gh('git/matching-refs/tags/v', REPO)]
    newest = max((tag for tag in tags if re.fullmatch(r'\d+\.\d+\.\d+', tag)), key=numbers)
    source = gh(f'contents/Cargo.toml?ref=v{newest}', REPO)['content']
    return version_and_pin(base64.b64decode(source).decode())


def check_version(root, newest, newest_pin):
    version, pin = version_and_pin((root / 'Cargo.toml').read_text())
    if numbers(version) < numbers(newest) or (version == newest and pin != newest_pin):
        raise ValueError(f'Cargo.toml: v{newest} is already released, so {version} cannot be the release for this host. '
                         'Run scripts/version.sh and put the number it prints in README.md and RELEASE_NOTES.md')


def pinned_host(root):
    _, revision = version_and_pin((root / 'Cargo.toml').read_text())
    for release in gh('releases?per_page=100'):
        tag = release['tag_name']
        if not release['prerelease'] and gh(f'commits/{tag}')['sha'] == revision:
            return {'release': tag, **host_at(tag)}
    raise ValueError(f'Cargo.toml: {revision} is not a released host')


def main():
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent
    check_version(root, *newest_release())
    host = pinned_host(root)
    rustc = host_rustc(host['release'])
    check(root, host['revision'], host['host_lock'], host['api_version'], rustc)
    check_types(root, host_types(host['revision']))
    print(f"Both plugins match {host['release']} ({host['revision']}), including locked codec sources and {rustc}")

if __name__ == '__main__':
    main()
