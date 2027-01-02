#!/bin/bash
# =============================================================================
# E2E Test Runner — Full Playwright Suite
#
# Starts a rook server container, seeds admin + provider, then runs all
# Playwright e2e specs: api-keys, providers, login, and vue.
#
# Prerequisites:
#   - Docker must be running
#   - Build the image first: docker build -f Dockerfile.dev -t rook:e2e-api-keys .
#   - Dashboard deps installed: pnpm install (from repository root)
#
# Usage:
#   ./dev/e2e/run-api-keys-e2e.sh           # Start container for manual testing
#   ./dev/e2e/run-api-keys-e2e.sh --test     # Run all e2e tests automatically
#   ./dev/e2e/run-api-keys-e2e.sh --cleanup # Clean up only
# =============================================================================

set -eo pipefail

# Resolve repo root relative to script location
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(dirname "$(dirname "$SCRIPT_DIR")")"

CONTAINER_NAME="rook-e2e-api-keys"
API_PORT="${API_PORT:-}"
# Expose the host-side port to the dashboard (Vite proxy) and Playwright
# (global-setup). The rook container listens on 3773 internally and we map
# it to an available host port by default, so everything running OUTSIDE the
# container must use API_PORT, not 3773. Set API_PORT to request a fixed port.
#
# Use 127.0.0.1 (not localhost) on purpose: on macOS, Docker's userland proxy
# only forwards IPv4, but `localhost` resolves to ::1 first, which causes
# ECONNRESET for every request. Forcing IPv4 via 127.0.0.1 sidesteps that.
if [ -n "$API_PORT" ]; then
    PORT_PUBLISH="127.0.0.1:${API_PORT}:3773"
else
    PORT_PUBLISH="127.0.0.1::3773"
fi
TEST_CONFIG="${REPO_ROOT}/dev/test-configs/rook-api-keys-test.toml"
ADMIN_PASSWORD="Admin123456-"
DASHBOARD_DIR="${REPO_ROOT}/apps/rook"
E2E_TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/rook-e2e-api-keys.XXXXXX")"
E2E_ARTIFACTS_DIR="${E2E_ARTIFACTS_DIR:-}"
if [ -n "$E2E_ARTIFACTS_DIR" ]; then
    mkdir -p "$E2E_ARTIFACTS_DIR"
    ARTIFACT_ROOT="$E2E_ARTIFACTS_DIR"
else
    ARTIFACT_ROOT="$E2E_TMP_DIR"
fi
COOKIE_JAR="${E2E_TMP_DIR}/cookies.txt"
DASHBOARD_LOG="${ARTIFACT_ROOT}/dashboard-dev.log"
PLAYWRIGHT_OUTPUT_DIR="${ARTIFACT_ROOT}/test-results"
export PLAYWRIGHT_HTML_OUTPUT_DIR="${ARTIFACT_ROOT}/playwright-report"

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m' # No Color

log_info() { echo -e "${GREEN}[INFO]${NC} $1"; }
log_warn() { echo -e "${YELLOW}[WARN]${NC} $1"; }
log_error() { echo -e "${RED}[ERROR]${NC} $1"; }

CLEANUP_DONE=0
cleanup() {
    if [ "$CLEANUP_DONE" -eq 1 ]; then
        return
    fi
    CLEANUP_DONE=1

    log_info "Cleaning up..."
    # Kill background dashboard process if running
    if [ -n "${DASHBOARD_PID:-}" ] && kill -0 "$DASHBOARD_PID" 2>/dev/null; then
        kill "$DASHBOARD_PID" 2>/dev/null || true
    fi
    if [ -n "$E2E_ARTIFACTS_DIR" ] && docker container inspect "$CONTAINER_NAME" >/dev/null 2>&1; then
        mkdir -p "$E2E_ARTIFACTS_DIR"
        docker logs "$CONTAINER_NAME" > "${E2E_ARTIFACTS_DIR}/rook-container.log" 2>&1 || true
    fi
    docker rm -f "$CONTAINER_NAME" 2>/dev/null || true
    if [ -n "${E2E_TMP_DIR:-}" ] && [ -d "$E2E_TMP_DIR" ]; then
        rm -rf "$E2E_TMP_DIR"
    fi
}

# Always run cleanup on exit, error, or interrupt — regardless of set -e
trap cleanup EXIT ERR INT

# Parse arguments
MODE="${1:-}"
if [ "$MODE" = "--test" ]; then
    export PLAYWRIGHT_HEADLESS="${PLAYWRIGHT_HEADLESS:-1}"
    if [ -n "${CI:-}" ]; then
        export DASHBOARD_URL="http://localhost:4173/dashboard"
    else
        export DASHBOARD_URL="http://localhost:4747/dashboard"
    fi
fi

if [ "$MODE" = "--cleanup" ]; then
    cleanup
    exit 0
fi

# Remove only the container with this test harness's reserved name before use.
docker rm -f "$CONTAINER_NAME" 2>/dev/null || true

cd "$REPO_ROOT"
if [ "${E2E_USE_PREBUILT_IMAGE:-0}" = "1" ]; then
    log_info "Using prebuilt Docker image..."
    docker image inspect rook:e2e-api-keys >/dev/null
else
    log_info "Building Docker image..."
    docker build -f Dockerfile.dev -t rook:e2e-api-keys . 2>&1 | tail -5
fi

log_info "Starting rook container..."
docker run -d \
    --name "$CONTAINER_NAME" \
    --tmpfs /tmp \
    -p "$PORT_PUBLISH" \
    -v "$TEST_CONFIG:/app/rook.toml:ro" \
    -e ROOK_CONFIG=/app/rook.toml \
    -e RUST_LOG=info \
    -e API_KEY_HASH_SECRET="cortex-e2e-api-key-secret-00000000000000000000000000000000" \
    -e RUST_BACKTRACE=1 \
    -e ENCRYPTION_PASSPHRASE="test-encryption-passphrase-for-e2e-tests-only" \
    -e ENCRYPTION_SALT="St7xmpfwUTbsXGBHIlYjvg" \
    rook:e2e-api-keys > /dev/null

if [ -z "$API_PORT" ]; then
    API_PORT="$(docker port "$CONTAINER_NAME" 3773/tcp | sed -n '1s/.*://p')"
fi
if [ -z "$API_PORT" ]; then
    log_error "Failed to determine the published host port"
    docker logs "$CONTAINER_NAME" | tail -20
    cleanup
    exit 1
fi
export API_PORT
export API_TARGET="http://127.0.0.1:${API_PORT}"
export API_BASE_URL="$API_TARGET"

log_info "Waiting for server to be ready..."
for i in {1..30}; do
    if python3 -c "import socket; s=socket.socket(); s.settimeout(1); s.connect(('127.0.0.1', $API_PORT)); s.close(); exit(0)" 2>/dev/null; then
        log_info "Server is ready on port $API_PORT"
        break
    fi
    if [ $i -eq 30 ]; then
        log_error "Server failed to start"
        docker logs "$CONTAINER_NAME" | tail -20
        cleanup
        exit 1
    fi
    sleep 1
done

log_info "Seeding admin password..."
if ! docker exec -u non-root -e ROOK_SEED_PASSWORD="$ADMIN_PASSWORD" "$CONTAINER_NAME" /usr/local/bin/rook seed-admin --config /app/rook.toml; then
    log_error "Failed to seed admin password"
    docker logs "$CONTAINER_NAME" | tail -20
    cleanup
    exit 1
fi

log_info "Seeding test provider..."
# Login from host to get auth cookies, then create a test provider
# API is at 127.0.0.1:3773 (mapped from container's 3773)
# Use 127.0.0.1 explicitly — macOS Docker userland proxy only forwards IPv4
# Keep the HTTP Host as localhost; Rook rejects management requests with the proxy target IP.
#
# Step 1: GET /login to get CSRF token and set the csrf_token cookie
CSRF_RESPONSE_WITH_STATUS=$(curl -s -w '\n%{http_code}' -X GET "${API_TARGET}/login" \
    -H "Host: localhost" \
    -c "$COOKIE_JAR")
CSRF_STATUS="${CSRF_RESPONSE_WITH_STATUS##*$'\n'}"
CSRF_RESPONSE="${CSRF_RESPONSE_WITH_STATUS%$'\n'*}"
CSRF_TOKEN=$(echo "$CSRF_RESPONSE" | jq -r '.csrf_token' 2>/dev/null || echo "")

if [ "$CSRF_STATUS" != "200" ] || [ -z "$CSRF_TOKEN" ] || [ "$CSRF_TOKEN" = "null" ]; then
    log_error "Failed to get CSRF token from GET /login (HTTP $CSRF_STATUS)"
    log_error "Response: $CSRF_RESPONSE"
    cat "$COOKIE_JAR" 2>/dev/null || true
    cleanup
    exit 1
fi
log_info "Got CSRF token: ${CSRF_TOKEN:0:20}..."

# Step 2: POST /login with CSRF token and cookie
LOGIN_RESPONSE_WITH_STATUS=$(curl -s -w '\n%{http_code}' -X POST "${API_TARGET}/login" \
    -H "Host: localhost" \
    -H "Content-Type: application/json" \
    -H "X-CSRF-Token: $CSRF_TOKEN" \
    -b "$COOKIE_JAR" \
    -c "$COOKIE_JAR" \
    -d "{\"username\":\"admin\",\"password\":\"$ADMIN_PASSWORD\"}")
LOGIN_STATUS="${LOGIN_RESPONSE_WITH_STATUS##*$'\n'}"
LOGIN_RESPONSE="${LOGIN_RESPONSE_WITH_STATUS%$'\n'*}"
AUTH_TOKEN=$(echo "$LOGIN_RESPONSE" | jq -r '.csrf_token' 2>/dev/null || echo "")

if [ "$LOGIN_STATUS" != "200" ] || [ -z "$AUTH_TOKEN" ] || [ "$AUTH_TOKEN" = "null" ]; then
    log_error "Login failed or did not return a CSRF token (HTTP $LOGIN_STATUS)"
    log_error "Response: $LOGIN_RESPONSE"
    cat "$COOKIE_JAR" 2>/dev/null || true
    cleanup
    exit 1
fi
log_info "Login successful"

# Step 3: Create provider with CSRF token
# IMPORTANT: after POST /login, server returns a NEW CSRF token in body (.csrf_token)
# The original token from GET /login was consumed during login, so use AUTH_TOKEN instead
log_info "Using CSRF token for provider creation: ${AUTH_TOKEN:0:20}..."

PROVIDER_RESPONSE_WITH_STATUS=$(curl -s -w '\n%{http_code}' -X POST "${API_TARGET}/api/providers" \
    -H "Host: localhost" \
    -H "Content-Type: application/json" \
    -H "X-CSRF-Token: $AUTH_TOKEN" \
    -b "$COOKIE_JAR" \
    -d '{
        "name": "test-openai",
        "providerKind": "openai",
        "providerRuntimeId": "00000000-0000-0000-0000-000000000001",
        "authType": "api_key",
        "credentials": {"apiKey": "test-key"},
        "isActive": true,
        "priority": 1,
        "config": {"maxConcurrent": 10, "quotaWindowThresholds": {"warning": 0.8, "error": 0.9}}
    }')
PROVIDER_STATUS="${PROVIDER_RESPONSE_WITH_STATUS##*$'\n'}"
PROVIDER_RESPONSE="${PROVIDER_RESPONSE_WITH_STATUS%$'\n'*}"
PROVIDER_ID=$(echo "$PROVIDER_RESPONSE" | jq -r '.id' 2>/dev/null || echo "")

if { [ "$PROVIDER_STATUS" != "200" ] && [ "$PROVIDER_STATUS" != "201" ]; } || [ -z "$PROVIDER_ID" ] || [ "$PROVIDER_ID" = "null" ]; then
    log_error "Provider creation failed or did not return an id (HTTP $PROVIDER_STATUS)"
    log_error "Response: $PROVIDER_RESPONSE"
    cleanup
    exit 1
fi
log_info "Provider creation response: $PROVIDER_RESPONSE"

# Clean up temp files
rm -f "$COOKIE_JAR"

log_info "Container ready!"
log_info "  API: $API_TARGET"
log_info "  Admin: admin / $ADMIN_PASSWORD"
log_info ""

if [ "$MODE" = "--test" ]; then
    log_info "Running Playwright tests..."

    if [ -z "${CI:-}" ]; then
        # Start dashboard dev server in background for local runs; in CI,
        # Playwright starts the preview server on port 4173 via webServer.
        log_info "Starting dashboard dev server..."
        cd "$DASHBOARD_DIR"
        pnpm run dev > "$DASHBOARD_LOG" 2>&1 &
        DASHBOARD_PID=$!

        # Wait for dashboard to be ready
        DASHBOARD_READY=0
        for i in {1..30}; do
            if curl -sf http://localhost:4747 > /dev/null 2>&1; then
                log_info "Dashboard is ready on port 4747"
                DASHBOARD_READY=1
                break
            fi
            sleep 2
        done

        if [ "$DASHBOARD_READY" -ne 1 ]; then
            log_error "Dashboard failed to bind to port 4747 after timeout"
            kill "$DASHBOARD_PID" 2>/dev/null || true
            cleanup
            exit 1
        fi
    else
        log_info "CI detected; skipping local Vite dev server on port 4747 (Playwright preview server on port 4173 will be used)"
    fi

    # Run the API keys, providers, login, and Vue suites. Laravel migration
    # journeys use the separate playwright.laravel.config.ts fixture.
    cd "$DASHBOARD_DIR"
    if ADMIN_PASSWORD="$ADMIN_PASSWORD" pnpm playwright test \
        e2e/api-keys.spec.ts \
        e2e/providers.spec.ts \
        e2e/login.spec.ts \
        e2e/login-invalid-password.spec.ts \
        e2e/login-empty-fields.spec.ts \
        e2e/vue.spec.ts \
        --output "$PLAYWRIGHT_OUTPUT_DIR"; then
        log_info "Tests passed!"
        TEST_RESULT=0
    else
        log_error "Tests failed!"
        TEST_RESULT=1
    fi

    # Cleanup
    if [ -z "${CI:-}" ] && [ -n "${DASHBOARD_PID:-}" ]; then
        log_info "Stopping dashboard..."
        kill "$DASHBOARD_PID" 2>/dev/null || true
    fi

    cleanup

    exit $TEST_RESULT
else
    echo "Press Ctrl+C to stop the container, or run with --test to run tests automatically"
    echo "To run tests manually:"
    echo "  1. cd $DASHBOARD_DIR"
    echo "  2. API_TARGET=\"$API_TARGET\" pnpm run dev"
    echo "  3. API_BASE_URL=\"$API_BASE_URL\" pnpm playwright test e2e/api-keys.spec.ts"
    echo ""

    # Wait for user interrupt - use docker logs to block
    trap cleanup INT TERM
    docker logs -f "$CONTAINER_NAME" &
    wait
fi
