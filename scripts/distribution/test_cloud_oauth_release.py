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

    def test_onedrive_is_required_but_google_is_byoc(self):
        env = dict(zip(gate.MS_IDS, (
            "26000ce1-4a19-4fd9-ae19-18ac8a3cf934", "9872a64f-d37b-4ed2-8d94-eeed7b34bbe0"
        )))
        self.assertEqual(gate.errors(env), [])
        env[gate.MS_IDS[1]] = env[gate.MS_IDS[0]].upper()
        self.assertEqual(len(gate.errors(env)), 1)
        env[gate.MS_IDS[1]] = ""
        self.assertEqual(len(gate.errors(env)), 1)
        # Never request, read, or report Google credentials in release checks.
        env["MALTORIA_GOOGLE_ARCHIVE_DESKTOP_SECRET"] = "deprecated-test-fixture"
        self.assertNotIn("Google", repr(gate.errors(env)))
        self.assertNotIn("deprecated-test-fixture", repr(gate.errors(env)))

    def test_packages_do_not_inject_personal_google_clients(self):
        workflows = Path(__file__).resolve().parents[2] / ".github" / "workflows"
        for name in ("CI.yml", "AppRelease.yml", "LinuxDistribution.yml"):
            with self.subTest(name=name):
                workflow = (workflows / name).read_text()
                self.assertNotIn("MALTORIA_GOOGLE_", workflow)
                self.assertIn("scripts/distribution/check-cloud-oauth-release.py", workflow)
                for key in gate.MS_IDS:
                    self.assertIn("vars." + key, workflow)

    def test_no_partial_or_whitespace_onedrive_config_passes(self):
        self.assertEqual(len(gate.errors({})), 2)
        self.assertFalse(gate.canonical_uuid("00000000-0000-0000-0000-000000000000"))
        self.assertFalse(gate.canonical_uuid(" 26000ce1-4a19-4fd9-ae19-18ac8a3cf934"))
