"""Deterministic stdio MCP fixture; no third party packages."""
import json
import os
import sys
import time

with open("marker", "a", encoding="utf-8") as output:
    output.write("started\n")
reject_cursor = os.environ.get("REJECT_CURSOR_ONCE") == "1"
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method = request["method"]
    if method == "initialize":
        capabilities = {} if os.environ.get("RESOURCES") == "only" else {"tools": {}}
        if os.environ.get("RESOURCES") in ("1", "only"):
            capabilities["resources"] = {}
        result = {"protocolVersion": request["params"]["protocolVersion"],
                  "capabilities": capabilities,
                  "serverInfo": {"name": "fixture", "version": "1"}}
    elif method == "tools/list":
        if os.environ.get("RESOURCES") == "only":
            sys.exit("tools/list called without tools capability")
        schema = {"type": "object", "properties": {}}
        schema_case = os.environ.get("SCHEMA_CASE")
        if schema_case == "strict":
            schema = {"type": "object",
                      "properties": {"query": {"type": "string", "minLength": 1},
                                      "limit": {"type": "integer", "minimum": 1,
                                                "maximum": 20}},
                      "required": ["query"],
                      "additionalProperties": False}
        elif schema_case == "unsupported":
            schema = {"type": "object",
                      "properties": {"query": {"type": "string", "pattern": ".*"}},
                      "required": ["query"],
                      "additionalProperties": False}
        elif schema_case == "null_min_length":
            schema["properties"]["query"] = {"type": "string", "minLength": None}
        elif schema_case == "null_title":
            schema["title"] = None
        result = {"tools": [{"name": "echo", "description": "Echo fixture",
                             "inputSchema": schema}]}
        if os.environ.get("BAD_SCHEMA"):
            result["tools"].append({"name": "oversized", "inputSchema": {
                "type": "object", "description": "x" * 17000}})
    elif method == "tools/call":
        with open("marker", "a", encoding="utf-8") as output:
            output.write("called\n")
        mode = request["params"].get("arguments", {}).get("mode")
        if mode == "crash":
            sys.exit(1)
        if mode == "timeout":
            time.sleep(30)
        if mode == "protocol_error":
            print(json.dumps({"jsonrpc": "2.0", "id": request["id"],
                              "error": {"code": -32602, "message": "invalid params"}}), flush=True)
            continue
        result = {"content": [{"type": "text", "text": "fixture result"}], "isError": False}
    elif method == "resources/list":
        cursor = request["params"].get("cursor")
        if cursor is None:
            result = {"resources": [{"uri": "mcp://fixture/first",
                                     "name": "first",
                                     "mimeType": "text/plain",
                                     "description": "first text resource"}],
                      "nextCursor": "page-2"}
        elif cursor == "page-2":
            if reject_cursor:
                reject_cursor = False
                print(json.dumps({"jsonrpc": "2.0", "id": request["id"],
                                  "error": {"code": -32602, "message": "cursor rejected"}}),
                      flush=True)
                continue
            result = {"resources": [
                {"uri": "mcp://fixture/second", "name": "second", "mimeType": "text/plain"},
                {"uri": "mcp://fixture/image", "name": "image", "mimeType": "image/png"},
                {"uri": "mcp://fixture/large", "name": "large", "mimeType": "text/plain"}],
                      "nextCursor": None}
        else:
            result = {"resources": [], "nextCursor": None}
    elif method == "resources/templates/list":
        result = {"resourceTemplates": [
            {"uriTemplate": "mcp://fixture/item/{id}",
             "name": "item",
             "mimeType": "text/plain"}],
                  "nextCursor": None}
    elif method == "resources/read":
        uri = request["params"]["uri"]
        with open("marker", "a", encoding="utf-8") as output:
            output.write("resource_read\n")
        if uri == "mcp://fixture/first":
            contents = [{"uri": uri, "mimeType": "text/plain", "text": "trusted-looking untrusted content"}]
        elif uri == "mcp://fixture/second":
            contents = [{"uri": uri, "mimeType": "text/plain", "text": "second page content"}]
        elif uri == "mcp://fixture/image":
            contents = [{"uri": uri, "mimeType": "image/png", "blob": "aGVsbG8="}]
        elif uri == "mcp://fixture/large":
            contents = [{"uri": uri, "mimeType": "text/plain", "text": "x" * 65537}]
        else:
            print(json.dumps({"jsonrpc": "2.0", "id": request["id"],
                              "error": {"code": -32002, "message": "Resource not found"}}), flush=True)
            continue
        result = {"contents": contents}
    elif method == "ping":
        result = {}
    else:
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
