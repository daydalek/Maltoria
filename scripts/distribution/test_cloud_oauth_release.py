import importlib.util
from pathlib import Path
import unittest


spec = importlib.util.spec_from_file_location(
    "cloud_oauth_release", Path(__file__).with_name("check-cloud-oauth-release.py")
)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


class CloudOAuthReleaseTests(unittest.TestCase):
    def test_requires_credentials_only_for_promotable_official_runs(self):
        self.assertTrue(gate.required("daydalek/Maltoria", "refs/tags/v0.12.0", "push"))
        self.assertTrue(gate.required("daydalek/Maltoria", "refs/heads/main", "workflow_dispatch"))
        self.assertFalse(gate.required("daydalek/Maltoria", "refs/heads/main", "push"))
        self.assertFalse(gate.required("daydalek/Maltoria", "refs/heads/feature/cloud", "workflow_dispatch"))
        self.assertFalse(gate.required("someone/Maltoria", "refs/tags/v0.12.0", "push"))

    def test_separate_supported_registrations_are_required(self):
        env = dict(zip(
            gate.GOOGLE_IDS + gate.GOOGLE_SECRETS + gate.MS_IDS,
            ("backup.apps.googleusercontent.com", "archive.apps.googleusercontent.com",
             "desktop_backup_value", "desktop_archive_value",
             "26000ce1-4a19-4fd9-ae19-18ac8a3cf934", "9872a64f-d37b-4ed2-8d94-eeed7b34bbe0")
        ))
        self.assertEqual(gate.errors(env), [])
        env[gate.GOOGLE_IDS[1]] = env[gate.GOOGLE_IDS[0]]
        env[gate.MS_IDS[1]] = ""
        self.assertEqual(len(gate.errors(env)), 2)
        self.assertNotIn(env[gate.GOOGLE_SECRETS[0]], repr(gate.errors(env)))

    def test_no_partial_or_whitespace_config_passes(self):
        self.assertEqual(len(gate.errors({})), 6)
        self.assertFalse(gate.canonical_uuid("00000000-0000-0000-0000-000000000000"))
        self.assertFalse(gate.canonical_uuid(" 26000ce1-4a19-4fd9-ae19-18ac8a3cf934"))
