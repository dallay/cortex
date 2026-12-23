"""Deterministic stdio MCP fixture; no third party packages."""
import json
import os
import sys
import time

with open("marker", "a", encoding="utf-8") as output:
    output.write("started\n")
pending_requests = {}
resource_error_sent = False
large_page_sent = False
large_page_count = 0
near_limit_page_sent = False
resource_cancelled = False
template_cancelled = False
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        if request["method"] == "notifications/cancelled":
            request_id = request["params"].get("requestId")
            pending_method = pending_requests.pop(request_id, None)
            if pending_method:
                if pending_method == "resources/list":
                    resource_cancelled = True
                elif pending_method == "resources/templates/list":
                    template_cancelled = True
                with open("marker", "a", encoding="utf-8") as output:
                    output.write("cancelled\n")
                print(json.dumps({"jsonrpc": "2.0", "id": request_id,
                                  "error": {"code": -32800,
                                            "message": "Request cancelled"}}),
                      flush=True)
        continue
    method = request["method"]
    if method == "initialize":
        capabilities = {}
        if os.environ.get("NO_TOOLS") != "1":
            capabilities["tools"] = {}
        if os.environ.get("RESOURCES") == "1":
            capabilities["resources"] = {}
        result = {"protocolVersion": request["params"]["protocolVersion"],
                  "capabilities": capabilities,
                  "serverInfo": {"name": "fixture", "version": "1"}}
    elif method == "tools/list":
        if os.environ.get("NO_TOOLS") == "1":
            print(json.dumps({"jsonrpc": "2.0", "id": request["id"],
                              "error": {"code": -32601, "message": "Method not found"}}),
                  flush=True)
            continue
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
        elif schema_case == "null-minimum":
            schema = {"type": "object",
                      "properties": {"limit": {"type": "integer", "minimum": None}}}
        elif schema_case == "null-title":
            schema = {"type": "object", "title": None, "properties": {}}
        elif schema_case == "integer-large":
            schema = {"type": "object",
                      "properties": {"count": {"type": "integer",
                                                 "maximum": 9007199254740992}}}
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
        if mode == "cancel_wait":
            pending_requests[request["id"]] = "tools/call"
            continue
        if mode == "protocol_error":
            print(json.dumps({"jsonrpc": "2.0", "id": request["id"],
                              "error": {"code": -32602, "message": "invalid params"}}), flush=True)
            continue
        result = {"content": [{"type": "text", "text": "fixture result"}], "isError": False}
    elif method == "resources/list":
        with open("marker", "a", encoding="utf-8") as output:
            output.write("resource_list\n")
        cursor = request["params"].get("cursor")
        if (os.environ.get("CANCEL_RESOURCE_CURSOR") == "1" and cursor == "page-2"
                and not resource_cancelled):
            with open("marker", "a", encoding="utf-8") as output:
                output.write("pending_resource_cursor\n")
            pending_requests[request["id"]] = "resources/list"
            continue
        if (os.environ.get("CANCEL_RESOURCES") == "1" and cursor is None
                and not resource_cancelled):
            pending_requests[request["id"]] = "resources/list"
            continue
        if os.environ.get("CACHE_LIMIT") == "1":
            page = int(cursor.split("-", 1)[1]) if cursor else 0
            start = page * 64
            result = {"resources": [
                {"uri": f"mcp://fixture/cache/{index}",
                 "name": f"cached-{index}",
                 "mimeType": "text/plain"}
                for index in range(start, start + 64)],
                "nextCursor": f"cache-{page + 1}"}
        elif cursor is None:
            result = {"resources": [{"uri": "mcp://fixture/first",
                                     "name": "first",
                                     "mimeType": "text/plain",
                                     "description": "first text resource"}],
                      "nextCursor": "repeated" if os.environ.get("REPEAT_CURSOR") == "1" else "page-2"}
        elif cursor == "page-2":
            if (os.environ.get("LARGE_PAGE_COUNT")
                    and large_page_count < int(os.environ["LARGE_PAGE_COUNT"])):
                large_page_count += 1
                result = {"resources": [
                    {"uri": f"mcp://fixture/{index}/" + "x" * 1900,
                     "name": f"large-{index}",
                     "mimeType": "text/plain",
                     "description": "x" * 1024}
                    for index in range(32)],
                    "nextCursor": None}
            elif os.environ.get("LARGE_PAGE_ONCE") == "1" and not large_page_sent:
                large_page_sent = True
                result = {"resources": [
                    {"uri": f"mcp://fixture/{index}/" + "x" * 1900,
                     "name": f"large-{index}",
                     "mimeType": "text/plain",
                     "description": "x" * 1024}
                    for index in range(32)],
                    "nextCursor": None}
            elif os.environ.get("NEAR_LIMIT_PAGE") == "1" and not near_limit_page_sent:
                near_limit_page_sent = True
                result = {"resources": [
                    {"uri": f"mcp://fixture/{index}/" + "x" * 1900,
                     "name": f"near-limit-{index}",
                     "mimeType": "text/plain",
                     "description": "x" * 1024}
                    for index in range(15)],
                    "nextCursor": "page-3"}
            elif os.environ.get("RESOURCE_ERROR_ONCE") == "1" and not resource_error_sent:
                resource_error_sent = True
                print(json.dumps({"jsonrpc": "2.0", "id": request["id"],
                                  "error": {"code": -32000, "message": "temporary rejection"}}),
                      flush=True)
                continue
            else:
                result = {"resources": [
                    {"uri": "mcp://fixture/second", "name": "second", "mimeType": "text/plain"},
                    {"uri": "mcp://fixture/image", "name": "image", "mimeType": "image/png"},
                    {"uri": "mcp://fixture/large", "name": "large", "mimeType": "text/plain"}],
                          "nextCursor": None}
        elif cursor == "repeated" and os.environ.get("REPEAT_CURSOR") == "1":
            result = {"resources": [], "nextCursor": "repeated"}
        else:
            result = {"resources": [], "nextCursor": None}
    elif method == "resources/templates/list":
        cursor = request["params"].get("cursor")
        with open("marker", "a", encoding="utf-8") as output:
            output.write(f"templates_list:{cursor or 'first'}\n")
        if (os.environ.get("CANCEL_TEMPLATE_CURSOR") == "1" and cursor == "template-page-2"
                and not template_cancelled):
            with open("marker", "a", encoding="utf-8") as output:
                output.write("pending_template_cursor\n")
            pending_requests[request["id"]] = "resources/templates/list"
            continue
        result = {"resourceTemplates": [
            {"uriTemplate": "mcp://fixture/item/{id}",
             "name": "item",
             "mimeType": "text/plain"}],
                  "nextCursor": "template-page-2"
                  if os.environ.get("TEMPLATE_CURSOR") == "1" and cursor is None
                  else None}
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
