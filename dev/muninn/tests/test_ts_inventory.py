"""Inventario estático del SDK TypeScript fijado, sin ejecutar código de la referencia."""

import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
COMMIT = "a" * 40


def load(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def package(name, exports):
    return json.dumps({"name": name, "exports": exports})


CLIENT = '''/** Ejemplo: export class Fake {} no es una exportación real. */
export class MemoryClient {
  readonly shortTerm: ShortTermMemory;
  private readonly transport: Transport;
  #secret = 1;
  constructor(options?: MemoryClientOptions);
  constructor(transport: Transport);
  constructor(optionsOrTransport: MemoryClientOptions | Transport = {}) {
    const text = "}";
    if (optionsOrTransport) { this.transport = build(); }
  }
  async connect(): Promise<void> {
    await this.transport.request("GET", `/v1/${"x"}`);
  }
  static forNams(
    key: string,
  ): MemoryClient {
    return new MemoryClient();
  }
  private async emit(event: string): Promise<void> {}
  protected helper(): void {}
}

class Internal {}
export function createClient(options: MemoryClientOptions): MemoryClient { return new MemoryClient(options); }
'''

TYPES = '''export interface Message {
  id: string;
  readonly content?: string;
  metadata: { nested: string };
}
export type MessageRole = "user" | "assistant";
export interface Unused { x: number }
'''

INDEX = '''export { MemoryClient, createClient as makeClient } from "./client.js";
export type { Message, MessageRole } from "./types.js";
export * from "./errors.js";
import { VERSION as CURRENT } from "./version.js";
export { CURRENT as VERSION };
// export { Hidden } from "./hidden.js";
'''

ERRORS = '''export class MemoryError extends Error {}
export const DEFAULT_ENDPOINT = "https://memory.example/v1";
'''

FILES = {
    "typescript/package.json": package("@labs/agent-memory", {
        ".": {"import": "./dist/index.js", "types": "./dist/index.d.ts"},
        "./testing": {"import": "./dist/testing.js", "types": "./dist/testing.d.ts"},
    }),
    "typescript/src/index.ts": INDEX,
    "typescript/src/client.ts": CLIENT,
    "typescript/src/types.ts": TYPES,
    "typescript/src/errors.ts": ERRORS,
    "typescript/src/version.ts": 'export const VERSION = "0.6.0";\n',
    "typescript/src/testing/index.ts": 'export { BridgeTransport } from "./bridge.js";\n',
    "typescript/src/testing/bridge.ts": "export class BridgeTransport {\n  async send(): Promise<void> {}\n}\n",
}


class ExtractionTests(unittest.TestCase):
    def setUp(self):
        self.module = load("ts_inventory")
        self.rows = self.module.build_rows("agent-memory", COMMIT, FILES, ["typescript"])
        self.by_id = {row["id"]: row for row in self.rows}

    def test_rows_use_reference_columns_and_open_status(self):
        reference = load("reference")
        for row in self.rows:
            self.assertEqual(tuple(row), reference.COLUMNS)
            self.assertEqual(row["status"], "no_implementado")
            self.assertEqual(row["parity_level"], "por_verificar")

    def test_named_export_points_at_its_declaration(self):
        row = self.by_id["ts:typescript/src/client.ts:MemoryClient"]
        self.assertEqual(row["source_ref"],
                         f"https://github.com/neo4j-labs/agent-memory/blob/{COMMIT}"
                         "/typescript/src/client.ts#L2")
        self.assertEqual(row["reference_mode"], "declaracion_estatica")

    def test_aliased_reexport_keeps_declaration_id_and_names_alias(self):
        row = self.by_id["ts:typescript/src/client.ts:createClient"]
        self.assertIn("makeClient", row["capability"])
        self.assertIn("options: MemoryClientOptions", row["capability"])

    def test_type_only_exports_are_type_rows_with_fields(self):
        row = self.by_id["ts:typescript/src/types.ts:Message"]
        self.assertEqual(row["reference_mode"], "tipo_estatico")
        for field in ("id", "content", "metadata"):
            self.assertIn(field, row["capability"])
        self.assertNotIn("nested", row["capability"])
        self.assertIn("ts:typescript/src/types.ts:MessageRole", self.by_id)

    def test_star_export_includes_every_target_export(self):
        self.assertIn("ts:typescript/src/errors.ts:MemoryError", self.by_id)
        self.assertIn("ts:typescript/src/errors.ts:DEFAULT_ENDPOINT", self.by_id)

    def test_local_reexport_of_import_resolves_to_declaration(self):
        self.assertIn("ts:typescript/src/version.ts:VERSION", self.by_id)

    def test_only_public_class_members_are_rows(self):
        members = sorted(identifier.rsplit(":", 1)[1] for identifier in self.by_id
                         if identifier.startswith("ts:typescript/src/client.ts:MemoryClient."))
        self.assertEqual(members, ["MemoryClient.connect", "MemoryClient.constructor",
                                   "MemoryClient.forNams", "MemoryClient.shortTerm"])

    def test_overloads_merge_into_one_row(self):
        row = self.by_id["ts:typescript/src/client.ts:MemoryClient.constructor"]
        self.assertIn("options?: MemoryClientOptions", row["capability"])
        self.assertIn("transport: Transport", row["capability"])
        self.assertIn("#L6", row["source_ref"])
        self.assertIn("#L7", row["source_ref"])

    def test_unexported_and_commented_symbols_are_absent(self):
        for name in ("Internal", "Unused", "Fake", "Hidden"):
            self.assertFalse([i for i in self.by_id if i.endswith(":" + name)], name)

    def test_exports_subpaths_are_followed_from_dist_to_src(self):
        self.assertIn("ts:typescript/src/testing/bridge.ts:BridgeTransport", self.by_id)
        self.assertIn("ts:typescript/src/testing/bridge.ts:BridgeTransport.send", self.by_id)
        self.assertIn("./testing", self.by_id[
            "ts:typescript/src/testing/bridge.ts:BridgeTransport"]["capability"])

    def test_signatures_keep_inline_object_types_and_defaults(self):
        row = self.by_id["ts:typescript/src/client.ts:MemoryClient.constructor"]
        self.assertIn("optionsOrTransport: MemoryClientOptions | Transport = {})", row["capability"])
        files = dict(FILES, **{"typescript/src/client.ts": CLIENT.replace(
            "  async connect(): Promise<void> {",
            "  async connect(options?: {\n    limit?: number;\n  }): Promise<void> {")})
        rows = self.module.build_rows("agent-memory", COMMIT, files, ["typescript"])
        connect = next(r for r in rows if r["id"].endswith("MemoryClient.connect"))
        self.assertIn("connect(options?: { limit?: number; }): Promise<void> [", connect["capability"])

    def test_multiline_headers_still_yield_fields_and_members(self):
        source = ('export interface StoreOptions\n  extends Pick<\n    Base,\n    "name"\n  > {\n'
                  '  writable?: boolean;\n}\n'
                  'export class Store\n  implements Base\n{\n  async search(q: string): Promise<void> {}\n}\n'
                  'export interface Empty extends Base {}\nexport const after = 1;\n')
        files = dict(FILES, **{"typescript/src/errors.ts": source})
        rows = {r["id"]: r for r in self.module.build_rows("agent-memory", COMMIT, files, ["typescript"])}
        self.assertIn("writable", rows["ts:typescript/src/errors.ts:StoreOptions"]["capability"])
        self.assertIn("ts:typescript/src/errors.ts:Store.search", rows)
        self.assertIn("ts:typescript/src/errors.ts:after", rows)
        self.assertNotIn("after", rows["ts:typescript/src/errors.ts:Empty"]["capability"])

    def test_tsup_entry_map_resolves_renamed_outputs_without_executing_it(self):
        files = {
            "pkg/package.json": package("@labs/provider", {
                ".": {"types": "./dist/index.d.ts"}, "./eve": {"import": "./dist/eve.js"}}),
            "pkg/tsup.config.ts": "import { defineConfig } from 'tsup';\n"
                                  "throw new Error('no ejecutar');\n"
                                  "export default defineConfig({\n"
                                  "  // comentario: eve: 'src/otro.ts'\n"
                                  "  entry: { index: 'src/index.ts', eve: 'src/provider-eve.ts' },\n"
                                  "});\n",
            "pkg/src/index.ts": "export const ready = true;\n",
            "pkg/src/provider-eve.ts": "export function eveMemory(): void {}\n",
        }
        rows = self.module.build_rows("agent-memory", COMMIT, files, ["pkg"])
        self.assertEqual([row["id"] for row in rows],
                         ["ts:pkg/src/index.ts:ready", "ts:pkg/src/provider-eve.ts:eveMemory"])

    def test_output_is_sorted_and_deterministic(self):
        again = self.module.build_rows("agent-memory", COMMIT, dict(reversed(FILES.items())),
                                       ["typescript"])
        self.assertEqual(again, self.rows)
        self.assertEqual([row["id"] for row in self.rows],
                         sorted(row["id"] for row in self.rows))

    def test_missing_entry_point_is_named(self):
        files = dict(FILES)
        del files["typescript/src/testing/index.ts"]
        with self.assertRaises(ValueError) as raised:
            self.module.build_rows("agent-memory", COMMIT, files, ["typescript"])
        self.assertIn("testing", str(raised.exception))

    def test_missing_package_manifest_is_named(self):
        with self.assertRaises(ValueError) as raised:
            self.module.build_rows("agent-memory", COMMIT, FILES, ["typescript/packages/none"])
        self.assertIn("typescript/packages/none/package.json", str(raised.exception))

    def test_unresolved_relative_reexport_fails(self):
        files = dict(FILES, **{"typescript/src/index.ts": INDEX + 'export { Gone } from "./gone.js";\n'})
        with self.assertRaises(ValueError) as raised:
            self.module.build_rows("agent-memory", COMMIT, files, ["typescript"])
        self.assertIn("gone", str(raised.exception))


class GitSourceTests(unittest.TestCase):
    def test_sources_are_read_from_git_objects_of_the_commit(self):
        module = load("ts_inventory")
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory)
            for path, text in dict(FILES, **{"typescript/src/index.test.ts": "export const t = 1;\n",
                                             "typescript/examples/demo.ts": "export const d = 1;\n"}).items():
                (repo / path).parent.mkdir(parents=True, exist_ok=True)
                (repo / path).write_text(text, encoding="utf-8")
            run = lambda *args: subprocess.run(["git", "-C", str(repo), *args], check=True,
                                               capture_output=True, text=True).stdout.strip()
            run("init", "-q")
            run("add", ".")
            run("-c", "user.name=t", "-c", "user.email=t@example.invalid",
                "commit", "-q", "-m", "fixture")
            commit = run("rev-parse", "HEAD")
            (repo / "typescript/src/client.ts").write_text("export class Edited {}\n",
                                                          encoding="utf-8")
            files = module.read_sources(repo, commit, ["typescript"])
            self.assertEqual(files["typescript/src/client.ts"], CLIENT)
            self.assertNotIn("typescript/src/index.test.ts", files)
            self.assertNotIn("typescript/examples/demo.ts", files)
            self.assertEqual(set(files), set(FILES))


if __name__ == "__main__":
    unittest.main()
