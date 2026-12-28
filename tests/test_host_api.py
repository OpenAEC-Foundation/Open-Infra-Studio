import importlib.util
from pathlib import Path
import shutil
import tempfile
import tomllib
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('host_api', ROOT / 'scripts/check_host_api.py')
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)
REV = tomllib.loads((ROOT / 'Cargo.toml').read_text())['dependencies']['ocs_plugin_api']['rev']
API = tomllib.loads((ROOT / 'plugin.toml').read_text())['opencad']['api_version']
LOCK = tomllib.loads((ROOT / 'Cargo.lock').read_text())['package']
RUSTC = f"rustc {tomllib.loads((ROOT / 'rust-toolchain.toml').read_text())['toolchain']['channel']} (20ddd0171 2026-11-25)"
CODEC_ACADRUST = next(d for p in LOCK if p['name'] == 'opencaddocument'
                      for d in p['dependencies'] if d.split()[0] == 'acadrust')


class HostApiTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for name in ('Cargo.toml', 'civiel/Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'plugin.toml', 'civiel/plugin.toml'):
            dest = self.root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, dest)
        self.host = {'package': [p for p in LOCK if p['name'] in
                     ('opencaddocument', 'serde-reflection') or
                     (p['name'] == 'acadrust' and CODEC_ACADRUST in ('acadrust', f"acadrust {p['version']}"))]}

    def test_matching(self):
        gate.check(self.root, REV, self.host, API, RUSTC)

    def test_host_built_with_another_compiler(self):
        with self.assertRaisesRegex(ValueError, 'rust-toolchain.toml'):
            gate.check(self.root, REV, self.host, API, 'rustc 1.2.3 (0123456789 2026-01-01)')

    def test_new_host_release(self):
        with self.assertRaisesRegex(ValueError, 'Cargo.toml'):
            gate.check(self.root, 'a' * 40, self.host, API, RUSTC)

    def test_either_plugin_pin(self):
        for name in ('Cargo.toml', 'civiel/Cargo.toml'):
            with self.subTest(name=name):
                p = self.root / name
                original = p.read_text()
                p.write_text(original.replace(REV, 'b' * 40))
                with self.assertRaisesRegex(ValueError, name):
                    gate.check(self.root, REV, self.host, API, RUSTC)
                p.write_text(original)

    def test_stale_lock(self):
        p = self.root / 'Cargo.lock'
        p.write_text(p.read_text().replace(REV, 'b' * 40))
        with self.assertRaisesRegex(ValueError, 'resolved ocs_plugin_api'):
            gate.check(self.root, REV, self.host, API, RUSTC)

    def test_transitive_drift(self):
        for package in self.host['package']:
            with self.subTest(name=package['name']):
                original = package['source']
                package['source'] = original + '-changed'
                with self.assertRaisesRegex(ValueError, package['name']):
                    gate.check(self.root, REV, self.host, API, RUSTC)
                package['source'] = original

    def test_either_manifest_api(self):
        for name in ('plugin.toml', 'civiel/plugin.toml'):
            with self.subTest(name=name):
                p = self.root / name
                original = p.read_text()
                p.write_text(original.replace(f'api_version = {API}', 'api_version = 14'))
                with self.assertRaisesRegex(ValueError, name):
                    gate.check(self.root, REV, self.host, API, RUSTC)
                p.write_text(original)

    def test_main_stays_on_its_host_after_a_newer_release(self):
        commits = {'v2099.2': 'a' * 40, 'v2099.1': REV}
        releases = [{'tag_name': tag, 'prerelease': False} for tag in commits]
        with mock.patch.object(gate, 'gh', lambda path: releases if path.startswith('releases')
                               else {'sha': commits[path.removeprefix('commits/')]}), \
                mock.patch.object(gate, 'host_at', lambda ref: {'revision': commits[ref]}):
            self.assertEqual(gate.pinned_host(self.root), {'release': 'v2099.1', 'revision': REV})
            del releases[1]
            with self.assertRaisesRegex(ValueError, 'not a released host'):
                gate.pinned_host(self.root)
