#!/usr/bin/env python3
"""Unit tests for scripts/validate_architecture_docs.py."""

from __future__ import annotations

import shutil
import tempfile
import unittest
from pathlib import Path

import validate_architecture_docs as validator


class ValidateArchitectureDocsTest(unittest.TestCase):
    def test_current_repository_passes(self) -> None:
        errors = validator.validate(validator.ROOT)
        self.assertEqual(errors, [])

    def test_mermaid_rejects_malformed_generic_and_trailing_parens(self) -> None:
        bad_class_diagram = """classDiagram
    class ProviderPort {
        <<trait>>
        +fn id() -&PluginId
        +fn supported_models() -&)~ModelId~
        +async fn stream(&CompletionRequest) Result~BoxStream~()
    }
"""
        errors = validator.validate_mermaid_block(bad_class_diagram, "test.md:block#1")
        self.assertTrue(any("malformed return type" in e for e in errors), errors)
        self.assertTrue(any("unbalanced parentheses" in e for e in errors), errors)
        self.assertTrue(any("stray `()`" in e for e in errors), errors)

    def test_mermaid_rejects_unclosed_subgraph(self) -> None:
        bad_graph = """graph TD
    subgraph Transport["transport-axum"]
        routes[routes.rs]
"""
        errors = validator.validate_mermaid_block(bad_graph, "test.md:block#1")
        self.assertTrue(any("unclosed `subgraph`" in e for e in errors), errors)

    def test_mermaid_rejects_invalid_sequence_line(self) -> None:
        bad_seq = """sequenceDiagram
    participant Client
    Client calls Transport without arrow
"""
        errors = validator.validate_mermaid_block(bad_seq, "test.md:block#1")
        self.assertTrue(any("missing arrow" in e for e in errors), errors)

    def test_mermaid_accepts_valid_sequence_arrows(self) -> None:
        good_seq = """sequenceDiagram
    participant Client
    participant Rook
    Client->>Rook: POST /v1/chat/completions
    Rook-->Client: 200 OK
    Client--xRook: cancel
"""
        errors = validator.validate_mermaid_block(good_seq, "test.md:block#1")
        self.assertEqual(errors, [])

    def test_load_workspace_crates_rejects_path_traversal(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["../outside"]\n',
                encoding="utf-8",
            )
            with self.assertRaises(ValueError):
                validator.load_workspace_crates(root)

    def test_main_succeeds_on_current_repository(self) -> None:
        self.assertEqual(validator.main(), 0)

    def test_detects_unknown_crate_missing_strategy_and_stale_symbol(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # Copy minimal workspace files needed by validator
            for rel in (
                "Cargo.toml",
                "apps/rook/Cargo.toml",
                "apps/rook/src/config.rs",
                "docs/c4/c1-context.md",
                "docs/c4/c2-containers.md",
                "docs/c4/c3-components.md",
                "docs/rook/architecture.md",
                *validator.PROVIDER_STREAM_SOURCES.values(),
            ):
                src = validator.ROOT / rel
                dst = root / rel
                dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src, dst)

            # Copy Cargo.toml for every workspace member
            cargo_data = validator.tomllib.loads((validator.ROOT / "Cargo.toml").read_text())
            for member in cargo_data["workspace"]["members"]:
                src = validator.ROOT / member / "Cargo.toml"
                if src.exists():
                    dst = root / member / "Cargo.toml"
                    dst.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(src, dst)

            # Inject a nonexistent crate into C2 table
            c2 = root / "docs/c4/c2-containers.md"
            c2.write_text(
                c2.read_text().replace(
                    "| `cache-memory`",
                    "| `nonexistent-crate` | Fake | None |\n| `cache-memory`",
                )
            )
            # Remove `least-cost` and reintroduce `ModelBased` in C3
            c3 = root / "docs/c4/c3-components.md"
            c3.write_text(c3.read_text().replace("least-cost", "ModelBased"))

            errors = validator.validate(root)
            self.assertTrue(any("nonexistent-crate" in e for e in errors), errors)
            self.assertTrue(any("least-cost" in e for e in errors), errors)
            self.assertTrue(any("ModelBased" in e for e in errors), errors)


if __name__ == "__main__":
    unittest.main()
