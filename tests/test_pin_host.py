"""The edits scripts/pin_host.py makes, on the repository's own files; no network."""
import copy
import importlib.util
from pathlib import Path
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('pin_host', ROOT / 'scripts/pin_host.py')
pin = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pin)
NEW = 'c' * 40


def read(name):
    return (ROOT / name).read_text()


class EditsTest(unittest.TestCase):
    def test_manifests(self):
        for name in ('Cargo.toml', 'civiel/Cargo.toml'):
            with self.subTest(name=name):
                text = pin.set_manifest(read(name), NEW, 'v2099.1', 99, name)
                self.assertEqual(tomllib.loads(text)['dependencies']['ocs_plugin_api']['rev'], NEW)
                self.assertIn('API 99', text)
        self.assertEqual(pin.old_pin(pin.set_manifest(read('Cargo.toml'), NEW, 'v2099.1', 99, 'Cargo.toml')), ('v2099.1', 99))

    def test_plugin_tomls(self):
        for name in ('plugin.toml', 'civiel/plugin.toml'):
            with self.subTest(name=name):
                text = pin.set_plugin_toml(read(name), 99, name)
                self.assertEqual(tomllib.loads(text)['opencad']['api_version'], 99)

    def test_readme(self):
        text = pin.set_readme(read('README.md'), 'v2099.1', 99, '2099.2.0')
        self.assertIn('Open%20CAD%20Studio-v2099.1-', text)
        self.assertIn('plugin%20API-99-', text)
        self.assertIn('to the Open CAD Studio v2099.1 release tag', text)
        table = text.split('| --- | --- |\n', 1)[1]
        self.assertTrue(table.startswith('| v2099.1 (API 99) | [v2099.2.0](https://github.com/'), table[:120])

    def test_release_notes(self):
        entry = pin.notes_entry('2099.2.0', 'v2099.1', 99, 'v2099.0', 'v2099.1.0', [(7, 'A fix')])
        text = pin.set_notes(read('RELEASE_NOTES.md'), entry, 'v2099.1', 99)
        self.assertTrue(text.startswith('**New in 2099.2.0 — Open CAD Studio v2099.1**\n\n- **Requires Open CAD Studio v2099.1'))
        self.assertIn('download [Open Infra Studio v2099.1.0](', text)
        self.assertIn('- A fix (#7).\n\n**New in', text)
        self.assertIn('for **Open CAD Studio v2099.1** (plugin API 99)', text)
        self.assertIn('Update Open CAD Studio to [v2099.1](https://github.com/HakanSeven12/OpenCADStudio/releases/tag/v2099.1)', text)

    def test_schema(self):
        text = pin.set_schema_comment(pin.set_schema(read('src/lib.rs'), '0123456789abcdef'), 'v2099.1', NEW)
        self.assertIn('wire_schema(), "0123456789abcdef");', text)
        self.assertIn('// OCS v2099.1, revision cccccccccccc;', text)

    def test_moved_line_fails_loudly(self):
        with self.assertRaisesRegex(ValueError, 'plugin.toml'):
            pin.set_plugin_toml('[opencad]\n', 99, 'plugin.toml')


class ParseTest(unittest.TestCase):
    def test_reported_schema(self):
        out = ('thread \'released_host_wire_schema\' panicked at src/lib.rs:1505:5:\n'
               'assertion `left == right` failed\n  left: "41d34bfbff82b9d1"\n right: "881bf427fc05e972"\n')
        self.assertEqual(pin.reported_schema(out), '41d34bfbff82b9d1')
        self.assertIsNone(pin.reported_schema('error[E0599]: no method named `x`'))

    def test_merged_changes(self):
        log = ('Merge pull request #12 from o/b\x1fFix the thing\n\x1e\n'
               'Release 2099.1.0 (#13)\x1f\x1e\n'
               'Direct commit\x1fbody\x1e\n')
        self.assertEqual(pin.merged_changes(log), [(13, 'Release 2099.1.0'), (12, 'Fix the thing')])

    def test_failure_summary(self):
        log = 'Compiling x\nerror[E0308]: mismatched types\n  --> src/a.rs:1\ntest a::b ... FAILED\nok\n'
        text = pin.failure_summary(log)
        self.assertIn('error[E0308]: mismatched types', text)
        self.assertIn('test a::b ... FAILED', text)
        self.assertTrue(text.startswith('```text\n') and text.endswith('```\n'))


class LockTest(unittest.TestCase):
    def setUp(self):
        self.ours = tomllib.loads(read('Cargo.lock'))['package']
        acadrust = next(d for p in self.ours if p['name'] == 'opencaddocument' for d in p['dependencies']
                        if d.split()[0] == 'acadrust')
        self.host = [p for p in self.ours if p['name'] in ('opencaddocument', 'serde-reflection') or
                     (p['name'] == 'acadrust' and acadrust in ('acadrust', f"acadrust {p['version']}"))]

    def test_matching_lock_needs_nothing(self):
        self.assertEqual(pin.codec_updates(self.ours, self.host), [])

    def test_moves_git_and_registry_packages(self):
        host = copy.deepcopy(self.host)
        for p in host:
            if p['name'] == 'acadrust':
                git_version = p['version']
                p['source'] = p['source'].split('?')[0] + '?rev=' + 'd' * 40 + '#' + 'd' * 40
            if p['name'] == 'serde-reflection':
                registry_version = p['version']
                p['version'] = '9.9.9'
        self.assertEqual(pin.codec_updates(self.ours, host), [
            ['-p', f'acadrust@{git_version}', '--precise', 'd' * 40],
            ['-p', f'serde-reflection@{registry_version}', '--precise', '9.9.9'],
        ])

    def test_unknown_host_lock(self):
        with self.assertRaisesRegex(ValueError, 'opencaddocument'):
            pin.codec_updates(self.ours, [p for p in self.host if p['name'] != 'opencaddocument'])


class CrateDiffTest(unittest.TestCase):
    def test_table_and_patches(self):
        texts = {'src/manifest.rs': ('pub const API_VERSION: u32 = 28;\n', 'pub const API_VERSION: u32 = 33;\n'),
                 'src/widget.rs': ('', 'pub struct Widget;\n')}
        text = pin.crate_diff(texts, 'a' * 40, 'b' * 40, 28, 33)
        self.assertIn('plugin API 28 → 33', text)
        self.assertIn('| `src/manifest.rs` | modified | 1 | 1 |', text)
        self.assertIn('| `src/widget.rs` | added | 1 | 0 |', text)
        self.assertIn('+pub const API_VERSION: u32 = 33;', text)

    def test_budget(self):
        texts = {'src/big.rs': ('', 'x\n' * 40000), 'src/manifest.rs': ('a\n', 'b\n')}
        text = pin.crate_diff(texts, 'a' * 40, 'b' * 40, 1, 2)
        self.assertIn('-a\n+b', text)
        self.assertIn('Not shown here (over the size limit of this body): `src/big.rs`', text)

    def test_unchanged(self):
        self.assertIn('did not change', pin.crate_diff({}, 'a' * 40, 'b' * 40, 1, 1))


if __name__ == '__main__':
    unittest.main()
