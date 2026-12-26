# Deployment Guide

This guide covers deploying Rook as a production AI gateway, either locally with Docker or in a cloud environment.

## Prerequisites

- Docker (for containerized deployment)
- [Ollama Cloud API key](https://ollama.com/settings/keys) (for cloud providers)

## Environment Variables

Rook requires several environment variables depending on the features you enable:

### Required for Provider CRUD (`provider_crud.enabled = true`)

```bash
# Encryption passphrase (min 12 characters, keep secret!)
ENCRYPTION_PASSPHRASE="your-secure-passphrase-here"

# Encryption salt (generate once with: openssl rand -base64 16 | tr -d '=' | tr '+/' '-_')
ENCRYPTION_SALT="Z3G83UBdTUkfGGWr-QDnQg"
```

### Persistent signing secret

```bash
# Optional when the persistent secret file is available; generate and store securely for production
API_KEY_HASH_SECRET="$(openssl rand -hex 32)"
```

Rook also derives its CSRF signing key from this secret using a separate HMAC domain label. Rook never uses the API key secret directly as the CSRF key. If this variable is unset, Rook stores `api_key_secret.key` beside the database and uses it as the source secret. This file is created even when client API key authentication is disabled. For in-memory SQLite, Rook uses a transient secret, so CSRF tokens do not survive process restarts.

The configured or persisted source secret must contain at least 32 bytes. This length check does not prove entropy: generate the value with a cryptographically secure random generator (for example, `openssl rand -hex 32`) and do not use a human-chosen phrase.

> **⚠️ CRITICAL**: Keep the secret stable. If `API_KEY_HASH_SECRET` changes, existing API keys become invalid and previously issued CSRF tokens fail validation. See [API Key Troubleshooting](../api-key-troubleshooting.md) for API key recovery steps.

**⚠️ Upgrade note:** An installation whose configured or persisted secret contains fewer than 32 bytes fails to start after this update. Replace the secret with one of at least 32 bytes **before** starting the new version. Replacing the secret invalidates the existing API keys and the CSRF tokens already issued, so the affected API keys must be reissued.

When multiple Rook replicas share the same sessions database, they MUST also use the same `API_KEY_HASH_SECRET` or share the persistent `api_key_secret.key` file beside that database. Otherwise, a replica cannot validate CSRF tokens issued by another replica. Keep the clocks of those replicas synchronized: token validation tolerates up to 60 seconds of divergence.

### Optional

```bash
# Log level (default: info)
RUST_LOG=info

# Config file path (default: ~/.cortex/rook/config.toml)
ROOK_CONFIG=/app/config/rook.toml
```

### Dashboard Browser and OAuth Origins

For a dashboard at `https://rook.example.com:8443`, pass this environment variable to Rook:

```bash
ALLOWED_ORIGINS=https://rook.example.com:8443
```

For Docker use `-e ALLOWED_ORIGINS="https://rook.example.com:8443"`; for Compose add it under `environment`. Use the public dashboard origin, including its scheme and port, when deploying behind a reverse proxy. Register `https://rook.example.com:8443/api/oauth/callback` with the OAuth provider.

`ALLOWED_ORIGINS` replaces the three default CORS origins: `http://localhost:3000`, `http://localhost:4747`, and `http://127.0.0.1:3000`. Browser origins match entries exactly; different ports and subdomains need separate entries. Wildcard (`*`) entries are unsupported and fail closed, disabling all cross-origin browser access with a warning. Use explicit origins only; wildcard CORS is unsafe with cookie-authenticated management routes. Non-loopback OAuth callbacks also require an explicit HTTPS origin, matched by scheme, host, and effective port.

Loopback OAuth callbacks (`localhost`, `127.0.0.1`, `[::1]`) may use HTTP or HTTPS on any port without an entry. Every callback must use `/api/oauth/callback` with no credentials, query, or fragment. This exception does not expand CORS permissions. See [configuration](configuration.md#browser-origins-and-oauth-callbacks) for the full contract.

## Docker Deployment

### Build the Image

The release `Dockerfile` consumes a prepared binary context; it is not a
source-build Dockerfile. Build a local Rook binary first and place it at the
architecture-specific context path:

```bash
# Build on a Linux/amd64 host, or cross-compile this target with the required
# Linux linker/toolchain installed. Example: linux/amd64.
cargo build --locked --release --target x86_64-unknown-linux-gnu -p rook
mkdir -p docker-context
cp target/x86_64-unknown-linux-gnu/release/rook docker-context/rook-amd64
cp apps/rook/Dockerfile docker-context/Dockerfile
docker build --platform linux/amd64 -f docker-context/Dockerfile -t rook:local docker-context

# Alternatively, on a separate native Linux/arm64 host with Bookworm-compatible glibc:
cargo build --locked --release --target aarch64-unknown-linux-gnu -p rook
mkdir -p docker-context
cp apps/rook/Dockerfile docker-context/Dockerfile
cp target/aarch64-unknown-linux-gnu/release/rook docker-context/rook-arm64
docker build --platform linux/arm64 -f docker-context/Dockerfile -t rook:local docker-context
```

The runtime image selects `rook-amd64` or `rook-arm64` from `TARGETARCH`. Provide a Linux binary for the selected architecture. Future multi-architecture registry releases contain both verified platforms under the same versioned index; historical single-architecture versions remain unchanged. The image starts the binary with no subcommand, sets `ROOK_CONFIG=/app/config/rook.toml`, and exposes port `3773`. Mount persistent database data at `/app/data`; the health check sends `Host: localhost` to satisfy the local host policy.

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:06b1c6a4f99211399373f29858aceaafec735f1821cbe4ad60bd7e9f9c48452f -->

<!-- coderabbit-ai-generated-section:v1:e06e394b98903f777753204bf4683a45d469e4a866e3891bc5056c4df9a918c1 -->

### Run with Ollama Cloud

```bash
# Create config directory
mkdir -p rook-config

# Create config file (rook-config/rook.toml)
cat > rook-config/rook.toml << 'EOF'
[server]
host = "0.0.0.0"
port = 3773

[routing]
strategy = "priority"

[cache]
enabled = true
ttl_secs = 300

[database]
db_path = "/app/data/rook.db"

[auth.api_keys]
enabled = true
allow_env_fallback = false

[provider_crud]
enabled = true
EOF

# Validate and export the stable hash secret, then run the container
: "${API_KEY_HASH_SECRET:?set a stable API key hash secret}" &&
export API_KEY_HASH_SECRET &&
docker run -d \
  --name rook \
  -p 3773:3773 \
  -v $(pwd)/rook-config:/app/config:ro \
  -v rook-data:/app/data \
  -e ENCRYPTION_PASSPHRASE="your-secure-passphrase-min-12-chars" \
  -e ENCRYPTION_SALT="your-generated-salt" \
  -e API_KEY_HASH_SECRET \
  -e RUST_LOG=info \
  rook:latest

# Verify it's running
curl http://localhost:3773/health
```

### Docker Compose Example

```yaml
version: '3.8'

services:
  rook:
    image: rook:latest
    ports:
      - "3773:3773"
    volumes:
      - ./rook-config/rook.toml:/app/config/rook.toml:ro
      - rook-data:/app/data
    environment:
      - ENCRYPTION_PASSPHRASE=${ENCRYPTION_PASSPHRASE}
      - ENCRYPTION_SALT=${ENCRYPTION_SALT}
      - API_KEY_HASH_SECRET=${API_KEY_HASH_SECRET}
      - RUST_LOG=info
    healthcheck:
      test: [ "CMD", "curl", "-f", "http://localhost:3773/health" ]
      interval: 30s
      timeout: 5s
      retries: 3
    restart: unless-stopped

volumes:
  rook-data:
```

<!-- /coderabbit-ai-generated:v1 -->

### Sign in with ChatGPT on a private runtime (offline import)

Sign in with ChatGPT (ADR-0002) is opt-in via `[server.siwc] state_dir` and
Unix only. The browser sign-in never happens on the runtime: an administrator
signs in on their own machine and transfers the registration over SSH. The
state directory has a single owner: while the server runs, every
`rook auth siwc` command against the same directory fails with "in use by
another Rook process". That lock is never bypassed; maintenance is offline.

Run maintenance with the **same image tag**, the **same config file**, the
**same encryption environment** (`ROOK_SIWC_ENCRYPTION_PASSPHRASE`/`_SALT`,
or the provider CRUD key) and the **same state volume** as the server. With
Compose, `run` reuses the service definition and the image entrypoint is
`rook`, so no files are uploaded or copied out of the volume:

```bash
# Only for manual setup when the host ID has not yet been created.
docker compose stop rook
docker compose run --rm --no-deps rook auth siwc host-id
docker compose start rook
```

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:09709714bbb1e0980ec72aa5a6b3b704009432bdac7dc2c336f9a21cda602a6d -->

An opt-in runtime now creates its own stable host ID at startup. The host ID
is created once with an exclusive, no-follow create and is never
replaced or deleted by Rook. If `host-id` exists but is invalid (empty,
corrupt, shared or a symlink), for example after a crash during that first
create, every SIWC operation that needs it fails closed with "operator recovery
required". Rook cannot tell whether the ID was already used for authorization
or import. Stop Rook on the affected installation before repairing the file
and keep the invalid entry for your records.

- If the ID was used and you have a trusted backup of the original, restore
  it as an owner-only regular file (`0600`) at the original `host-id` path.
  Run `rook auth siwc host-id` and compare the reported ID with the backup.
  Restart Rook after the ID is verified (for Compose, `docker compose start rook`).
- If you cannot restore a previously used ID, retire the affected registrations
  before creating a new ID. Move their records out of the active
  `rook-siwc-v1/registrations` directory into private storage, and review
  connected apps in ChatGPT for sessions that may still be active. Remove the
  invalid `host-id` entry and run `rook auth siwc host-id` on the affected
  installation. Then sign in again on the administrator's machine and transfer
  the new registrations. Restart Rook if the import procedure did not restart
  it, then explicitly repin the affected client keys to the new registration IDs.
- If you have established that the installation never authorized or imported
  a registration with that ID, remove the invalid entry and run
  `rook auth siwc host-id` again, then restart Rook.

<!-- /coderabbit-ai-generated:v1 -->

The remote command used by `rook auth siwc connect` and `rook auth siwc transfer` is fixed:
`rook auth siwc import`. For a containerized runtime, dedicate an SSH key to
imports and pin it to a forced command in the VM's `authorized_keys`, so the
key can do nothing else and the client's command line is ignored:

```text
restrict,command="/usr/local/sbin/rook-siwc-import" ssh-ed25519 AAAA… rook-siwc-import
```

```bash
#!/bin/sh
# /usr/local/sbin/rook-siwc-import (root-owned, 0755)
set -eu
cd /srv/rook
docker compose stop rook >/dev/null 2>&1
status=0
docker compose run --rm --no-deps -T rook auth siwc import || status=$?
docker compose start rook >/dev/null 2>&1
exit "$status"
```

The wrapper must print nothing else on stdout. Guided connect uses a
bounded handshake before the bundle and a single bound result afterward;
legacy transfer accepts only the single confirmation line. Extra output can
make the outcome unknown (the local copy then stays `transfer_pending` and
unusable until reconciled). Confirm the brief runtime downtime deliberately;
the dashboard never stops or starts a server.

#### Guided connect (recommended)

Install the same Rook CLI version on your own Unix computer, verify the SSH
host key independently, and open **Providers → Sign in with ChatGPT → Connect
ChatGPT** in the private dashboard. Enter the SSH destination for the trusted
import wrapper or offline runtime. Copy the generated command, which binds
it to the runtime host ID:

```bash
rook auth siwc connect --to ops@rook-vm --expect-host-id urn:uuid:<runtime-id>
```

Replace the illustrative ID with the complete value shown in the dashboard.
The local terminal asks for explicit consent before creating local key material
or opening the browser. Rook uses a dedicated `~/.cortex/rook/siwc-connect`
owner-only key and encrypted store, independent of the runtime's key, dotenv,
and normal Rook configuration. This command is interactive; it cannot start
runtime maintenance automatically except through the operator's separately
trusted forced-command wrapper described above. If the running runtime holds
the store lock, the offline importer must refuse rather than bypass it.

The SSH peer must prove the expected host ID with a fresh challenge on the
same authenticated connection before the client sends the credential bundle.
Old importers, wrong IDs, expired challenges and malformed frames do not
trigger a downgrade to legacy transfer. If no bundle was sent or the import
was conclusively rejected, use the registration ID shown by the terminal to
resume without a second sign-in:

```bash
rook auth siwc connect --account <id> --to ops@rook-vm --expect-host-id urn:uuid:<runtime-id>
rook auth siwc connect-status
```

If the transfer outcome is unknown, the local registration is unusable until
you verify that exact ID on the runtime. Only after checking, reconcile with
one of the following commands (never guess or retry a pending transfer):

```bash
rook auth siwc connect-resolve --account <id> --imported
rook auth siwc connect-resolve --account <id> --not-imported
```

The dashboard checks for newly arrived registrations; it does not certify
which transfer created one. Match the registration ID against your terminal's
confirmed result. Restore service after the offline import.

#### Explicit legacy login and transfer (advanced)

The administrator's machine needs its own SIWC setup before
`rook auth siwc login`, independent of the remote runtime: a local Rook
configuration with its own `[server.siwc]` section (a local, owner-only
`state_dir`) and its own encryption key, either
`ROOK_SIWC_ENCRYPTION_PASSPHRASE`/`_SALT` or the provider CRUD key. Without
required local configuration the CLI fails before sign-in. The runtime's
configuration and encryption environment are not used or needed locally.
Provider CRUD defaults to enabled and requires local `ENCRYPTION_PASSPHRASE`
and `ENCRYPTION_SALT` even with the dedicated SIWC encryption pair. For a CLI-only
installation, you may instead set `[provider_crud]` `enabled = false` in its
local configuration and provide the SIWC-specific encryption pair.
Then, from the administrator's machine (host keys must already be trusted):

```bash
rook auth siwc login --label "Personal"          # Continue with ChatGPT
rook auth siwc transfer --account <id> --to ops@rook-vm
```

The runtime keeps its own host ID; the registration's `authorized_host_id`
(the administrator machine's) is metadata only. OpenAI does not provide
host-specific usage attribution or plan-access revocation for transferred
sessions. On disconnect, Rook attempts renewable-session revocation and
reports whether OpenAI confirmed it; local credentials are cleared and dispatch
stops even if that confirmation is unavailable. Runtime-side reauthorization is
not part of this slice. If refresh is rejected, disconnect the unusable
registration, perform a new authorized local sign-in and transfer, and explicitly
repin the client key to the new registration ID. Never reuse an old refresh token.

### Environment File

Create a `.env` file (never commit this to version control):

```bash
# Required for provider_crud
ENCRYPTION_PASSPHRASE=your-secure-passphrase-min-12-chars
ENCRYPTION_SALT=Z3G83UBdTUkfGGWr-QDnQg

# Optional override. Generate the value separately with `openssl rand -hex 32`
# and paste the result here.
API_KEY_HASH_SECRET=paste-the-generated-value-here
```

The `.env` loader does not run command substitution. It stores the value
literally, so `API_KEY_HASH_SECRET=$(openssl rand -hex 32)` keeps the
23-character text `$(openssl rand -hex 32)` as the secret. That value is
shorter than the 32-byte minimum, and Rook refuses to start. Run
`openssl rand -hex 32` in a shell, copy the resulting 64 hexadecimal
characters, and paste them into the variable.

## Adding Providers

After Rook is running, add providers via the REST API:

### Via curl

```bash
# Add Ollama Cloud provider
curl -X POST http://localhost:3773/api/providers \
  -H "Content-Type: application/json" \
  -d '{
    "name": "ollama-cloud-primary",
    "provider_kind": "ollama-cloud",
    "auth_type": "api_key",
    "credentials": {
      "api_key": "ollama-xxxxxxxxxxxxxxxx"
    },
    "is_active": true,
    "priority": 1
  }'

# Verify provider was added
curl http://localhost:3773/api/providers
```

### Via Dashboard

1. Navigate to `http://localhost:3773/providers`
2. Click "Add Provider"
3. Select "Ollama Cloud"
4. Enter your API key from [ollama.com/settings/keys](https://ollama.com/settings/keys)
5. Click "Test Connection" to verify
6. Click "Save"

## Testing the Gateway

```bash
# List available models
curl http://localhost:3773/v1/models \
  -H "Authorization: Bearer your-client-api-key"

# Non-streaming request
curl -X POST http://localhost:3773/v1/chat/completions \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer your-client-api-key" \
  -d '{
    "model": "llama3.2",
    "messages": [{"role": "user", "content": "Hello!"}]
  }'

# Streaming request
curl -X POST http://localhost:3773/v1/chat/completions \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer your-client-api-key" \
  -d '{
    "model": "llama3.2",
    "messages": [{"role": "user", "content": "Count to 5"}],
    "stream": true
  }'
```

## Health Checks

```bash
# Overall health
curl http://localhost:3773/health

# Per-provider health (after providers are added)
curl http://localhost:3773/api/telemetry/summary
```

## Production Checklist

- [ ] Generate and securely store `ENCRYPTION_PASSPHRASE` and `ENCRYPTION_SALT`
- [ ] Use a persistent database path (not in-memory)
- [ ] Enable `auth.api_keys` for production if exposing to network
- [ ] Configure rate-limiting if needed
- [ ] Set up monitoring/log aggregation
- [ ] Use a reverse proxy (nginx, Caddy, etc.) for TLS termination
- [ ] Consider adding health checks and auto-restart policies

## Kubernetes Deployment

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: rook
spec:
  replicas: 2
  selector:
    matchLabels:
      app: rook
  template:
    metadata:
      labels:
        app: rook
    spec:
      containers:
        - name: rook
          image: rook:latest
          ports:
            - containerPort: 3773
          env:
            - name: ENCRYPTION_PASSPHRASE
              valueFrom:
                secretKeyRef:
                  name: rook-secrets
                  key: passphrase
            - name: ENCRYPTION_SALT
              valueFrom:
                secretKeyRef:
                  name: rook-secrets
                  key: salt
            - name: RUST_LOG
              value: "info"
          volumeMounts:
            - name: config
              mountPath: /app/config
              readOnly: true
            - name: data
              mountPath: /app/data
          resources:
            requests:
              memory: "128Mi"
              cpu: "250m"
            limits:
              memory: "512Mi"
              cpu: "1000m"
          livenessProbe:
            httpGet:
              path: /health
              port: 3773
            initialDelaySeconds: 10
            periodSeconds: 30
          readinessProbe:
            httpGet:
              path: /health
              port: 3773
            initialDelaySeconds: 5
            periodSeconds: 10
      volumes:
        - name: config
          configMap:
            name: rook-config
        - name: data
          persistentVolumeClaim:
            claimName: rook-data
---
apiVersion: v1
kind: Service
metadata:
  name: rook
spec:
  type: LoadBalancer
  ports:
    - port: 80
      targetPort: 3773
  selector:
    app: rook
```

## Generating Secrets

```bash
# Generate encryption salt
openssl rand -base64 16 | tr -d '=' | tr '+/' '-_'
# Example output: Z3G83UBdTUkfGGWr-QDnQg

# Generate API key hash secret
openssl rand -hex 32
# Example output: a1b2c3d4e5f6...

# Generate a client API key (for auth.api_keys)
openssl rand -hex 32
# Example output: rk_live_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
```
