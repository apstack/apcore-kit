import gzip
import hashlib
import io
import json
import sys
import tarfile
import tempfile
import threading
import unittest
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import smoke_agent_skills as smoke  # noqa: E402


class _QuietHandler(SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def guess_type(self, path):
        if str(path).endswith(".tar.gz"):
            return "application/gzip"
        if str(path).endswith(".md"):
            return "text/markdown"
        return super().guess_type(path)


def make_archive(files: dict[str, bytes]) -> bytes:
    buffer = io.BytesIO()
    with gzip.GzipFile(fileobj=buffer, mode="wb", filename="", mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.USTAR_FORMAT) as archive:
            for name, data in sorted(files.items()):
                info = tarfile.TarInfo(name=name)
                info.size = len(data)
                info.mtime = 0
                archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


class SmokeTest(unittest.TestCase):
    def make_site(self, root: Path) -> None:
        skill_md = b"---\nname: demo\ndescription: Demo skill\n---\n\n# Demo\n"
        ref = b"# Demo references\n"
        archive = make_archive({"SKILL.md": skill_md, "references/index.md": ref})
        digest = "sha256:" + hashlib.sha256(archive).hexdigest()
        well = root / ".well-known" / "agent-skills"
        (well / "demo" / "references").mkdir(parents=True)
        (well / "demo" / "SKILL.md").write_bytes(skill_md)
        (well / "demo" / "references" / "index.md").write_bytes(ref)
        (well / "demo.tar.gz").write_bytes(archive)
        (well / "index.json").write_text(
            json.dumps(
                {
                    "$schema": smoke.DISCOVERY_SCHEMA,
                    "skills": [
                        {
                            "name": "demo",
                            "type": "archive",
                            "description": "Demo skill",
                            "url": "/.well-known/agent-skills/demo.tar.gz",
                            "digest": digest,
                        }
                    ],
                }
            ),
            encoding="utf-8",
        )
        (root / "skills" / "demo").mkdir(parents=True)
        (root / "skills" / "demo" / "SKILL.md").write_bytes(skill_md)
        (root / "skills" / "index.html").write_text(
            "<!doctype html><html><body>"
            '<nav><a href="/not-in-content.html">theme nav</a></nav>'
            '<article class="md-content__inner md-typeset">'
            '<a href="../.well-known/agent-skills/index.json">index</a>'
            '<a href="../.well-known/agent-skills/demo.tar.gz">archive</a>'
            '<a href="../.well-known/agent-skills/demo/SKILL.md">skill</a>'
            '<a href="../.well-known/agent-skills/demo/references/index.md">refs</a>'
            '<a href="../skills/demo/SKILL.md">mirror</a>'
            '<a href="https://example.org/external">external</a>'
            "</article></body></html>",
            encoding="utf-8",
        )

    def serve(self, root: Path):
        handler = partial(_QuietHandler, directory=str(root))
        server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        return server, f"http://127.0.0.1:{server.server_port}/"

    def test_run_checks_passes_on_valid_site(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_site(root)
            server, base_url = self.serve(root)
            try:
                smoke.run_checks(base_url, skill_name="demo")
            finally:
                server.shutdown()
                server.server_close()

    def test_detects_missing_page_link_and_bad_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_site(root)
            index_path = root / ".well-known" / "agent-skills" / "index.json"
            index = json.loads(index_path.read_text())
            index["skills"][0]["digest"] = "sha256:" + "0" * 64
            index_path.write_text(json.dumps(index), encoding="utf-8")
            server, base_url = self.serve(root)
            try:
                with self.assertRaisesRegex(smoke.SmokeError, "digest mismatch"):
                    smoke.run_checks(base_url, skill_name="demo")
            finally:
                server.shutdown()
                server.server_close()

            page = root / "skills" / "index.html"
            page.write_text(
                page.read_text().replace(
                    "</article>", '<a href="/missing-page.html">broken</a></article>'
                ),
                encoding="utf-8",
            )
            # Re-run after restoring digest to reach the page-link check.
            index["skills"][0]["digest"] = "sha256:" + hashlib.sha256(
                (root / ".well-known" / "agent-skills" / "demo.tar.gz").read_bytes()
            ).hexdigest()
            index_path.write_text(json.dumps(index), encoding="utf-8")
            server, base_url = self.serve(root)
            try:
                with self.assertRaisesRegex(smoke.SmokeError, "HTTP 404"):
                    smoke.run_checks(base_url, skill_name="demo")
            finally:
                server.shutdown()
                server.server_close()

    def test_validate_index_rejects_bad_schema_and_archive_traversal(self):
        with self.assertRaisesRegex(smoke.SmokeError, r"\$schema"):
            smoke.validate_index({"$schema": "wrong", "skills": []}, "demo")
        archive = make_archive({"SKILL.md": b"---\nname: demo\n---\n", "../escape": b"x"})
        with self.assertRaisesRegex(smoke.SmokeError, "unsafe member"):
            smoke.validate_archive(
                archive,
                "sha256:" + hashlib.sha256(archive).hexdigest(),
                "demo",
            )


if __name__ == "__main__":
    unittest.main()
