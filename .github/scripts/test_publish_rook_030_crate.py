"""Offline tests of the exact archive framing and fail-closed publication logic."""

import hashlib
import importlib.util
import io
import json
from pathlib import Path
import struct
import tarfile
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("publisher", Path(__file__).with_name("publish-rook-030-crate.py"))
publisher = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(publisher)


def archive_bytes(repository="https://github.com/dallay/cortex"):
    manifest = f'''[package]
name="dallay-rook"
version="0.3.0"
repository="{repository}"
readme="README.md"
license-file="LICENSE"
description="Synthetic fixture"
rust-version="1.99"
'''
    for i in range(45):
        manifest += f'\n[dependencies.dep{i}]\nversion="=1.0.0"\nfeatures=[]\ndefault-features=true\n'
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        for name, value in [("Cargo.toml", manifest), ("README.md", "synthetic"), ("LICENSE", "synthetic")]:
            value = value.encode()
            info = tarfile.TarInfo(f"dallay-rook-0.3.0/{name}")
            info.size = len(value)
            tar.addfile(info, io.BytesIO(value))
    return buffer.getvalue()


class CrateRecoveryTests(unittest.TestCase):
    def test_exact_framing_keeps_original_bytes(self):
        archive = archive_bytes()
        with patch.object(publisher, "SHA256", hashlib.sha256(archive).hexdigest()):
            payload = publisher.metadata_and_payload(archive)
            meta_length, = struct.unpack_from("<I", payload)
            meta = json.loads(payload[4:4+meta_length])
            archive_length, = struct.unpack_from("<I", payload, 4+meta_length)
            self.assertEqual((meta["name"], meta["vers"], len(meta["deps"])), ("dallay-rook", "0.3.0", 45))
            self.assertEqual(archive_length, len(archive))
            self.assertEqual(payload[8+meta_length:], archive)

    def test_wrong_hash_and_identity_fail_before_upload(self):
        with self.assertRaises(ValueError):
            publisher.metadata_and_payload(archive_bytes())
        archive = archive_bytes("https://github.com/other/cortex")
        with patch.object(publisher, "SHA256", hashlib.sha256(archive).hexdigest()), self.assertRaises(ValueError):
            publisher.metadata_and_payload(archive)

    def test_registry_checksum_conflict_fails_closed(self):
        for version in ({"num": "0.3.0", "checksum": "wrong", "yanked": False},
                        {"num": "0.3.0", "checksum": publisher.SHA256, "yanked": True}):
            with patch.object(publisher, "request_json", return_value={"version": version}), self.assertRaises(ValueError):
                publisher.observe()
        with patch.object(publisher, "request_json", return_value={"version": {
            "num": "0.3.0", "checksum": publisher.SHA256, "yanked": False}}):
            self.assertTrue(publisher.observe())

    def test_publish_is_one_write_and_never_retries_uncertain_result(self):
        # Mock only the already validated local archive and registry; no network or token is used.
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "dallay-rook-0.3.0.crate"
            archive.write_bytes(b"x" * 1470066)
            env = {"GITHUB_REPOSITORY": "dallay/cortex", "GITHUB_REF": "refs/heads/main",
                   "GITHUB_EVENT_NAME": "workflow_dispatch", "CARGO_REGISTRY_TOKEN": "synthetic-token"}
            with patch.object(publisher, "ARCHIVE", archive), patch.dict(publisher.os.environ, env, clear=True), \
                    patch.object(publisher, "metadata_and_payload", return_value=b"original frame"), \
                    patch.object(publisher, "request_json") as request, patch.object(publisher.time, "sleep"):
                request.side_effect = [None, {}, None, {"version": {"num": "0.3.0", "checksum": publisher.SHA256, "yanked": False}}]
                publisher.main()
                puts = [call for call in request.call_args_list if call.kwargs.get("method") == "PUT"]
                self.assertEqual(len(puts), 1)
                self.assertEqual(puts[0].kwargs["body"], b"original frame")
                request.reset_mock()
                request.side_effect = [None, ValueError("uncertain")]
                with self.assertRaises(ValueError):
                    publisher.main()
                self.assertEqual(request.call_count, 2)
                request.reset_mock()
                request.side_effect = [{"version": {"num": "0.3.0", "checksum": publisher.SHA256, "yanked": False}}]
                publisher.main()
                self.assertEqual(request.call_count, 1)
                request.reset_mock()
                with patch.dict(publisher.os.environ, {"GITHUB_REF": "refs/heads/feature"}), self.assertRaises(ValueError):
                    publisher.main()
                request.assert_not_called()

    def test_token_never_sent_to_other_url(self):
        with patch.object(publisher.OPENER, "open") as opener, self.assertRaises(ValueError):
            publisher.request_json("https://example.invalid", method="PUT", body=b"x", token="synthetic-token")
        opener.assert_not_called()


if __name__ == "__main__":
    unittest.main()
