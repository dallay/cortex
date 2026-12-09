# GNU Make interface for Cortex.
#
# `just` and `make` are independent interfaces over the same public tasks.
# Neither invokes the other: both delegate the shared work to `dev/cli/`,
# `dev/ci/pipeline.py`, and `dev/*.sh`. Choosing either one produces the same
# result, and `.github/scripts/check-repo-invariants.py` enforces it.
#
# Argument-bearing targets read ARGS, for example:
#   make huginn-run ARGS="--provider mock run 'list files'"
#   make run-gm01 ARGS="/path/to/memory /path/to/evidence"

SHELL := .github/scripts/make-shell
export ARGS

CI := python3 dev/ci/pipeline.py
ARGS_RUNNER := python3 .github/scripts/exec-args.py

.PHONY: help
.PHONY: dev dev-build dev-run dev-up dev-down dev-logs dev-shell dev-restart dev-status dev-clean
.PHONY: check clippy clippy-exploratory fmt fmt-check test test-unit test-integration test-doc
.PHONY: test-e2e-build test-e2e test-e2e-dev test-e2e-cleanup test-e2e-install-deps coverage coverage-text
.PHONY: build build-app build-rook build-huginn build-targets check-huginn check-providers check-infra check-domain
.PHONY: huginn-run huginn-test huginn-dev huginn-architecture huginn-wasm-build huginn-wasm-test
.PHONY: run rook rook-run rook-dev run-dashboard dashboard-install init-config db-reset kill-backend
.PHONY: setup doctor doctor-test audit outdated unused hack spellcheck doc doc-open
.PHONY: clean clean-git push target-size disk-usage release-dry-run
.PHONY: bazel-sync bazel-check bazel-build bazel-test bazel-build-core bazel-test-core
.PHONY: test-gm01 run-gm01 diff-gm01 muninn-bolt-parity muninn-bolt-parity-target
.PHONY: ci-install ci-contract ci-doctor-test ci-labeler-test ci-tooling-test ci-dashboard-build
.PHONY: ci-lint ci-fmt ci-clippy ci-check ci-test-rust ci-muninn-c1 ci-test-vitest ci-doc
.PHONY: ci-audit ci-trivy ci-gitleaks ci-semgrep ci-coverage-rust ci-coverage-frontend ci-e2e
.PHONY: ci-muninn-evidence ci-muninn-opencode
.PHONY: ci ci-local ci-ci ci-lint-only ci-check-only ci-test-only

# === Help ===

# Show the shared command reference (the default target for `make`)
help:
	@python3 dev/cli/help.py --interface make

# === Dev ===

# Run rook in watch mode (check + test + clippy)
dev:
	cd apps/rook && cargo watch -x check -x test -x clippy

rook-dev: dev

dev-build:
	./dev/run.sh build

dev-run:
	@$(MAKE) --no-print-directory dev-build
	./dev/run.sh up

dev-up:
	./dev/run.sh up

dev-down:
	./dev/run.sh down

dev-logs:
	./dev/run.sh logs

dev-shell:
	./dev/run.sh shell

dev-restart:
	./dev/run.sh restart

dev-status:
	./dev/run.sh status

dev-clean:
	./dev/run.sh clean

# === Workspace & Quality ===

check:
	cargo check --workspace

clippy:
	cargo clippy --workspace --all-targets -- -D warnings

# Run Clippy without blocking on findings (exploratory, not a gate)
clippy-exploratory:
	@bash dev/clippy-exploratory.sh

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

test:
	cargo test --workspace --all-features

test-unit:
	cargo test --workspace --lib

test-integration:
	cargo test --workspace --test '*'

test-doc:
	cargo test --workspace --doc

coverage:
	cargo llvm-cov --workspace --html

coverage-text:
	cargo llvm-cov --workspace

# === Rook ===

run:
	@python3 .github/scripts/exec-args.py run

rook-run:
	cargo run -p rook

rook:
	python3 dev/rook-dev.py

run-dashboard:
	cd apps/rook/dashboard && pnpm dev

dashboard-install:
	cd apps/rook/dashboard && pnpm install

init-config:
	@mkdir -p ~/.cortex/rook
	@if [ -f ~/.cortex/rook/config.toml ]; then \
		printf '\033[0;33m%s\033[0m\n' '~/.cortex/rook/config.toml already exists — leaving it untouched'; \
	else \
		printf '[server]\nhost = "127.0.0.1"\nport = 3773\n\n[routing]\nstrategy = "priority"\n\n[cache]\nenabled = true\nttl_secs = 300\n\n[database]\ndb_path = "~/.cortex/rook/rook.db"\n\n[provider_crud]\nenabled = true\n' > ~/.cortex/rook/config.toml && \
		printf '\033[0;32m%s\033[0m\n' 'Created ~/.cortex/rook/config.toml'; \
	fi

db-reset:
	@rm -f ~/.cortex/rook/rook.db ~/.cortex/rook/rook.db-wal ~/.cortex/rook/rook.db-shm
	@printf '\033[0;32m%s\033[0m\n' 'Database reset — rook.db, rook.db-wal, rook.db-shm removed'

kill-backend:
	@lsof -ti :3773 | xargs kill -9 2>/dev/null && printf '\033[0;32m%s\033[0m\n' 'Killed process on :3773' || printf '\033[0;33m%s\033[0m\n' 'Nothing running on :3773'

test-e2e-build:
	@printf '\033[0;33mBuilding Docker image for e2e tests...\033[0m\n'
	docker build -f Dockerfile.dev -t rook:e2e-api-keys .

test-e2e:
	@printf '\033[0;33mRunning E2E tests (Playwright)...\033[0m\n'
	./dev/e2e/run-api-keys-e2e.sh --test

test-e2e-dev:
	@printf '\033[0;33mStarting E2E dev environment (manual testing)...\033[0m\n'
	./dev/e2e/run-api-keys-e2e.sh

test-e2e-cleanup:
	@printf '\033[0;33mCleaning up E2E containers...\033[0m\n'
	./dev/e2e/run-api-keys-e2e.sh --cleanup

test-e2e-install-deps:
	cd apps/rook/dashboard && pnpm install

# === Huginn ===

huginn-run:
	@$(ARGS_RUNNER) huginn

huginn-test:
	@$(MAKE) --no-print-directory huginn-architecture
	cargo test -p huginn-core -p huginn-application -p huginn-runtime -p huginn-presentation -p huginn-plugin-api -p huginn-reference-extension -p huginn-guards -p huginn --all-features

huginn-dev:
	cargo watch -x "check -p huginn" -x "test -p huginn" -x "clippy -p huginn"

huginn-architecture:
	python3 .github/scripts/check-huginn-architecture.py

check-huginn:
	cargo check -p huginn-core -p huginn-application -p huginn-runtime -p huginn-presentation -p huginn-plugin-api -p huginn-reference-extension -p huginn-guards -p huginn

huginn-wasm-build:
	cargo build --locked -p huginn-rust-outline-component --target wasm32-unknown-unknown --release
	wasm-tools component new target/wasm32-unknown-unknown/release/huginn_rust_outline_component.wasm -o target/rust-file-outline.component.wasm

huginn-wasm-test:
	cargo test --locked -p huginn-rust-outline-component
	cargo test --locked -p huginn-runtime --features experimental-wasm --test wasm_outline
	cargo test --locked -p huginn-runtime --features experimental-wasm --test wasm_output_validation
	cargo test --locked -p huginn-runtime --features experimental-wasm --lib wasm::provider::tests
	cargo test --locked -p huginn-runtime --features experimental-wasm --test wasm_providers
	cargo test --locked -p huginn --features experimental-wasm --test wasm_outline
	cargo test --locked -p huginn --features experimental-wasm --test wasm_providers
	cargo test --locked -p huginn --test wasm_providers
	@$(MAKE) --no-print-directory huginn-architecture

# === Muninn ===

test-gm01:
	@printf '\033[0;33mRunning GM-01 harness tests...\033[0m\n'
	PYTHONPATH=dev/muninn python3 -m pytest dev/muninn/tests/test_gm01_*.py -v

muninn-bolt-parity:
	@docker info > /dev/null
	@$(ARGS_RUNNER) bolt-parity

muninn-bolt-parity-target:
	@docker info > /dev/null
	@$(ARGS_RUNNER) gm01-target

run-gm01:
	@$(ARGS_RUNNER) gm01-run

diff-gm01:
	@$(ARGS_RUNNER) gm01-diff

# === Bazel ===

bazel-sync:
	bash dev/bazel/sync_lockfiles.sh --write

bazel-check:
	bash dev/bazel/sync_lockfiles.sh --check

bazel-build-core:
	bazel build //crates/huginn/core:huginn_core --lockfile_mode=error

bazel-test-core:
	bazel test //crates/huginn/core:all --lockfile_mode=error

bazel-build:
	bazel build //... --lockfile_mode=error

bazel-test:
	bazel test //... --nocache_test_results --lockfile_mode=error --test_output=summary

# === Build ===

build:
	cargo build --workspace --release

build-app:
	cargo build -p rook --release

build-rook: build-app

build-huginn:
	cargo build -p huginn --release

build-targets:
	@printf '\033[0;33mBuilding for macOS Intel...\033[0m\n'
	cargo build -p rook --release --target x86_64-apple-darwin
	@printf '\033[0;33mBuilding for macOS ARM64...\033[0m\n'
	cargo build -p rook --release --target aarch64-apple-darwin
	@printf '\033[0;33mBuilding for Linux x86_64...\033[0m\n'
	cargo build -p rook --release --target x86_64-unknown-linux-gnu
	@printf '\033[0;33mBuilding for Linux ARM64...\033[0m\n'
	cargo build -p rook --release --target aarch64-unknown-linux-gnu
	@printf '\033[0;33mBuilding for Windows x86_64...\033[0m\n'
	cargo build -p rook --release --target x86_64-pc-windows-msvc
	@printf '\033[0;33mBuilding for Windows ARM64...\033[0m\n'
	cargo build -p rook --release --target aarch64-pc-windows-msvc
	@printf '\033[0;32mAll targets built!\033[0m\n'

# === Diagnostics ===

setup:
	@printf '\033[0;33mInstalling workspace and dashboard dependencies...\033[0m\n'
	pnpm install
	@printf '\033[0;33mVerifying Rust toolchain...\033[0m\n'
	rustup show
	@$(MAKE) --no-print-directory init-config
	@bash scripts/setup-codegraph.sh
	@printf '\033[0;32mSetup complete for Cortex monorepo (Rook + Huginn)!\033[0m\n'
	@printf '\033[0;33m  make rook         - Start backend and dashboard together\033[0m\n'
	@printf '\033[0;33m  make run          - Start only the backend on http://localhost:3773\033[0m\n'
	@printf '\033[0;33m  make run-dashboard - Start only the Vue dashboard on http://localhost:4747\033[0m\n'
	@printf '\033[0;33m  make huginn-run   - Run agent TUI / interactive CLI\033[0m\n'
	@printf '\033[0;33m  make doctor       - Check required and optional local tools\033[0m\n'

doctor:
	@bash dev/doctor.sh

doctor-test:
	@bash dev/doctor.test.sh

audit:
	cargo audit --no-fetch

outdated:
	cargo outdated -r

unused:
	cargo udeps --workspace

hack:
	cargo hack --workspace --optional-deps-metadata

spellcheck:
	cargo-spellcheck check --all

check-providers:
	cargo check -p providers-openai -p providers-anthropic -p providers-ollama -p providers-gemini -p providers-groq

check-infra:
	cargo check -p transport-axum -p cache-memory -p audit-sqlite -p observability

check-domain:
	cargo check -p shared-kernel -p rook-core

doc:
	cargo doc --workspace --no-deps --document-private-items

doc-open:
	cargo doc --workspace --no-deps --open

clean:
	cargo clean
	cargo llvm-cov clean --workspace

clean-git:
	@./dev/clean-git.sh

push:
	@$(ARGS_RUNNER) push

target-size:
	@bash dev/target-size.sh

disk-usage:
	@bash dev/disk-usage.sh

release-dry-run:
	@printf '\033[0;33mRunning release-please dry-run...\033[0m\n'
	npx release-please release-pr --token=$$GITHUB_TOKEN --dry-run

# === CI gates ===
# Each target delegates to the shared manifest in dev/ci/pipeline.py, so the
# Makefile and the justfile cannot implement a gate differently.

ci-install:
	@$(CI) step ci-install

ci-contract:
	@$(CI) step ci-contract

ci-doctor-test:
	@$(CI) step ci-doctor-test

ci-labeler-test:
	@$(CI) step ci-labeler-test

ci-tooling-test:
	@$(CI) step ci-tooling-test

ci-dashboard-build:
	@$(CI) step ci-dashboard-build

ci-lint:
	@$(CI) step ci-lint

ci-fmt:
	@$(CI) step ci-fmt

ci-clippy:
	@$(CI) step ci-clippy

ci-check:
	@$(CI) step ci-check

ci-test-rust:
	@$(CI) step ci-test-rust

ci-muninn-c1:
	@$(CI) step ci-muninn-c1

ci-muninn-evidence:
	@$(CI) step ci-muninn-evidence

ci-muninn-opencode:
	@$(CI) step ci-muninn-opencode

ci-test-vitest:
	@$(CI) step ci-test-vitest

ci-doc:
	@$(CI) step ci-doc

ci-audit:
	@$(CI) step ci-audit

ci-trivy:
	@$(CI) step ci-trivy

ci-gitleaks:
	@$(CI) step ci-gitleaks

ci-semgrep:
	@$(CI) step ci-semgrep

ci-coverage-rust:
	@$(CI) step ci-coverage-rust

ci-coverage-frontend:
	@$(CI) step ci-coverage-frontend

ci-e2e:
	@$(CI) step ci-e2e

# === CI composites ===

ci:
	@$(MAKE) --no-print-directory ci-local

# Backward-compatible alias for `make ci`
ci-local:
	@$(CI) run local

ci-ci:
	@$(CI) run ci

ci-lint-only:
	@$(CI) run lint

ci-check-only:
	@$(CI) run check

ci-test-only:
	@$(CI) run test
