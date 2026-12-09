set shell := ["/bin/bash", "-c"]
set dotenv-load
set positional-arguments

# === Help ===

# Show the shared command reference (the default recipe for `just`)
help:
    @python3 dev/cli/help.py --interface just

# === Bazel ===

# Refresh tracked Bazel dependencies after a manifest or toolchain change.
bazel-sync:
    bash dev/bazel/sync_lockfiles.sh --write

# Verify the tracked Bazel lockfiles still match the current manifests.
bazel-check:
    bash dev/bazel/sync_lockfiles.sh --check

# Build the current Bazel bootstrap target from the root Bzlmod graph.
bazel-build-core:
    bazel build //crates/huginn/core:huginn_core --lockfile_mode=error

# Run all unit and integration tests currently modeled for huginn-core.
bazel-test-core:
    bazel test //crates/huginn/core:all --lockfile_mode=error

# Build every target modeled across the workspace (including the dashboard, hermetically).
bazel-build:
    bazel build //... --lockfile_mode=error

# Run the full Bazel suite without cached results (including dashboard tests, hermetically).
bazel-test:
    bazel test //... --nocache_test_results --lockfile_mode=error --test_output=summary

# === Colors ===
# Generated via printf because just 1.51.0 doesn't accept \033 (octal) or \x1b (hex)
# escape sequences in string variables. Newer just versions handle both.
GREEN := `printf '\033[0;32m'`
YELLOW := `printf '\033[0;33m'`
RED := `printf '\033[0;31m'`
BLUE := `printf '\033[0;34m'`
CYAN := `printf '\033[0;36m'`
MAGENTA := `printf '\033[0;35m'`
BOLD := `printf '\033[1m'`
DIM := `printf '\033[2m'`
RESET := `printf '\033[0m'`

# === Dev ===

# Run rook in watch mode (check + test + clippy)
dev:
    @cd apps/rook && cargo watch -x check -x test -x clippy

# Run rook in watch mode (explicit alias for dev)
rook-dev: dev

# Run huginn in watch mode (check + test + clippy)
huginn-dev:
    cargo watch -x "check -p huginn" -x "test -p huginn" -x "clippy -p huginn"

# === Dev Container (Docker) ===
# Run rook in an isolated container to smoke-test without touching the host OS.
# Wraps dev/run.sh + dev/docker-compose.dev.yml.

# Build the rook:dev container image
dev-build:
    @./dev/run.sh build

# Build image and run the rook container (waits for /health)
dev-run: dev-build
    @./dev/run.sh up

# Start the dev container (builds image if missing)
dev-up:
    @./dev/run.sh up

# Stop and remove the dev container
dev-down:
    @./dev/run.sh down

# Tail logs from the dev container
dev-logs:
    @./dev/run.sh logs

# Open an interactive shell inside the dev container
dev-shell:
    @./dev/run.sh shell

# Restart the dev container
dev-restart:
    @./dev/run.sh restart

# Check the dev container and /health status
dev-status:
    @./dev/run.sh status

# Remove the dev container image and container
dev-clean:
    @./dev/run.sh clean

# === Lint ===

# Fast compile check across the entire Cargo workspace
check:
    cargo check --workspace

# Run Clippy with warnings treated as errors (-D warnings)
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Run Clippy without blocking on findings (exploratory, not a gate)
clippy-exploratory:
    @bash dev/clippy-exploratory.sh

# Format all Rust code in the workspace
fmt:
    cargo fmt --all

# Check Rust code formatting without writing changes
fmt-check:
    cargo fmt --all -- --check

# === Test ===

# Run all workspace tests, plus Muninn default features; C1 opt-in is a separate gate.
test:
    cargo test --workspace --all-features --exclude muninn-c1-exporter --exclude muninn-providers --exclude muninn
    cargo test --locked -p muninn-providers -p muninn

# Build the independent Rust outline guest and wrap its versioned component metadata
huginn-wasm-build:
    cargo build --locked -p huginn-rust-outline-component --target wasm32-unknown-unknown --release
    wasm-tools component new target/wasm32-unknown-unknown/release/huginn_rust_outline_component.wasm -o target/rust-file-outline.component.wasm

# Verify experimental WASM outline, tools, hooks, and provider integrations
huginn-wasm-test:
    cargo test --locked -p huginn-rust-outline-component
    cargo test --locked -p huginn-runtime --features experimental-wasm --test wasm_outline
    cargo test --locked -p huginn-runtime --features experimental-wasm --test wasm_output_validation
    cargo test --locked -p huginn-runtime --features experimental-wasm --lib wasm::provider::tests
    cargo test --locked -p huginn-runtime --features experimental-wasm --test wasm_providers
    cargo test --locked -p huginn --features experimental-wasm --test wasm_outline
    cargo test --locked -p huginn --features experimental-wasm --test wasm_providers
    cargo test --locked -p huginn --test wasm_providers
    @python3 .github/scripts/check-huginn-architecture.py

# Run library unit tests across the workspace
test-unit:
    cargo test --workspace --lib

# Run integration tests across the workspace
test-integration:
    cargo test --workspace --test '*'

# Run documentation tests across the workspace
test-doc:
    cargo test --workspace --doc

# === E2E Tests ===

# Build the Docker image required for E2E tests (rook:e2e-api-keys)
test-e2e-build:
    @echo "{{ YELLOW }}Building Docker image for e2e tests...{{ RESET }}"
    docker build -f Dockerfile.dev -t rook:e2e-api-keys .

# Run E2E tests against an isolated Docker container
test-e2e:
    @echo "{{ YELLOW }}Running E2E tests (Playwright)...{{ RESET }}"
    ./dev/e2e/run-api-keys-e2e.sh --test

# Start the E2E dev environment for manual testing
test-e2e-dev:
    @echo "{{ YELLOW }}Starting E2E dev environment (manual testing)...{{ RESET }}"
    ./dev/e2e/run-api-keys-e2e.sh

# Clean up E2E containers and networks
test-e2e-cleanup:
    @echo "{{ YELLOW }}Cleaning up E2E containers...{{ RESET }}"
    ./dev/e2e/run-api-keys-e2e.sh --cleanup

# Install dashboard npm dependencies required for E2E
test-e2e-install-deps:
    @echo "{{ YELLOW }}Installing dashboard dependencies...{{ RESET }}"
    cd apps/rook/dashboard && pnpm install

# === Muninn GM-01 ===

# Run GM-01 harness unit tests (differential, contract, lifecycle, runner)
test-gm01:
    @echo "{{ YELLOW }}Running GM-01 harness tests...{{ RESET }}"
    PYTHONPATH=dev/muninn python3 -m pytest dev/muninn/tests/test_gm01_*.py -v

# Run the live parity scenarios; each test owns a fresh Neo4j container.
muninn-bolt-parity:
    @docker info > /dev/null
    @python3 .github/scripts/exec-args.py bolt-parity

# Run one isolated live Neo4j integration target from the extended (ignored) suite.
# Each ignored target requires its own fresh disposable Neo4j container; pass the
# target name (e.g. `just muninn-bolt-parity-target owner_namespace`).
muninn-bolt-parity-target target:
    @docker info > /dev/null
    @python3 .github/scripts/exec-args.py gm01-target {{ quote(target) }}

# Validate Muninn traceability sync and parity closure evidence offline.
ci-muninn-evidence:
    @python3 dev/ci/pipeline.py step ci-muninn-evidence

# Run the isolated GM-01 Compose capture (requires Docker + Linux arm64)
# Usage: just run-gm01 /path/to/agent-memory-checkout /path/to/evidence-dir
run-gm01 reference evidence:
    @echo "{{ YELLOW }}Running GM-01 capture...{{ RESET }}"
    @python3 .github/scripts/exec-args.py gm01-run {{ quote(reference) }} {{ quote(evidence) }}

# Offline GM-01 differential comparison of two capture files
# Usage: just diff-gm01 /path/to/reference.json /path/to/rust.json
diff-gm01 reference candidate:
    @python3 .github/scripts/exec-args.py gm01-diff {{ quote(reference) }} {{ quote(candidate) }}

# Generate HTML code coverage report with llvm-cov
coverage:
    cargo llvm-cov --workspace --html

# Print text code coverage summary to stdout
coverage-text:
    cargo llvm-cov --workspace

# === Build ===

# Build release binaries across the entire workspace
build:
    cargo build --workspace --release

# Build the rook backend binary in release mode
build-app:
    cargo build -p rook --release

# Build the rook backend binary in release mode (explicit alias for build-app)
build-rook: build-app

# Build the huginn coding agent binary in release mode
build-huginn:
    cargo build -p huginn --release

# Cross-compile the rook binary for all supported release targets
build-targets:
    # Cross-compile for all targets
    @echo "{{ YELLOW }}Building for macOS Intel...{{ RESET }}"
    cargo build -p rook --release --target x86_64-apple-darwin
    @echo "{{ YELLOW }}Building for macOS ARM64...{{ RESET }}"
    cargo build -p rook --release --target aarch64-apple-darwin
    @echo "{{ YELLOW }}Building for Linux x86_64...{{ RESET }}"
    cargo build -p rook --release --target x86_64-unknown-linux-gnu
    @echo "{{ YELLOW }}Building for Linux ARM64...{{ RESET }}"
    cargo build -p rook --release --target aarch64-unknown-linux-gnu
    @echo "{{ YELLOW }}Building for Windows x86_64...{{ RESET }}"
    cargo build -p rook --release --target x86_64-pc-windows-msvc
    @echo "{{ YELLOW }}Building for Windows ARM64...{{ RESET }}"
    cargo build -p rook --release --target aarch64-pc-windows-msvc
    @echo "{{ GREEN }}All targets built!{{ RESET }}"

# === Run ===

# Run the personal coding agent (e.g. just huginn-run --provider mock run "list files")
huginn-run *args:
    @python3 .github/scripts/exec-args.py huginn "$@"

# Validate Huginn layered architecture boundaries and import rules
huginn-architecture:
    python3 .github/scripts/check-huginn-architecture.py

# Run all Huginn unit, integration, and guard tests across components
huginn-test: huginn-architecture
    cargo test -p huginn-core -p huginn-application -p huginn-runtime -p huginn-presentation -p huginn-plugin-api -p huginn-reference-extension -p huginn-guards -p huginn --all-features

# Run the interactive module selector, or dispatch directly (e.g. just run rook)
run *args:
    @python3 dev/cli/run.py "$@"

# Run only the Rook backend daemon (explicit alias, does not open selector)
rook-run:
    cargo run -p rook

# Iniciar el backend Rook con reinicio Rust y el dashboard con HMR de Vite
rook:
    python3 dev/rook-dev.py

# Create the default Rook config at ~/.cortex/rook/config.toml (never overwrites)
init-config:
    @mkdir -p ~/.cortex/rook
    @if [ -f ~/.cortex/rook/config.toml ]; then \
        echo "{{ YELLOW }}~/.cortex/rook/config.toml already exists — leaving it untouched{{ RESET }}"; \
    else \
        printf '[server]\nhost = "127.0.0.1"\nport = 3773\n\n[routing]\nstrategy = "priority"\n\n[cache]\nenabled = true\nttl_secs = 300\n\n[database]\ndb_path = "~/.cortex/rook/rook.db"\n\n[provider_crud]\nenabled = true\n' > ~/.cortex/rook/config.toml && \
        echo "{{ GREEN }}Created ~/.cortex/rook/config.toml{{ RESET }}"; \
    fi

# Run the Vue dashboard dev server (requires pnpm install first)
run-dashboard:
    cd apps/rook/dashboard && pnpm dev

# Install dashboard npm dependencies (run once after cloning)
dashboard-install:
    cd apps/rook/dashboard && pnpm install

# === DB ===

# Always delete all three files together; a leftover -wal against a fresh DB
# causes SQLite error 522 ("file truncated") on the next startup.
# Delete the Rook SQLite database and WAL/SHM files for a clean reset.
db-reset:
    @rm -f ~/.cortex/rook/rook.db{,-wal,-shm}
    @echo "{{ GREEN }}Database reset — rook.db, rook.db-wal, rook.db-shm removed{{ RESET }}"

# Kill any process occupying port 3773 (stale rook instance)
kill-backend:
    @lsof -ti :3773 | xargs kill -9 2>/dev/null && echo "{{ GREEN }}Killed process on :3773{{ RESET }}" || echo "{{ YELLOW }}Nothing running on :3773{{ RESET }}"

# One-shot first-time setup: install workspace & dashboard deps + verify Rust toolchain
setup:
    @echo "{{ YELLOW }}Installing workspace and dashboard dependencies...{{ RESET }}"
    pnpm install
    @echo "{{ YELLOW }}Verifying Rust toolchain...{{ RESET }}"
    rustup show
    @just init-config
    @bash scripts/setup-codegraph.sh
    @echo ""
    @echo "{{ BOLD }}{{ GREEN }}Setup complete for Cortex monorepo (Rook + Huginn)!{{ RESET }}"
    @echo ""
    @echo "  {{ BOLD }}{{ CYAN }}Rook{{ RESET }} {{ DIM }}(AI Provider Proxy & Router):{{ RESET }}"
    @echo "    {{ GREEN }}just rook{{ RESET }} (or {{ GREEN }}make rook{{ RESET }})         - Start backend and dashboard together"
    @echo "    {{ GREEN }}just run{{ RESET }} (or {{ GREEN }}just rook-run{{ RESET }})   - Start only the backend on http://localhost:3773"
    @echo "    {{ GREEN }}just run-dashboard{{ RESET }}            - Start only the Vue dashboard on http://localhost:4747"
    @echo ""
    @echo "  {{ BOLD }}{{ CYAN }}Huginn{{ RESET }} {{ DIM }}(Local Coding Agent):{{ RESET }}"
    @echo "    {{ GREEN }}just huginn-run{{ RESET }}               - Run agent TUI / interactive CLI"
    @echo "    {{ GREEN }}just huginn-test{{ RESET }}              - Run tests and architecture validation"
    @echo ""
    @echo "  {{ BOLD }}{{ CYAN }}Workspace Diagnostics & Verification:{{ RESET }}"
    @echo "    {{ GREEN }}just doctor{{ RESET }}                   - Check required/optional local tools"
    @echo "    {{ GREEN }}just ci-ci{{ RESET }}                    - Fast local PR gates (no Docker required)"

# Read-only checks for the local development environment
doctor:
    @bash dev/doctor.sh

# Run self-tests for the doctor script
doctor-test:
    @bash dev/doctor.test.sh

# === Quality ===

# Scan Rust dependencies for security vulnerabilities with cargo audit
audit:
    cargo audit --no-fetch

# Check for outdated Rust dependencies
outdated:
    cargo outdated -r

# Find unused Rust dependencies with cargo-udeps
unused:
    cargo udeps --workspace

# Validate Cargo features combinations with cargo-hack
hack:
    cargo hack --workspace --optional-deps-metadata

# Check documentation comments for spelling errors
spellcheck:
    cargo-spellcheck check --all

# === Providers ===

# Fast check of provider integration crates (OpenAI, Anthropic, Ollama, Gemini, Groq)
check-providers:
    cargo check -p providers-openai -p providers-anthropic -p providers-ollama -p providers-gemini -p providers-groq

# === Infra ===

# Fast check of infrastructure crates (Axum transport, cache, audit SQLite, observability)
check-infra:
    cargo check -p transport-axum -p cache-memory -p audit-sqlite -p observability

# === Domain & Crate Checks ===

# Fast check of core domain crates (shared-kernel, rook-core)
check-domain:
    cargo check -p shared-kernel -p rook-core

# Fast check of Huginn component crates
check-huginn:
    cargo check -p huginn-core -p huginn-application -p huginn-runtime -p huginn-presentation -p huginn-plugin-api -p huginn-reference-extension -p huginn-guards -p huginn

# === Doc ===

# Generate Rust documentation for the workspace including private items
doc:
    cargo doc --workspace --no-deps --document-private-items

# Generate and open Rust documentation in the browser
doc-open:
    cargo doc --workspace --no-deps --open

# === Clean ===

# Clean Cargo build artifacts and coverage data
clean:
    cargo clean
    cargo llvm-cov clean --workspace

# Clean local Git state: stale worktrees, merged branches, remote-tracking refs, and unreachable objects
clean-git:
    @./dev/clean-git.sh

# Report local disk usage of build artifacts, Git objects, and tool caches
disk-usage:
    @bash dev/disk-usage.sh

# Git push with arguments and clean target artifacts on success
push *args:
    @python3 .github/scripts/exec-args.py push "$@"

# === Build artifact diagnostics ===

# Show the largest top-level Cargo artifact directories before cleaning.
target-size:
    @bash dev/target-size.sh

# === Full CI (local) ===
# The pipeline manifest in dev/ci/pipeline.py is the single source of truth.
# Both `just` and `make` call it, so their gates cannot drift.

# Install root and dashboard pnpm dependencies from frozen lockfile
ci-install:
    @python3 dev/ci/pipeline.py step ci-install

# Validate the local CI contract and the executable pipeline manifest
ci-contract:
    @python3 dev/ci/pipeline.py step ci-contract

# Run doctor diagnostic test suite
ci-doctor-test:
    @python3 dev/ci/pipeline.py step ci-doctor-test

# Run issue labeler workflow tests
ci-labeler-test:
    @python3 dev/ci/pipeline.py step ci-labeler-test

# Run the pipeline and shared help unit tests
ci-tooling-test:
    @python3 dev/ci/pipeline.py step ci-tooling-test

# Validate isolated workspace rules and build dashboard production assets
ci-dashboard-build:
    @python3 dev/ci/pipeline.py step ci-dashboard-build

# Merge the all-feature workspace and Muninn default-feature profile under the same 82% gate.
# Keep the optional C1 inference feature in its dedicated test gate, not the baseline report.
ci-coverage-rust:
    @python3 dev/ci/pipeline.py step ci-coverage-rust

# Run dashboard frontend tests enforcing line/branch/func coverage thresholds
ci-coverage-frontend:
    @python3 dev/ci/pipeline.py step ci-coverage-frontend

# Run non-fetching cargo audit for Rust vulnerabilities
ci-audit:
    @python3 dev/ci/pipeline.py step ci-audit

# Scan filesystem for HIGH/CRITICAL vulnerabilities and misconfigurations with Trivy
ci-trivy:
    @python3 dev/ci/pipeline.py step ci-trivy

# Scan commits in the PR range against .gitleaks.toml rules
ci-gitleaks:
    @python3 dev/ci/pipeline.py step ci-gitleaks

# Scan Rust, Dockerfiles, and GitHub Actions with Semgrep
ci-semgrep:
    @python3 dev/ci/pipeline.py step ci-semgrep

# Lint markdown files and validate the Agent Skills catalogue
ci-lint:
    @python3 dev/ci/pipeline.py step ci-lint

# Verify Rust code formatting matches rustfmt rules
ci-fmt:
    @python3 dev/ci/pipeline.py step ci-fmt

# Run Clippy checks across all targets with -D warnings
ci-clippy:
    @python3 dev/ci/pipeline.py step ci-clippy

# Verify repository invariants, Huginn/Rook architecture and cargo check
ci-check:
    @python3 dev/ci/pipeline.py step ci-check

# Run all Rust workspace tests
ci-test-rust:
    @python3 dev/ci/pipeline.py step ci-test-rust

# Run dashboard conventions and the frontend suite
ci-test-vitest:
    @python3 dev/ci/pipeline.py step ci-test-vitest

# Build Rust documentation enforcing -D warnings
ci-doc:
    @python3 dev/ci/pipeline.py step ci-doc

# Run full end-to-end integration tests in Docker container
ci-e2e:
    @python3 dev/ci/pipeline.py step ci-e2e

# Run full local PR validation pipeline with sequential fail-fast gates
ci:
    @just ci-local

# Backward-compatible alias for 'just ci'
ci-local:
    @python3 dev/ci/pipeline.py run local

# Run only linting + formatting stages
ci-lint-only:
    @python3 dev/ci/pipeline.py run lint

# Run only compile + type-check stages
ci-check-only:
    @python3 dev/ci/pipeline.py run check

# Run only test stages (fast feedback loop)
ci-test-only:
    @python3 dev/ci/pipeline.py run test

# Run CI without E2E (skip Docker dependency for quick iteration)
ci-ci:
    @python3 dev/ci/pipeline.py run ci

# === Release ===

# Run release-please in dry-run mode without creating a release PR
release-dry-run:
    @echo "{{ YELLOW }}Running release-please dry-run...{{ RESET }}"
    npx release-please release-pr --token=$$GITHUB_TOKEN --dry-run

# Dedicated opt-in C1 coverage; no inference or database access.
ci-muninn-c1:
    @python3 dev/ci/pipeline.py step ci-muninn-c1

# Unit tests of the OpenCode + Muninn memory benchmark harness. No inference,
# no database, no Docker.
ci-muninn-opencode:
    @python3 dev/ci/pipeline.py step ci-muninn-opencode
