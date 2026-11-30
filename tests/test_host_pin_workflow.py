"""host-pin.yml: failures stay failures, a failed build opens a draft, a failed pin
reaches the issue job, and the write token never meets the build. Stubbed commands, no network."""
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = (ROOT / '.github/workflows/host-pin.yml').read_text(encoding='utf-8')
spec = importlib.util.spec_from_file_location('pin_host', ROOT / 'scripts/pin_host.py')
pin = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pin)


def job(name):
    return re.search(rf'(?ms)^  {name}:\n(.*?)(?=^  \w+:\n|\Z)', WORKFLOW.split('\njobs:\n', 1)[1])[1]


def step(name):
    text = re.search(rf'(?ms)^      - name: {re.escape(name)}\n(.*?)(?=^      - |^  \w+:\n|\Z)', WORKFLOW)[1]
    if '        run: |\n' in text:
        return text, textwrap.dedent(text.split('        run: |\n', 1)[1])
    return text, re.search(r'(?m)^        run: (.*)$', text)[1]


def run_failing(script):
    """The step script as GitHub runs `shell: bash`, with python3 and cargo that fail."""
    with tempfile.TemporaryDirectory() as folder:
        for tool in ('python3', 'cargo'):
            p = Path(folder) / tool
            p.write_text('#!/bin/sh\necho "error: stubbed failure"\nexit 1\n')
            p.chmod(0o755)
        env = dict(os.environ, PATH=f'{folder}:{os.environ["PATH"]}', RUNNER_TEMP=folder,
                   GITHUB_OUTPUT=f'{folder}/output')
        return subprocess.run(['bash', '--noprofile', '--norc', '-eo', 'pipefail', '-c', script],
                              env=env, capture_output=True, text=True).returncode


class ShellTest(unittest.TestCase):
    def test_bash_with_pipefail_everywhere(self):
        self.assertIn('defaults:\n  run:\n    shell: bash\n', WORKFLOW)
        self.assertNotIn('        shell:', WORKFLOW)

    def test_failures_through_tee_fail_the_step(self):
        for name in ('Look for a new Open CAD Studio release',
                     'Pin both plugins, set the version, write release notes and the PR body',
                     'Wire-schema hash of this build', 'Tests against the new host',
                     'Check the hand-over and apply it'):
            with self.subTest(name=name):
                self.assertNotEqual(run_failing(step(name)[1]), 0)


class FlowTest(unittest.TestCase):
    def test_build_and_tests_may_fail_the_pin_may_not(self):
        for name in ('Wire-schema hash of this build', 'Tests against the new host'):
            self.assertIn('continue-on-error: true', step(name)[0])
        for name in ('Pin both plugins, set the version, write release notes and the PR body',
                     'Hand over the changed files and the outcomes'):
            self.assertNotIn('continue-on-error', step(name)[0])
        handover = step('Hand over the changed files and the outcomes')[0]
        self.assertIn("if: steps.pin.outcome == 'success'", handover)
        self.assertIn('BUILD: ${{ steps.schema.outcome }}', handover)
        self.assertIn('TESTS: ${{ steps.tests.outcome }}', handover)

    def test_failed_pin_reaches_the_issue_job(self):
        self.assertIn("if: needs.build.outputs.packaged == 'true'", job('publish'))
        self.assertIn("packaged: ${{ steps.package.outcome == 'success' }}", job('build'))
        issue = job('issue')
        self.assertIn('needs: [build, publish]', issue)
        self.assertIn("if: failure() && needs.build.outputs.release != ''", issue)
        self.assertIn('gh issue create', issue)

    def test_failed_build_opens_a_draft(self):
        with tempfile.TemporaryDirectory() as folder:
            root, out = Path(folder) / 'repo', Path(folder) / 'pin'
            (root / 'civiel').mkdir(parents=True)
            (root / 'Cargo.toml').write_text('[package]\nversion = "2099.2.0"\n')
            (root / 'civiel/plugin.toml').write_text('api_version = 99\n')
            out.mkdir()
            (out / 'result.json').write_text(json.dumps(
                {'release': 'v2099.1', 'api': 99, 'version': '2099.2.0', 'body': 'Body\n\n## Checked\n'}))
            log = Path(folder) / 'build.log'
            log.write_text('error[E0308]: mismatched types\n')
            saved = pin.ROOT, pin.run
            pin.ROOT, pin.run = root, lambda *cmd: 'Cargo.toml\nciviel/plugin.toml\n'
            try:
                pin.package(out, log, 'failure', 'skipped')
            finally:
                pin.ROOT, pin.run = saved
            result, files = pin.validate(out)
            self.assertEqual(sorted(files), ['Cargo.toml', 'civiel/plugin.toml'])
            title, body, draft = pin.pr_text(result, 'https://run')
            self.assertTrue(draft)
            self.assertIn('so this pull request is a draft', body)
            self.assertIn('error[E0308]: mismatched types', body)
            self.assertEqual(title, 'Pin both plugins to Open CAD Studio v2099.1 (API 99), version 2099.2.0')
            result.update(build=True, tests=True)
            self.assertFalse(pin.pr_text(result, 'https://run')[2])


class TokenTest(unittest.TestCase):
    def test_build_job_has_no_secret_and_cannot_write(self):
        build = job('build')
        self.assertNotIn('secrets.', build)
        self.assertIn('permissions:\n      contents: read\n', build)
        self.assertIn('permissions: {}', WORKFLOW)
        self.assertEqual(WORKFLOW.count('secrets.'), job('publish').count('secrets.'))
        self.assertIn('secrets.HOST_PIN_TOKEN', job('publish'))

    def test_publish_starts_from_a_fresh_checkout(self):
        publish = job('publish')
        self.assertIn('actions/checkout@', publish)
        self.assertNotIn('cargo ', publish)
        self.assertLess(publish.index('pin_host.py apply'), publish.index('api_commit.py'))


class ValidateTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.out = Path(self.tmp.name)
        (self.out / 'files/src').mkdir(parents=True)
        (self.out / 'files/src/lib.rs').write_text('fn main() {}\n')
        self.result = {'release': 'v2099.1', 'api': 99, 'version': '2099.2.0', 'body': 'b', 'build': True,
                       'tests': True, 'schema': 'The wire schema of this build is 0123456789abcdef', 'failure': ''}
        self.write()

    def write(self):
        (self.out / 'result.json').write_text(json.dumps(self.result))

    def test_valid(self):
        result, files = pin.validate(self.out)
        self.assertEqual(files, {'src/lib.rs': 'fn main() {}\n'})
        self.assertEqual(result, self.result)

    def test_rejects_other_paths(self):
        for name in ('files/scripts/api_commit.py', 'files/.github/workflows/x.yml', 'extra.txt'):
            with self.subTest(name=name):
                p = self.out / name
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text('x')
                with self.assertRaisesRegex(ValueError, 'Not allowed'):
                    pin.validate(self.out)
                p.unlink()

    def test_rejects_symlinks(self):
        (self.out / 'files/README.md').symlink_to('/etc/hostname')
        with self.assertRaisesRegex(ValueError, 'Not allowed'):
            pin.validate(self.out)

    def test_rejects_large_files(self):
        (self.out / 'files/Cargo.lock').write_text('x' * (pin.MAX_FILE + 1))
        with self.assertRaisesRegex(ValueError, 'Too large'):
            pin.validate(self.out)

    def test_rejects_bad_fields(self):
        for key, value in (('release', 'v1;rm -rf /'), ('release', 'v2099.1\nx=y'), ('api', '99'),
                           ('version', '2099.02.0'), ('build', 'true'), ('body', 'x' * 60001)):
            with self.subTest(key=key, value=value[:20] if isinstance(value, str) else value):
                self.result = dict(self.result, **{key: value})
                self.write()
                with self.assertRaisesRegex(ValueError, 'invalid'):
                    pin.validate(self.out)
        self.result = {k: v for k, v in self.result.items() if k != 'failure'}
        self.write()
        with self.assertRaisesRegex(ValueError, 'exactly the fields'):
            pin.validate(self.out)


if __name__ == '__main__':
    unittest.main()
