"""The BGT mutation end-to-end test installs both plugins as scripts/install.sh does (#182)."""
import os
import platform
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tests' / 'e2e'))

import bgt_mutatie_e2e  # noqa: E402


@unittest.skipUnless(platform.system() == 'Linux', 'the e2e test runs on Linux')
class BgtMutatieInstallTest(unittest.TestCase):
    def test_setup_stamps_the_git_acadrust_of_the_lockfile(self):
        lock = tomllib.loads((ROOT / 'Cargo.lock').read_text(encoding='utf-8'))
        git = [p['source'] for p in lock['package'] if p['name'] == 'acadrust' and p.get('source', '').startswith('git+')]
        self.assertEqual(len(git), 1)
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            # Both libraries already built; the build itself is not under test.
            bin_dir = tmp / 'bin'
            bin_dir.mkdir()
            (bin_dir / 'cargo').write_text('#!/bin/sh\nexit 0\n')
            (bin_dir / 'cargo').chmod(0o755)
            release = tmp / 'target' / 'release'
            release.mkdir(parents=True)
            for lib in ('libopen_infra.so', 'libopen_infra_civiel.so'):
                (release / lib).write_bytes(b'')
            env = {'PATH': f"{bin_dir}{os.pathsep}{os.environ['PATH']}", 'CARGO_TARGET_DIR': str(tmp / 'target')}
            with mock.patch.dict(os.environ, env):
                bgt_mutatie_e2e.install(tmp / 'cfg')
            for pid in ('openaec.open-infra', 'openaec.open-infra-civiel'):
                toml = tomllib.loads((tmp / 'cfg' / 'OpenCADStudio' / 'plugins' / pid / 'plugin.toml').read_text(encoding='utf-8'))
                self.assertEqual(toml['opencad']['acadrust_source'], git[0], pid)


if __name__ == '__main__':
    unittest.main()
