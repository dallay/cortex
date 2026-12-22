"""Offline guard for the separate, security-updated MiniLM candidate."""

import hashlib
import json
from pathlib import Path
import re
import subprocess
import unittest
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
PROFILE = ROOT / "security-v2"
PROFILES = ("cpu", "linux-cpu", "tokenizer", "tokenizer-linux")


def records(text):
    pins = {}
    for line in text.splitlines():
        if not line or line.startswith("#"):
            continue
        package, hashes = line.split(" --hash=sha256:", 1)
        name, _, spec = package.partition("==") if "==" in package else package.partition(" @ ")
        key = re.sub(r"[-_.]+", "-", name).lower()
        if key in pins or not spec or not re.fullmatch(r"[a-f0-9]{64}( --hash=sha256:[a-f0-9]{64})*", hashes):
            raise ValueError(f"Invalid pin: {key}")
        pins[key] = line
    return pins


class SecurityV2RequirementsTests(unittest.TestCase):
    def test_candidate_closures_preserve_historical_pins_except_security_delta(self):
        provenance = PROFILE / "provenance.json"
        self.assertTrue(provenance.is_file(), "Missing separate candidate profile")
        manifest = json.loads(provenance.read_text())
        self.assertEqual(manifest["status"], "active_security_profile_pending_parity_acceptance")
        self.assertEqual(set(manifest["security_delta"]), {"transformers", "huggingface-hub", "kernels", "tomlkit"})
        self.assertEqual(manifest["security_delta"]["transformers"]["version"], "5.25.0")
        for profile in PROFILES:
            with self.subTest(profile=profile):
                relative = f"dev/muninn/requirements-minilm-{profile}.txt"
                original = subprocess.check_output(["git", "-C", str(ROOT.parents[1]), "show", f"{manifest['historical_cortex_commit']}:{relative}"], timeout=10)
                candidate = ROOT / f"requirements-minilm-{profile}.txt"
                source_sha = hashlib.sha256(original).hexdigest()
                self.assertEqual(manifest["profiles"][profile]["v1_sha256"], source_sha)
                self.assertEqual(manifest["profiles"][profile]["v2_sha256"], hashlib.sha256(candidate.read_bytes()).hexdigest())
                v1, v2 = records(original.decode()), records(candidate.read_text())
                delta = manifest["security_delta"]
                self.assertEqual(set(v2), set(v1) | {"kernels", "tomlkit"})
                self.assertEqual({k: v for k, v in v1.items() if k not in delta}, {k: v for k, v in v2.items() if k not in delta})
                for name, metadata in delta.items():
                    platform = "linux" if "linux" in profile else "macos"
                    wheel = metadata[platform]
                    self.assertTrue(unquote(urlsplit(wheel["url"]).path).endswith(".whl"))
                    expected = f"{name} @ {wheel['url']}" if platform == "linux" else f"{name}=={metadata['version']}"
                    self.assertEqual(v2[name], f"{expected} --hash=sha256:{wheel['sha256']}")


if __name__ == "__main__":
    unittest.main()
