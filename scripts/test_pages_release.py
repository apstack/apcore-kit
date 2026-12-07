import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from pages_release import (
    ACTIONS_BOT,
    DEPLOYMENT_ENVIRONMENT,
    DEPLOYMENT_TASK,
    PAGES_WORKFLOW,
    RECEIPT,
    RELEASE_WORKFLOW,
    latest_deployed_versions,
    resolve_versions,
    verified_release,
)
from release import NAME, SDK_REGISTRIES, selected_artifacts


REPO = "apstack/apcore-kit"
INITIAL = {sdk: "0.1.0" for sdk in SDK_REGISTRIES}


def receipt(versions, commit):
    return {
        "package": NAME,
        "commit": commit * 40,
        "versions": versions,
        "tags": {sdk: f"kit/{sdk}/v{version}" for sdk, version in versions.items()},
        "files": {
            registry: {filename: "a" * 64 for filename in filenames}
            for registry, filenames in selected_artifacts(versions).items()
        },
        "registries": {SDK_REGISTRIES[sdk]: {"status": "verified"} for sdk in versions},
    }


class PagesReleaseTest(unittest.TestCase):
    def test_automatic_history_carries_forward_unselected_versions(self):
        releases = {
            "100": receipt(INITIAL, "a"),
            "101": receipt({"python": "0.1.1"}, "b"),
            "102": receipt({"rust": "0.1.1"}, "c"),
        }
        history = ["102", "101", "100"]
        with (
            patch("pages_release.verified_release", side_effect=lambda repo, run: releases[run]) as download,
            patch("pages_release.latest_deployed_versions", return_value={}),
            patch("pages_release.recent_receipt_runs", return_value=history),
        ):
            result = resolve_versions(REPO, "101", [])

        self.assertEqual(result["commit"], "b" * 40)
        self.assertEqual(result["selected_versions"], {"python": "0.1.1"})
        self.assertEqual(result["versions"], {**INITIAL, "python": "0.1.1", "rust": "0.1.1"})
        self.assertEqual([call.args[1] for call in download.mock_calls], ["101", "102", "100"])

    def test_single_sdk_patch_can_reuse_explicit_baseline(self):
        baseline = receipt(INITIAL, "a")
        patch_release = receipt({"python": "0.1.1"}, "b")
        with (
            patch("pages_release.verified_release", side_effect=[patch_release, baseline]),
            patch("pages_release.latest_deployed_versions", return_value={}),
            patch("pages_release.recent_receipt_runs") as history,
        ):
            result = resolve_versions(REPO, "101", ["100"])

        self.assertEqual(result["versions"], {**INITIAL, "python": "0.1.1"})
        history.assert_not_called()

    def test_unknown_history_cannot_erase_existing_versions(self):
        with (
            patch("pages_release.verified_release", return_value=receipt({"rust": "0.1.1"}, "b")),
            patch("pages_release.latest_deployed_versions", return_value={}),
            patch("pages_release.recent_receipt_runs", return_value=[]),
            self.assertRaisesRegex(ValueError, "No previously deployed or retained stable release receipt for python, typescript"),
        ):
            resolve_versions(REPO, "101", [])

    def test_deployed_baseline_survives_expired_release_receipts(self):
        with (
            patch("pages_release.verified_release", return_value=receipt({"python": "0.1.1"}, "b")),
            patch("pages_release.latest_deployed_versions", return_value=INITIAL),
            patch("pages_release.recent_receipt_runs") as history,
        ):
            result = resolve_versions(REPO, "101", [])

        self.assertEqual(result["versions"], {**INITIAL, "python": "0.1.1"})
        history.assert_not_called()

    def test_rejects_a_receipt_older_than_the_deployed_sdk(self):
        with (
            patch("pages_release.verified_release", return_value=receipt({"python": "0.1.9"}, "b")),
            patch("pages_release.latest_deployed_versions", return_value={**INITIAL, "python": "0.1.10"}),
            self.assertRaisesRegex(ValueError, "python 0.1.9 is older than the deployed version 0.1.10"),
        ):
            resolve_versions(REPO, "101", [])

    def test_deployment_baseline_requires_matching_workflow_and_bot_success(self):
        payload = {"commit": "a" * 40, "versions": INITIAL, "workflow_run": "97"}
        deployment = {
            "id": 11,
            "environment": DEPLOYMENT_ENVIRONMENT,
            "task": DEPLOYMENT_TASK,
            "creator": {"login": ACTIONS_BOT},
            "sha": payload["commit"],
            "payload": json.dumps(payload),
        }
        run = {
            "path": PAGES_WORKFLOW,
            "event": "workflow_run",
            "conclusion": "success",
            "head_repository": {"full_name": REPO},
        }
        foreign = {**deployment, "id": 13, "creator": {"login": "another-bot"}}
        failed = {**deployment, "id": 12}
        with patch("pages_release.gh_json", side_effect=[
            [foreign, failed, deployment],
            [{"state": "failure", "creator": {"login": ACTIONS_BOT}}],
            [{"state": "success", "creator": {"login": ACTIONS_BOT}}],
            run,
        ]) as api:
            self.assertEqual(latest_deployed_versions(REPO), INITIAL)
        self.assertEqual(
            [call.args[0].split(f"repos/{REPO}/")[1] for call in api.mock_calls],
            [
                f"deployments?environment={DEPLOYMENT_ENVIRONMENT}&task={DEPLOYMENT_TASK}&per_page=100",
                "deployments/12/statuses?per_page=1", "deployments/11/statuses?per_page=1", "actions/runs/97",
            ],
        )

    def test_ignores_receipts_from_other_workflows_before_downloading(self):
        run = {
            "path": ".github/workflows/downstream.yml",
            "event": "workflow_dispatch",
            "conclusion": "success",
            "head_repository": {"full_name": REPO},
        }
        with (
            patch("pages_release.gh_json", return_value=run),
            patch("pages_release.subprocess.run") as download,
            self.assertRaisesRegex(ValueError, "not a successful Surfaces release workflow"),
        ):
            verified_release(REPO, "101")
        download.assert_not_called()

    def test_downloads_exact_artifact_and_rejects_rc_or_extra_registries(self):
        run = {
            "path": RELEASE_WORKFLOW,
            "event": "workflow_dispatch",
            "conclusion": "success",
            "head_repository": {"full_name": REPO},
        }
        stable = receipt({"python": "0.1.1"}, "b")
        with tempfile.TemporaryDirectory() as directory:
            for payload in (
                stable,
                receipt({"python": "0.1.1-rc.1"}, "b"),
                {**stable, "registries": {**stable["registries"], "npm": {"status": "verified"}}},
            ):
                with (
                    self.subTest(payload=payload),
                    patch("pages_release.gh_json", return_value=run),
                    patch("pages_release.TemporaryDirectory") as temp,
                    patch("pages_release.subprocess.run") as download,
                ):
                    temp.return_value.__enter__.return_value = directory
                    (Path(directory) / "receipt.json").write_text(json.dumps(payload))
                    if payload == stable:
                        self.assertEqual(verified_release(REPO, "101"), stable)
                    else:
                        with self.assertRaisesRegex(ValueError, "does not verify stable releases"):
                            verified_release(REPO, "101")
                    download.assert_called_once_with(
                        ["gh", "run", "download", "101", "--repo", REPO, "--name", RECEIPT, "--dir", directory],
                        check=True,
                    )


if __name__ == "__main__":
    unittest.main()
