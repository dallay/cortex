"""Loopback-only GLiNER2 stage. Off by default; never downloads a model.

Wraps the pinned reference ``GLiNER2Extractor`` (agent-memory 0.9.0) so label
mapping, long-text windowing and relation decoding match the reference
exactly. Run with ``--model`` pointing to a locally available GLiNER2.5
checkpoint directory (for example ``fastino/gliner2.5-base-v1`` downloaded
ahead of time) and ``HF_HUB_OFFLINE=1``. See docs/muninn/extraction.md.

Endpoints (JSON):

* ``POST /extract`` - ``{"text", "entity_types", "extract_relations",
  "schema"}`` -> an ``ExtractionResult``.
* ``POST /extract_batch`` - ``{"texts", ...}`` -> ``{"results": [...]}``.
* ``GET /health`` - ``{"status": "ok", "model", "gliner2_version"}``.

``schema`` selects what to extract against: ``{"ontology": <ontology
document>}`` or ``{"entity_labels": [...] | {label: description}}``, plus the
optional ``threshold``, ``relation_threshold``, ``max_words``,
``chunk_overlap``, ``context_window`` and ``extract_attributes``. Each
distinct schema builds one extractor, cached (bounded) by its canonical JSON.
"""
import argparse
import asyncio
from collections import OrderedDict
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import threading

MAX_BODY = 1_048_576
MAX_BATCH_BODY = 4 * 1_048_576
MAX_BATCH_TEXTS = 64
MAX_CACHED_SCHEMAS = 16
# Every accepted connection gets a finite read deadline (see spacy_service.py).
READ_TIMEOUT_SECONDS = 10.0
SCHEMA_OPTIONS = {
    "threshold": float,
    "relation_threshold": float,
    "max_words": int,
    "chunk_overlap": int,
    "context_window": int,
    "extract_attributes": bool,
}


def _string_list(value, field):
    if value is None:
        return None
    if not isinstance(value, list) or any(not isinstance(item, str) for item in value):
        raise ValueError(f"{field} must be a list of strings")
    return value


def parse_schema(raw):
    """Validate the schema object; return its canonical cache key and kwargs."""
    raw = raw or {}
    if not isinstance(raw, dict):
        raise ValueError("schema must be an object")
    unknown = set(raw) - {"ontology", "entity_labels", *SCHEMA_OPTIONS}
    if unknown:
        raise ValueError("unknown schema field")
    kwargs = {}
    for name, kind in SCHEMA_OPTIONS.items():
        value = raw.get(name)
        if value is None:
            continue
        if kind is float and isinstance(value, int) and not isinstance(value, bool):
            value = float(value)
        if not isinstance(value, kind) or (kind is int and isinstance(value, bool)):
            raise ValueError(f"{name} has the wrong type")
        kwargs[name] = value
    labels = raw.get("entity_labels")
    if labels is not None and not (
        isinstance(labels, dict)
        and all(isinstance(k, str) and isinstance(v, str) for k, v in labels.items())
    ):
        labels = _string_list(labels, "entity_labels")
    key = json.dumps(raw, sort_keys=True, separators=(",", ":"))
    return key, raw.get("ontology"), labels, kwargs


class Extractors:
    """A bounded cache of reference extractors, one per distinct schema."""

    def __init__(self, model):
        from neo4j_agent_memory.extraction.gliner2_extractor import GLiNER2Extractor
        from neo4j_agent_memory.ontology.models import OntologyDocument

        self._model = model
        self._extractor = GLiNER2Extractor
        self._document = OntologyDocument
        self._cache = OrderedDict()
        self._lock = threading.Lock()

    def get(self, schema):
        key, ontology, labels, kwargs = parse_schema(schema)
        with self._lock:
            if key in self._cache:
                self._cache.move_to_end(key)
                return self._cache[key]
            document = self._document.model_validate(ontology) if ontology else None
            extractor = self._extractor(
                self._model, ontology=document, entity_labels=labels, **kwargs
            )
            self._cache[key] = extractor
            if len(self._cache) > MAX_CACHED_SCHEMAS:
                self._cache.popitem(last=False)
            return extractor


def request_options(payload):
    if not isinstance(payload, dict):
        raise ValueError("request must be an object")
    relations = payload.get("extract_relations", True)
    if not isinstance(relations, bool):
        raise ValueError("extract_relations must be a boolean")
    return _string_list(payload.get("entity_types"), "entity_types"), relations


def extract(payload, extractors, inference_lock):
    if not isinstance(payload, dict) or not isinstance(payload.get("text"), str):
        raise ValueError("text must be a string")
    entity_types, relations = request_options(payload)
    extractor = extractors.get(payload.get("schema"))
    with inference_lock:
        result = asyncio.run(
            extractor.extract(
                payload["text"], entity_types=entity_types, extract_relations=relations
            )
        )
    return result.model_dump(mode="json")


def extract_batch(payload, extractors, inference_lock):
    texts = payload.get("texts") if isinstance(payload, dict) else None
    if not isinstance(texts, list) or any(not isinstance(text, str) for text in texts):
        raise ValueError("texts must be a list of strings")
    if len(texts) > MAX_BATCH_TEXTS:
        raise ValueError("too many texts")
    entity_types, relations = request_options(payload)
    extractor = extractors.get(payload.get("schema"))
    with inference_lock:
        results = asyncio.run(
            extractor.extract_batch(
                texts, entity_types=entity_types, extract_relations=relations
            )
        )
    return {"results": [result.model_dump(mode="json") for result in results]}


def handler(extractors, health):
    # One inference at a time: the torch weights are shared by every schema.
    inference_lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        timeout = READ_TIMEOUT_SECONDS

        def log_message(self, *_):
            pass  # Never log request text, paths or headers.

        def do_GET(self):
            if self.path != "/health":
                self.reply(404, {"error": "unknown endpoint"})
                return
            self.reply(200, health)

        def do_POST(self):
            routes = {
                "/extract": (extract, MAX_BODY),
                "/extract_batch": (extract_batch, MAX_BATCH_BODY),
            }
            if self.path not in routes:
                self.reply(404, {"error": "unknown endpoint"})
                return
            run, limit = routes[self.path]
            try:
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= limit:
                    raise ValueError("invalid body length")
                payload = json.loads(self.rfile.read(length))
                result = run(payload, extractors, inference_lock)
            except (TimeoutError, OSError):
                self.reply(408, {"error": "request body not received in time"})
                return
            except (ValueError, UnicodeError):
                self.reply(400, {"error": "invalid extraction request"})
                return
            except Exception:
                self.reply(500, {"error": "GLiNER2 extraction failed"})
                return
            self.reply(200, result)

        def reply(self, status, payload):
            data = json.dumps(payload).encode("utf-8")
            self.close_connection = True
            try:
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
            except OSError:
                pass  # Peer already gone; nothing left to report.

    return Handler


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", type=Path, required=True,
                        help="Local GLiNER2.5 checkpoint directory (no download)")
    parser.add_argument("--port", type=int, default=8766)
    args = parser.parse_args()
    if not args.model.is_dir():
        parser.error("model must be an existing local directory")
    extractors = Extractors(str(args.model))
    try:
        from importlib.metadata import version

        gliner2_version = version("gliner2")
    except Exception:
        gliner2_version = "unknown"
    health = {"status": "ok", "model": args.model.name, "gliner2_version": gliner2_version}
    server = ThreadingHTTPServer(("127.0.0.1", args.port), handler(extractors, health))
    server.daemon_threads = True
    server.serve_forever()


if __name__ == "__main__":
    main()
