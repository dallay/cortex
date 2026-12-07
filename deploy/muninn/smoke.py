#!/usr/bin/env python3
"""Exercise a candidate image against a new, disposable Compose project only."""

import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import uuid


CORE_TOOLS = {
    "memory_add_entity",
    "memory_add_fact",
    "memory_add_preference",
    "memory_get_context",
    "memory_search",
    "memory_store_message",
}
META = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": {},
}


def request(request_id, method, **params):
    return {
        "jsonrpc": "2.0",
        "id": request_id,
        "method": method,
        "params": {"_meta": META, **params},
    }


def expect(condition, message):
    if not condition:
        raise RuntimeError(message)


def main():
    image = os.environ.get("MUNINN_IMAGE")
    if not image:
        raise SystemExit("Set MUNINN_IMAGE to the release or local test image.")
    # Local desktop engines commonly share HOME but not the host system temp directory.
    with tempfile.TemporaryDirectory(prefix=".muninn-smoke-", dir=Path.home()) as directory:
        auth = Path(directory) / "neo4j.auth"
        auth.write_text(f"neo4j/{secrets.token_urlsafe(32)}\n", encoding="utf-8")
        # Docker Compose bind-mounts the single file for unprivileged UIDs.
        # The temporary host directory itself stays mode 0700.
        auth.chmod(0o444)
        project = f"muninn-smoke-{uuid.uuid4().hex}"
        compose = [
            "docker", "compose", "--project-name", project, "--profile", "client",
            "--file", str(Path(__file__).with_name("compose.yaml").resolve()),
        ]
        env = {
            **os.environ,
            "MUNINN_IMAGE": image,
            "MUNINN_NEO4J_AUTH_FILE": str(auth),
            "MUNINN_OWNER": "smoke-owner",
        }

        def run(*args, stdin=None, capture=False):
            return subprocess.run(
                [*compose, *args], env=env, input=stdin, text=True,
                stdout=subprocess.PIPE if capture else None,
                check=True, timeout=600,
            ).stdout

        def mcp(*requests):
            wire = "\n".join(json.dumps(item) for item in requests) + "\n"
            output = run("run", "--rm", "-T", "--no-deps", "muninn", stdin=wire, capture=True)
            responses = [json.loads(line) for line in output.splitlines()]
            expect([item.get("id") for item in responses] == [
                item["id"] for item in requests
            ], "Expected one JSON-RPC response per request, in order.")
            expect(all(item.get("jsonrpc") == "2.0" for item in responses), "Invalid JSON-RPC response.")
            expect(all("error" not in item and "result" in item for item in responses), "Unexpected JSON-RPC error.")
            return [item["result"] for item in responses]

        try:
            config = json.loads(run("config", "--format", "json", capture=True))
            expect(set(config["services"]) == {"neo4j", "muninn"}, "Unexpected set of pilot services.")
            expect(config["networks"]["memory"]["internal"], "Pilot network is not internal.")
            expect(all(not entry.get("ports") for entry in config["services"].values()), "Pilot has a published port.")
            run("up", "--detach", "--wait", "--wait-timeout", "150", "neo4j")
            run("run", "--rm", "-T", "--no-deps", "muninn", "schema")
            session = f"session-{uuid.uuid4().hex}"
            marker = f"Muninn pilot smoke {uuid.uuid4().hex}"
            discovery, listing, stored, rejected = mcp(
                request(1, "server/discover"),
                request(2, "tools/list"),
                request(3, "tools/call", name="memory_store_message", arguments={
                    "session_id": session, "role": "user", "content": marker,
                }),
                request(4, "tools/call", name="memory_get_context", arguments={
                    "session_id": session, "user_identifier": "other-owner",
                }),
            )
            expect(discovery.get("supportedVersions") == ["2026-07-28"], "Unexpected MCP protocol.")
            expect({tool["name"] for tool in listing["tools"]} == CORE_TOOLS, "Unexpected MCP tool catalogue.")
            expect(not stored.get("isError") and marker in json.dumps(stored), "MCP failed to persist the synthetic message.")
            expect(rejected.get("isError"), "MCP accepted a caller-supplied owner.")
            # Recreate Neo4j and reconnect a fresh client against the retained named volume.
            run("down")
            run("up", "--detach", "--wait", "--wait-timeout", "150", "neo4j")
            (context,) = mcp(request(
                5, "tools/call", name="memory_get_context", arguments={"session_id": session},
            ))
            expect(not context.get("isError") and marker in json.dumps(context), "Synthetic message did not survive service recreation.")
            print("Muninn pilot: private network, six core tools, owner override rejected, persistence verified.")
        finally:
            run("down", "--volumes", "--remove-orphans")


if __name__ == "__main__":
    main()
