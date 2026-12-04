"""The end-to-end tests start the Open CAD Studio the plugins are pinned to (VP-1)."""
import os
import re
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tests' / 'e2e'))

import ocs_e2e  # noqa: E402


class DefaultOcsTest(unittest.TestCase):
    def test_the_installed_appimage_of_the_pinned_release_is_chosen(self):
        pinned = re.search(r'Open CAD Studio (v[\d.]+) release tag', (ROOT / 'Cargo.toml').read_text(encoding='utf-8'))[1]
        with tempfile.TemporaryDirectory() as home:
            # As the OpenAEC installer leaves them: an older release next to the pinned one.
            apps = Path(home) / '.local/share/openaec-installer/apps/open-cad-studio'
            apps.mkdir(parents=True)
            for release in ('v2026.44', pinned):
                (apps / f'OpenCADStudio-{release}-linux-x86_64.AppImage').write_bytes(b'')
            with mock.patch.object(Path, 'home', return_value=Path(home)), mock.patch.dict(os.environ, {'PATH': home}):
                self.assertEqual(ocs_e2e.default_ocs(), str(apps / f'OpenCADStudio-{pinned}-linux-x86_64.AppImage'))


if __name__ == '__main__':
    unittest.main()
