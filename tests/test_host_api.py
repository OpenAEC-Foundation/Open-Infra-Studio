"""Exercise the publication gate with the actual manifests and lockfile."""
import importlib.util
from pathlib import Path
import shutil
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('host_api', ROOT / 'scripts/check_host_api.py')
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)
# The pin as committed, so moving it (scripts/pin_host.py) needs no edit here.
REV = tomllib.loads((ROOT / 'Cargo.toml').read_text())['dependencies']['ocs_plugin_api']['rev']
API = tomllib.loads((ROOT / 'plugin.toml').read_text())['opencad']['api_version']
LOCK = tomllib.loads((ROOT / 'Cargo.lock').read_text())['package']
# The acadrust the host's codec uses; Cargo.lock names its version only when
# another acadrust (the registry one Infra uses itself) sits next to it.
CODEC_ACADRUST = next(d for p in LOCK if p['name'] == 'opencaddocument'
                      for d in p['dependencies'] if d.split()[0] == 'acadrust')


class HostApiTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for name in ('Cargo.toml', 'civiel/Cargo.toml', 'Cargo.lock', 'plugin.toml', 'civiel/plugin.toml'):
            dest = self.root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, dest)
        self.host = {'package': [p for p in LOCK if p['name'] in
                     ('opencaddocument', 'serde-reflection') or
                     (p['name'] == 'acadrust' and CODEC_ACADRUST in ('acadrust', f"acadrust {p['version']}"))]}

    def test_matching(self):
        gate.check(self.root, REV, self.host, API)

    def test_new_host_release(self):
        with self.assertRaisesRegex(ValueError, 'Cargo.toml'):
            gate.check(self.root, 'a' * 40, self.host, API)

    def test_either_plugin_pin(self):
        for name in ('Cargo.toml', 'civiel/Cargo.toml'):
            with self.subTest(name=name):
                p = self.root / name
                original = p.read_text()
                p.write_text(original.replace(REV, 'b' * 40))
                with self.assertRaisesRegex(ValueError, name):
                    gate.check(self.root, REV, self.host, API)
                p.write_text(original)

    def test_stale_lock(self):
        p = self.root / 'Cargo.lock'
        p.write_text(p.read_text().replace(REV, 'b' * 40))
        with self.assertRaisesRegex(ValueError, 'resolved ocs_plugin_api'):
            gate.check(self.root, REV, self.host, API)

    def test_transitive_drift(self):
        for package in self.host['package']:
            with self.subTest(name=package['name']):
                original = package['source']
                package['source'] = original + '-changed'
                with self.assertRaisesRegex(ValueError, package['name']):
                    gate.check(self.root, REV, self.host, API)
                package['source'] = original

    def test_either_manifest_api(self):
        for name in ('plugin.toml', 'civiel/plugin.toml'):
            with self.subTest(name=name):
                p = self.root / name
                original = p.read_text()
                p.write_text(original.replace(f'api_version = {API}', 'api_version = 14'))
                with self.assertRaisesRegex(ValueError, name):
                    gate.check(self.root, REV, self.host, API)
                p.write_text(original)
