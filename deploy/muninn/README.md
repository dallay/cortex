# Muninn private deployment pilot

This local Docker Compose stack keeps Neo4j on an internal network and exposes
no host ports. The client starts a fresh Muninn container over stdio on demand.
The dedicated Neo4j volume survives container restarts and ordinary
`docker compose down`. This is a single-operator pilot, not a public MCP
service or a multi-tenant deployment. Docker access is part of the trust
boundary.

## Start

Use a released OCI version from GHCR or an immutable image digest. The image
reference in the example is a placeholder; substitute an existing release.
A freshly built local image tag also works for development.

```bash
cd deploy/muninn
export MUNINN_IMAGE='ghcr.io/dallay/muninn:<version>'
export MUNINN_OWNER='local-pilot'
export MUNINN_NEO4J_AUTH_FILE="$PWD/.secrets/neo4j.auth"

# Run only for a new pilot. Keep this secret across restarts.
umask 077
mkdir -p .secrets
chmod 0700 .secrets
if test ! -e "$MUNINN_NEO4J_AUTH_FILE"; then
  password=$(openssl rand -hex 32) &&
    printf 'neo4j/%s\n' "$password" >"$MUNINN_NEO4J_AUTH_FILE"
  unset password
fi
chmod 0444 "$MUNINN_NEO4J_AUTH_FILE"

docker compose up --detach --wait neo4j
docker compose run --rm -T --no-deps muninn schema
docker compose run --rm -T --no-deps muninn doctor
```

Local Compose file secrets are bind-mounted. On desktop Docker engines, use a
checkout and secret directory available through the engine’s local file sharing
(e.g. under your home directory). The individual file is readable
to the container UIDs, while its parent directory restricts host access to
the operator. The password is not embedded in the YAML, service environment
configuration, or command arguments. It is loaded into the process environment
inside the container. Docker administrators can see pilot data and must be
trusted. For subsequent shells, repeat the three non-secret exports above or
keep them in an ignored local `.env` file next to the Compose manifest.

The isolated pilot sets embeddings to `none`. Exact session-context reads and
writes are supported, but semantic search quality is not exercised and no
external model provider is used. Use only approved non-secret test data.

## Connect a native MCP client

Launch this command with the pilot directory as its working directory and
the above environment exported:

```bash
docker compose run --rm -T --no-deps muninn
```

It serves the `core` profile using native MCP `2026-07-28` over newline-framed
stdio. Use `server/discover` and provide protocol and capability metadata on
each request. For example, inventory the tools using the same entry point:

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}' |
  docker compose run --rm -T --no-deps muninn
```

The six tools are `memory_search`, `memory_get_context`,
`memory_store_message`, `memory_add_entity`, `memory_add_preference`, and
`memory_add_fact`. Do not assume compatibility with an arbitrary MCP client.
Verify the exact client version before configuring it. The owner scope comes
from the trust boundary, not the client; it is not user authentication.
Messages and preferences are owner-scoped, but the core entity and fact
operations do not key all graph data by owner. Use one database volume per
single trust group, never share this stack with unrelated users, and don't
publish Neo4j or MCP on a host interface.

### OpenCode 2.4.5

For a client supporting the native protocol, merge this entry into the MCP
configuration. Replace the absolute Compose path below, start OpenCode from
a shell with the pilot variables exported, and check `opencode mcp list`.
Do not put the database password in the client configuration. The schema was
parsed by OpenCode 2.4.5, but its standalone runtime did not register the server
in the isolated smoke environment. Treat this snippet as optional until the
actual OpenCode session lists Muninn. The native stdio smoke is independent.

```json
{
  "mcp": {
    "servers": {
      "muninn": {
        "type": "local",
        "command": [
          "docker", "compose", "-f", "/absolute/path/to/deploy/muninn/compose.yaml",
          "run", "--rm", "-T", "--no-deps", "muninn"
        ],
        "protocol": "2026-07-28"
      }
    }
  }
}
```

The `protocol` field is required for Muninn; OpenCode defaults to the legacy
wire protocol if it is omitted. See the [OpenCode MCP protocol reference][protocol].

[protocol]: https://opencode.ai/docs/mcp-servers/#protocol-version

## Verify or stop

The smoke check starts its **own disposable Compose project** and removes only
that project's containers, network and data. It verifies the real image, native
MCP discovery/tool list, a synthetic write, owner-override rejection and context
retrieval after stopping and recreating Neo4j against the retained temporary
volume. It needs no credentials from your pilot.

```bash
python3 smoke.py
```

To stop the actual pilot without deleting its data:

```bash
docker compose down
```

Do not use `docker compose down --volumes` on a pilot you want to keep. Retain the
credential file and verify a backup and restore before relying on any pilot
data as the only copy.
