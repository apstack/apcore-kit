import hashlib
import io
import json
import subprocess
import tarfile
import tempfile
import unittest
import zipfile
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError, URLError

import release


def make_plan(versions, commit="a" * 40):
    tags = {sdk: f"kit/{sdk}/v{version}" for sdk, version in versions.items()}
    return {"package": release.NAME, "commit": commit, "versions": versions, "tags": tags}


def create_manifest(plan):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for names in release.selected_artifacts(plan["versions"]).values():
            for name in names:
                (root / name).write_bytes(name.encode())
        return release.release_manifest(root, plan)


def registry_files(registry, version):
    return {name: name for name in release.artifact_names(version)[registry]}


class ReleaseVerificationTests(unittest.TestCase):
    def setUp(self):
        self.manifest = create_manifest(make_plan({"python": "0.1.1", "rust": "0.1.0", "typescript": "0.1.2"}))

    def test_candidate_filename_follows_each_registry(self):
        names = release.artifact_names("0.1.0-rc.2")
        self.assertEqual(names["pypi"][0], "apcore_kit-0.1.0rc2-py3-none-any.whl")
        self.assertEqual(names["npm"][0], "apcore-kit-0.1.0-rc.2.tgz")

    def test_initial_bridge_candidate_is_valid_for_all_registries(self):
        versions = dict.fromkeys(release.SDK_REGISTRIES, "0.3.0-rc.0")
        manifest = create_manifest(make_plan(versions))
        release.validate_manifest(manifest)
        self.assertIn("apcore_kit-0.3.0rc0-py3-none-any.whl", manifest["files"]["pypi"])
        self.assertIn("apcore-kit-0.3.0-rc.0.tgz", manifest["files"]["npm"])
        self.assertIn("apcore-kit-0.3.0-rc.0.crate", manifest["files"]["crates.io"])
        with self.assertRaises(ValueError):
            release.artifact_names("0.3.0-rc.00")

    def test_python_bridge_lock_requires_exact_core_from_pypi(self):
        digest = f"sha256:{'a' * 64}"
        valid = f'''[[package]]
name = "apcore"
version = "0.35.0rc0"
source = {{ registry = "https://pypi.org/simple" }}
sdist = {{ url = "https://files.pythonhosted.org/packages/apcore-0.35.0rc0.tar.gz", hash = "{digest}" }}
wheels = [
  {{ url = "https://files.pythonhosted.org/packages/apcore-0.35.0rc0-py3-none-any.whl", hash = "{digest}" }},
]
'''
        release.check_bridge_python_lock(valid)
        for invalid in (
            valid.replace("0.35.0rc0", "0.35.0rc1"),
            valid.replace("https://pypi.org/simple", "https://private.example/simple"),
            valid.replace('registry = "https://pypi.org/simple"', 'directory = "../apcore/python"'),
            valid.replace("files.pythonhosted.org", "private.example"),
            valid.replace(digest, "sha256:bad"),
            valid + valid.replace("0.35.0rc0", "0.35.0rc1"),
            valid.split("wheels =", 1)[0],
        ):
            with self.subTest(lock=invalid):
                with self.assertRaisesRegex(ValueError, "apcore 0.35.0rc0 from PyPI"):
                    release.check_bridge_python_lock(invalid)

    def test_candidate_switch_preserves_extras_markers_and_features(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            python = root / "pyproject.toml"
            rust = root / "Cargo.toml"
            python.write_text('''[project]\ndependencies = ["apcore-kit[mcp,a2a]>=0.1.0,<0.2; python_version >= '3.11'"]\n''')
            rust.write_text('[dependencies]\napcore-kit = { version = "0.1", features = ["mcp"] }\n')
            for manifest in (python, rust):
                release.allow_prerelease(manifest, "0.1.0-rc.2")
            self.assertIn("apcore-kit[mcp,a2a]==0.1.0rc2; python_version", python.read_text())
            self.assertIn('version = "=0.1.0-rc.2", features = ["mcp"]', rust.read_text())

    def test_partial_publication_and_retry_are_reported_by_registry(self):
        def download(name):
            if name.endswith(".crate"):
                raise HTTPError(name, 403, "Not published", {}, None)
            if name.endswith(".tgz"):
                raise URLError("Temporary outage")
            return name.encode()

        with patch.object(release, "registry_files", side_effect=registry_files), patch.object(release, "fetch", side_effect=download):
            receipt = release.verify_manifest(self.manifest)
        self.assertEqual(receipt["registries"], {
            "pypi": {"status": "verified"}, "npm": {"status": "unreachable"}, "crates.io": {"status": "missing"},
        })

        with patch.object(release, "registry_files", side_effect=registry_files), patch.object(release, "fetch", side_effect=str.encode):
            receipt = release.verify_manifest(self.manifest)
        self.assertEqual({result["status"] for result in receipt["registries"].values()}, {"verified"})

    def test_upload_recovers_partial_python_release(self):
        wheel, sdist = release.artifact_names("0.1.1")["pypi"]
        with patch.object(release, "registry_files", return_value={wheel: wheel}), patch.object(release, "fetch", side_effect=str.encode):
            self.assertEqual(release.missing_artifacts(self.manifest, "pypi"), [sdist])

    def test_upload_refuses_conflicting_bytes(self):
        with patch.object(release, "registry_files", side_effect=registry_files), patch.object(release, "fetch", return_value=b"conflict"):
            with self.assertRaisesRegex(ValueError, "checksum"):
                release.missing_artifacts(self.manifest, "npm")

    def test_promotion_does_not_move_latest_backwards(self):
        with patch.object(release, "fetch", return_value=b'{"latest":"0.2.0"}'):
            with self.assertRaisesRegex(ValueError, "older"):
                release.check_latest("0.1.2")

    def test_wrong_bytes_block_the_registry_receipt(self):
        name = next(iter(self.manifest["files"]["npm"]))
        self.manifest["files"]["npm"][name] = hashlib.sha256(b"unexpected").hexdigest()
        with patch.object(release, "registry_files", side_effect=registry_files), patch.object(release, "fetch", side_effect=str.encode):
            receipt = release.verify_manifest(self.manifest)
        self.assertEqual(receipt["registries"]["npm"]["status"], "digest-mismatch")

    def test_python_patch_only_contacts_pypi(self):
        manifest = create_manifest(make_plan({"python": "0.1.1"}))
        with patch.object(release, "registry_files", side_effect=registry_files) as files, patch.object(release, "fetch", side_effect=str.encode):
            receipt = release.verify_manifest(manifest)
        files.assert_called_once_with("pypi", "0.1.1")
        self.assertEqual(receipt, {**manifest, "registries": {"pypi": {"status": "verified"}}})

    def test_manifest_rejects_scope_version_and_archive_mismatch_before_network(self):
        manifest = create_manifest(make_plan({"python": "0.1.1"}))
        invalid_manifests = (
            {**manifest, "files": {**manifest["files"], "npm": self.manifest["files"]["npm"]}},
            {**manifest, "versions": {"python": "0.1.0"}},
            {**manifest, "files": {"pypi": {"apcore_kit-0.1.0.tar.gz": "a" * 64}}},
        )
        for invalid in invalid_manifests:
            with self.subTest(invalid=invalid), patch.object(release, "registry_files") as files:
                with self.assertRaises(ValueError):
                    release.verify_manifest(invalid)
                files.assert_not_called()


class ReleasePlanTests(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(tempfile.TemporaryDirectory())
        self.root = Path(directory)
        self.enterContext(patch.object(release, "ROOT", self.root))
        self.write_file("python/pyproject.toml", '[project]\nname = "apcore-kit"\nversion = "0.1.1"\n')
        self.write_file("rust/Cargo.toml", '[package]\nname = "apcore-kit"\nversion = "0.1.0"\n')
        self.write_file("typescript/package.json", '{"name":"apcore-kit","version":"0.1.0"}\n')
        self.write_file(release.EXPLORER, "canonical Explorer fixture")
        self.git("init", "-q")
        self.git("add", ".")
        self.git("commit", "-qm", "SDK release fixture")

    def git(self, *args):
        return subprocess.check_output(
            ["git", "-c", "user.name=Release Fixture", "-c", "user.email=fixture@example.com",
             "-c", "commit.gpgSign=false", *args], cwd=self.root, text=True,
        ).strip()

    def write_file(self, path, text):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_select_reads_only_the_selected_committed_manifests(self):
        commit = self.git("rev-parse", "HEAD")
        self.write_file("python/pyproject.toml", '[project]\nname = "apcore-kit"\nversion = "9.0.0"\n')
        self.assertEqual(release.release_selection("python"), {
            "commit": commit,
            "tags": {"python": "kit/python/v0.1.1"},
        })
        self.assertEqual(release.release_selection("all"), {
            "commit": commit,
            "tags": {"python": "kit/python/v0.1.1", "rust": "kit/rust/v0.1.0", "typescript": "kit/typescript/v0.1.0"},
        })
        self.assertEqual(self.git("tag", "--list"), "")

    def test_resume_uses_the_saved_manifest_instead_of_current_sdk_versions(self):
        plan = make_plan({"rust": "0.1.3-rc.1"})
        path = self.root / "manifest.json"
        path.write_text(json.dumps(create_manifest(plan)))
        output = io.StringIO()
        with patch("sys.argv", ["release.py", "select", "all", "--manifest", str(path)]), redirect_stdout(output):
            self.assertEqual(release.main(), 0)
        self.assertEqual(json.loads(output.getvalue()), {"commit": plan["commit"], "tags": plan["tags"]})
        path.write_text("null")
        with patch("sys.argv", ["release.py", "select", "all", "--manifest", str(path)]):
            with self.assertRaisesRegex(ValueError, "Unexpected release package"):
                release.main()

    def test_same_commit_can_release_different_sdk_versions(self):
        expected = make_plan({"python": "0.1.1", "rust": "0.1.0", "typescript": "0.1.0"}, self.git("rev-parse", "HEAD"))
        for tag in expected["tags"].values():
            self.git("tag", tag)
        self.assertEqual(release.release_plan(expected["tags"]), expected)

    def test_tag_must_match_the_version_in_the_tagged_manifest(self):
        tag = "kit/python/v0.1.2"
        self.git("tag", tag)
        self.write_file("python/pyproject.toml", '[project]\nname = "apcore-kit"\nversion = "0.1.2"\n')
        with self.assertRaisesRegex(ValueError, "pyproject.toml"):
            release.release_plan({"python": tag})

    def test_tag_must_resolve_to_the_selected_commit(self):
        tag = "kit/python/v0.1.1"
        self.git("tag", tag)
        self.git("commit", "--allow-empty", "-qm", "Another commit with the same version")
        with self.assertRaisesRegex(ValueError, "does not resolve to checked-out commit"):
            release.release_plan({"python": tag})

    def test_python_candidate_manifest_uses_pep440_and_normalizes_for_tags(self):
        self.write_file("python/pyproject.toml", '[project]\nname = "apcore-kit"\nversion = "0.1.2rc1"\n')
        self.assertEqual(release.source_version("python"), "0.1.2-rc.1")
        self.assertEqual(release.source_version("rust"), "0.1.0")

    def test_python_patch_records_and_reuses_only_selected_packages(self):
        tag = "kit/python/v0.1.1"
        self.git("tag", "-am", "Python patch", tag)
        tags = json.dumps({"python": tag})
        directory = self.root / "dist"
        directory.mkdir()
        wheel, sdist = release.artifact_names("0.1.1")["pypi"]
        explorer = (self.root / release.EXPLORER).read_bytes()
        with zipfile.ZipFile(directory / wheel, "w") as archive:
            archive.writestr("apcore_kit/a2a/explorer/index.html", explorer)
        with tarfile.open(directory / sdist, "w:gz") as archive:
            entry = tarfile.TarInfo(f"{sdist.removesuffix('.tar.gz')}/{release.EXPLORER}")
            entry.size = len(explorer)
            archive.addfile(entry, io.BytesIO(explorer))

        manifest_path = directory / "manifest.json"
        with patch("sys.argv", ["release.py", "record", str(directory), str(manifest_path), tags]):
            self.assertEqual(release.main(), 0)
        manifest = json.loads(manifest_path.read_text())
        self.assertEqual(manifest["versions"], {"python": "0.1.1"})
        self.assertEqual(set(manifest["files"]), {"pypi"})
        with patch("sys.argv", ["release.py", "verify-local", str(manifest_path), tags]):
            self.assertEqual(release.main(), 0)

        (directory / "apcore-kit-0.1.0.crate").write_bytes(b"Unselected distribution")
        with patch("sys.argv", ["release.py", "verify-local", str(manifest_path)]):
            with self.assertRaisesRegex(ValueError, "extra:.*apcore-kit-0.1.0.crate"):
                release.main()

    def test_rust_archive_requires_the_canonical_conformance_files(self):
        fixture = "conformance/a2a/fixtures/agent_card.json"
        self.write_file(fixture, '{"name": "Fixture"}\n')
        (crate,) = release.artifact_names("0.1.1")["crates.io"]
        prefix = crate.removesuffix(".crate")
        files = {
            release.EXPLORER: (self.root / release.EXPLORER).read_bytes(),
            fixture: (self.root / fixture).read_bytes(),
        }
        for missing_or_changed in (None, b"{}\n", files[fixture]):
            with self.subTest(fixture_contents=missing_or_changed):
                with tarfile.open(self.root / crate, "w:gz") as archive:
                    for path, contents in {**files, fixture: missing_or_changed}.items():
                        if contents is not None:
                            entry = tarfile.TarInfo(f"{prefix}/{path}")
                            entry.size = len(contents)
                            archive.addfile(entry, io.BytesIO(contents))
                if missing_or_changed == files[fixture]:
                    release.check_release_assets(self.root, {"rust": "0.1.1"})
                else:
                    with self.assertRaisesRegex(ValueError, "conformance/a2a/fixtures/agent_card.json"):
                        release.check_release_assets(self.root, {"rust": "0.1.1"})

    def test_bridge_crate_must_pin_public_core_candidate(self):
        version = "0.3.0-rc.0"
        (crate,) = release.artifact_names(version)["crates.io"]
        prefix = crate.removesuffix(".crate")
        registry = 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
        checksum = f'checksum = "{"a" * 64}"\n'
        for core_version, source, digest in (
            ("0.35.0-rc.0", registry, checksum),
            ("0.35.0-rc.0", "", ""),
            ("0.35.0-rc.0", registry, ""),
            ("0.34.1", registry, checksum),
        ):
            with self.subTest(core_version=core_version, source=source, digest=digest):
                lock = f'[[package]]\nname = "apcore"\nversion = "{core_version}"\n{source}{digest}'
                files = {
                    release.EXPLORER: (self.root / release.EXPLORER).read_bytes(),
                    "Cargo.lock": lock.encode(),
                }
                with tarfile.open(self.root / crate, "w:gz") as archive:
                    for name, contents in files.items():
                        entry = tarfile.TarInfo(f"{prefix}/{name}")
                        entry.size = len(contents)
                        archive.addfile(entry, io.BytesIO(contents))
                if (core_version, source, digest) == ("0.35.0-rc.0", registry, checksum):
                    release.check_release_assets(self.root, {"rust": version})
                else:
                    with self.assertRaisesRegex(ValueError, "must lock apcore 0.35.0-rc.0 from crates.io"):
                        release.check_release_assets(self.root, {"rust": version})


if __name__ == "__main__":
    unittest.main()
