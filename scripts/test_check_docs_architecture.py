import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_docs_architecture as guard  # noqa: E402


class DocsArchitectureTest(unittest.TestCase):
    def make_repo(self, root: Path) -> None:
        (root / "scripts").mkdir(parents=True)
        (root / "docs" / "legacy").mkdir(parents=True)
        (root / "docs" / "legacy" / "old.md").write_text("# Old\n", encoding="utf-8")
        (root / "docs" / "legacy" / "index.md").write_text(
            "# Legacy\n\n- [Old](old.md)\n", encoding="utf-8"
        )
        (root / "scripts" / "legacy_pages.txt").write_text(
            "docs/legacy/old.md\n", encoding="utf-8"
        )
        (root / "docs" / "index.md").write_text("# Home\n", encoding="utf-8")
        (root / "mkdocs.yml").write_text(
            "nav:\n"
            "- Home: index.md\n"
            "- Legacy Archive: legacy/index.md\n"
            "markdown_extensions:\n"
            "  - pymdownx.emoji:\n"
            "      emoji_index: !!python/name:material.extensions.emoji.twemoji\n",
            encoding="utf-8",
        )
        (root / "skills" / "apcore-kit").mkdir(parents=True)
        (root / "skills" / "apcore-kit" / "skill.yaml").write_text(
            "version_from: python/pyproject.toml\nreferences:\n"
            "  - title: Home\n    source: docs/index.md\n",
            encoding="utf-8",
        )

    def test_passes_for_current_docs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_repo(root)
            self.assertEqual(guard.check_repo(root), [])

    def test_detects_legacy_links_in_llms_txt_and_landing_html(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_repo(root)
            (root / "docs" / "toolkit").mkdir()
            (root / "docs" / "toolkit" / "llms.txt").write_text(
                "# Toolkit\n\n- [Old](https://apcore-kit.apstack.org/legacy/old/)\n",
                encoding="utf-8",
            )
            (root / "docs" / "index.html").write_text(
                '<a href="legacy/old/">Old</a>\n', encoding="utf-8"
            )
            errors = guard.check_repo(root)
            self.assertTrue(any(error.startswith("docs/toolkit/llms.txt links") for error in errors))
            self.assertTrue(any(error.startswith("docs/index.html links") for error in errors))

    def test_detects_relative_legacy_link(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_repo(root)
            (root / "docs" / "index.md").write_text(
                "# Home\n\n[Old](legacy/old.md)\n", encoding="utf-8"
            )
            errors = guard.check_repo(root)
            self.assertTrue(any("links to legacy page legacy/old.md" in error for error in errors))

    def test_detects_absolute_legacy_url(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_repo(root)
            (root / "docs" / "index.md").write_text(
                "# Home\n\n[Old](https://apcore-kit.apstack.org/legacy/old/)\n",
                encoding="utf-8",
            )
            errors = guard.check_repo(root)
            self.assertTrue(any("links to legacy URL" in error for error in errors))

    def test_detects_legacy_in_nav_and_skill_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_repo(root)
            (root / "mkdocs.yml").write_text(
                "nav:\n- Home: index.md\n- Old: legacy/old.md\n- Legacy: legacy/index.md\n",
                encoding="utf-8",
            )
            (root / "skills" / "apcore-kit" / "skill.yaml").write_text(
                "references:\n  - title: Old\n    source: docs/legacy/old.md\n",
                encoding="utf-8",
            )
            errors = guard.check_repo(root)
            self.assertTrue(any("must not be in main navigation" in error for error in errors))
            self.assertTrue(any("skill.yaml reference" in error for error in errors))

    def test_detects_missing_legacy_manifest_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_repo(root)
            (root / "docs" / "legacy" / "old.md").unlink()
            errors = guard.check_repo(root)
            self.assertTrue(any("missing file" in error for error in errors))


if __name__ == "__main__":
    unittest.main()
