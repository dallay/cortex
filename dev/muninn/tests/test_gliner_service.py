"""Deterministic GLiNER2 stage tests: no gliner2, torch or model downloads.

The reference extractor and ontology model are replaced by fakes injected
into ``sys.modules``, so these tests cover only the sidecar's own contract:
request validation, the schema cache and the HTTP surface.
"""
import http.client
import importlib.util
import json
from pathlib import Path
import sys
import threading
from types import ModuleType, SimpleNamespace
import unittest


class FakeResult:
    def __init__(self, text, entity_types, relations):
        self.payload = {
            "entities": [{"name": text, "type": "PERSON", "extractor": "gliner2"}],
            "relations": [] if not relations else [{"source": text, "target": text,
                                                    "relation_type": "KNOWS"}],
            "preferences": [],
            "source_text": text,
            "entity_types": entity_types,
        }

    def model_dump(self, mode):
        assert mode == "json"
        return self.payload


class FakeExtractor:
    built = []

    def __init__(self, model, *, ontology=None, entity_labels=None, **kwargs):
        self.model, self.ontology, self.labels, self.kwargs = model, ontology, entity_labels, kwargs
        FakeExtractor.built.append(self)

    async def extract(self, text, *, entity_types=None, extract_relations=True):
        return FakeResult(text, entity_types, extract_relations)

    async def extract_batch(self, texts, *, entity_types=None, extract_relations=True):
        return [FakeResult(text, entity_types, extract_relations) for text in texts]


class FakeDocument:
    @staticmethod
    def model_validate(raw):
        return SimpleNamespace(raw=raw)


FAKE_MODULES = {
    "neo4j_agent_memory": {},
    "neo4j_agent_memory.extraction": {},
    "neo4j_agent_memory.extraction.gliner2_extractor": {"GLiNER2Extractor": FakeExtractor},
    "neo4j_agent_memory.ontology": {},
    "neo4j_agent_memory.ontology.models": {"OntologyDocument": FakeDocument},
}


def install_fakes(test):
    """Inject the fake reference modules and restore the originals afterwards."""
    previous = {name: sys.modules.get(name) for name in FAKE_MODULES}

    def restore():
        for name, module in previous.items():
            if module is None:
                sys.modules.pop(name, None)
            else:
                sys.modules[name] = module

    test.addCleanup(restore)
    for name, attributes in FAKE_MODULES.items():
        module = ModuleType(name)
        module.__dict__.update(attributes)
        sys.modules[name] = module


def stage():
    path = Path(__file__).resolve().parents[1] / "gliner_service.py"
    spec = importlib.util.spec_from_file_location("gliner_service", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class GlinerServiceTests(unittest.TestCase):
    def setUp(self):
        FakeExtractor.built = []
        install_fakes(self)
        self.service = stage()
        self.extractors = self.service.Extractors("/models/gliner2.5-base-v1")
        self.lock = threading.Lock()

    def test_schema_validation_rejects_unknown_fields_and_wrong_types(self):
        for schema in [
            {"unknown": 1},
            {"threshold": "high"},
            {"max_words": True},
            {"entity_labels": [1]},
            {"entity_labels": {"Ticket": 1}},
            "not an object",
        ]:
            with self.subTest(schema=schema), self.assertRaises(ValueError):
                self.service.parse_schema(schema)
        key, ontology, labels, kwargs = self.service.parse_schema(
            {"entity_labels": {"Ticket": "A support ticket"}, "threshold": 1, "max_words": 200}
        )
        self.assertIsNone(ontology)
        self.assertEqual(labels, {"Ticket": "A support ticket"})
        self.assertEqual(kwargs, {"threshold": 1.0, "max_words": 200})
        self.assertEqual(key, json.dumps(
            {"entity_labels": {"Ticket": "A support ticket"}, "max_words": 200, "threshold": 1},
            sort_keys=True, separators=(",", ":")))

    def test_one_extractor_per_schema_with_a_bounded_cache(self):
        first = self.extractors.get({"entity_labels": ["Ticket"]})
        self.assertIs(first, self.extractors.get({"entity_labels": ["Ticket"]}))
        ontology = self.extractors.get({"ontology": {"domain": {"id": "x", "name": "X"}}})
        self.assertEqual(ontology.ontology.raw, {"domain": {"id": "x", "name": "X"}})
        self.assertEqual(ontology.model, "/models/gliner2.5-base-v1")
        for index in range(self.service.MAX_CACHED_SCHEMAS + 1):
            self.extractors.get({"entity_labels": [f"Label{index}"]})
        self.assertLessEqual(len(self.extractors._cache), self.service.MAX_CACHED_SCHEMAS)

    def test_extract_forwards_options_and_validates_input(self):
        result = self.service.extract(
            {"text": "Grace", "entity_types": ["PERSON"], "extract_relations": False},
            self.extractors, self.lock)
        self.assertEqual(result["entities"][0]["name"], "Grace")
        self.assertEqual(result["entity_types"], ["PERSON"])
        self.assertEqual(result["relations"], [])
        for payload in [{"text": 1}, {"text": "x", "entity_types": "PERSON"},
                        {"text": "x", "extract_relations": "yes"}, []]:
            with self.subTest(payload=payload), self.assertRaises(ValueError):
                self.service.extract(payload, self.extractors, self.lock)

    def test_batch_bounds_the_number_of_texts(self):
        result = self.service.extract_batch({"texts": ["a", "b"]}, self.extractors, self.lock)
        self.assertEqual([item["source_text"] for item in result["results"]], ["a", "b"])
        too_many = {"texts": ["x"] * (self.service.MAX_BATCH_TEXTS + 1)}
        with self.assertRaises(ValueError):
            self.service.extract_batch(too_many, self.extractors, self.lock)
        with self.assertRaises(ValueError):
            self.service.extract_batch({"texts": "a"}, self.extractors, self.lock)

    def test_http_surface(self):
        health = {"status": "ok", "model": "m", "gliner2_version": "test"}
        server = self.service.ThreadingHTTPServer(
            ("127.0.0.1", 0), self.service.handler(self.extractors, health))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)

        def call(method, path, body=None):
            connection = http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=5)
            data = None if body is None else json.dumps(body).encode()
            headers = {} if data is None else {"Content-Length": str(len(data))}
            connection.request(method, path, body=data, headers=headers)
            response = connection.getresponse()
            payload = json.loads(response.read())
            connection.close()
            return response.status, payload

        self.assertEqual(call("GET", "/health"), (200, health))
        self.assertEqual(call("GET", "/extract")[0], 404)
        self.assertEqual(call("POST", "/nope", {"text": "x"})[0], 404)
        self.assertEqual(call("POST", "/extract", {"text": 1}),
                         (400, {"error": "invalid extraction request"}))
        status, payload = call("POST", "/extract", {"text": "Ada"})
        self.assertEqual(status, 200)
        self.assertEqual(payload["entities"][0]["extractor"], "gliner2")
        status, payload = call("POST", "/extract_batch", {"texts": ["a"]})
        self.assertEqual((status, len(payload["results"])), (200, 1))


if __name__ == "__main__":
    unittest.main()
