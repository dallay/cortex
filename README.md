<div align="center">

# 🧠 ✨ Cortex

The AI Infrastructure Stack for Production

[![CI](https://img.shields.io/github/actions/workflow/status/dallay/cortex/ci.yml?branch=main&label=CI&logo=github)](https://github.com/dallay/cortex/actions/workflows/ci.yml)
[![SonarCloud Quality Gate](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=alert_status)](https://sonarcloud.io/summary/new_code?id=dallay_cortex)
[![Codecov Coverage](https://codecov.io/gh/dallay/cortex/graph/badge.svg?token=X2A75Y1676)](https://codecov.io/gh/dallay/cortex)
[![License](https://img.shields.io/github/license/dallay/cortex)](LICENSE)
[![Rust MSRV](https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fdallay%2Fcortex%2Fmain%2FCargo.toml&query=%24.workspace.package%5B%27rust-version%27%5D&label=Rust%20MSRV&suffix=%2B&color=DEA584&logo=rust&labelColor=4A4A4A)](https://www.rust-lang.org)
[![Node](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fraw.githubusercontent.com%2Fdallay%2Fcortex%2Fmain%2Fpackage.json&query=%24.engines.node&label=Node&color=339933&logo=nodedotjs&labelColor=4A4A4A)](https://nodejs.org)
[![Vue](https://img.shields.io/github/package-json/dependency-version/dallay/cortex/vue/main?filename=apps%2Frook%2Fdashboard%2Fpackage.json&logo=vuedotjs&color=4FC08D&labelColor=4A4A4A)](https://vuejs.org)
[![Docker](https://img.shields.io/badge/docker-ready-2496ED?logo=docker&labelColor=4A4A4A)](https://www.docker.com)
[![Last Commit](https://img.shields.io/github/last-commit/dallay/cortex/main?label=last%20commit)](https://github.com/dallay/cortex/commits/main)
[![Stars](https://img.shields.io/github/stars/dallay/cortex?style=flat&color=yellow)](https://github.com/dallay/cortex/stargazers)

[![Contributors](https://img.shields.io/github/contributors/dallay/cortex?color=4A4A4A)](https://github.com/dallay/cortex/graphs/contributors)
[![PRs Welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

**Rook** — AI Proxy & Router · **Huginn** — Local Coding Agent · **Muninn** — Persistent Memory

</div>

See [the Astro website](apps/website/README.md) to preview the Cortex field guide locally.

## Additional Quality Metrics

[![SonarCloud Coverage](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=coverage)](https://sonarcloud.io/summary/new_code?id=dallay_cortex) [![SonarCloud Duplicated Lines](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=duplicated_lines_density)](https://sonarcloud.io/summary/new_code?id=dallay_cortex) [![SonarCloud Lines of Code](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=ncloc)](https://sonarcloud.io/summary/new_code?id=dallay_cortex) [![SonarCloud Reliability Rating](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=reliability_rating)](https://sonarcloud.io/summary/new_code?id=dallay_cortex) [![SonarCloud Security Rating](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=security_rating)](https://sonarcloud.io/summary/new_code?id=dallay_cortex)

[![SonarCloud Maintainability Issues](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=software_quality_maintainability_issues)](https://sonarcloud.io/summary/new_code?id=dallay_cortex) [![SonarCloud Reliability Issues](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=software_quality_reliability_issues)](https://sonarcloud.io/summary/new_code?id=dallay_cortex) [![SonarCloud Security Issues](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=software_quality_security_issues)](https://sonarcloud.io/summary/new_code?id=dallay_cortex) [![SonarCloud Technical Debt](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=sqale_index)](https://sonarcloud.io/summary/new_code?id=dallay_cortex) [![SonarCloud Maintainability Rating](https://sonarcloud.io/api/project_badges/measure?project=dallay_cortex&metric=sqale_rating)](https://sonarcloud.io/summary/new_code?id=dallay_cortex)

[![Codecov coverage distribution sunburst](https://codecov.io/gh/dallay/cortex/graphs/sunburst.svg?token=X2A75Y1676)](https://codecov.io/gh/dallay/cortex)

---

<p align="center">
  <a href="#-what-is-cortex"><b>What is Cortex</b></a> •
  <a href="#-products"><b>Products</b></a> •
  <a href="#-why-cortex"><b>Why Cortex</b></a> •
  <a href="#-quick-start"><b>Quick Start</b></a> •
  <a href="#-architecture"><b>Architecture</b></a> •
  <a href="#-documentation"><b>Docs</b></a> •
  <a href="docs/architecture/"><b>Diagrams</b></a>
</p>

---

## Table of Contents

- [What is Cortex?](#-what-is-cortex)
- [Products](#-products)
    - [Rook — AI Proxy & Router](#%EF%B8%8F-rook--ai-proxy--router)
    - [Huginn — Local Coding Agent](#-huginn--local-coding-agent)
    - [Muninn — Persistent Memory](#-muninn--persistent-memory)
- [Why Cortex?](#-why-cortex)
- [Quick Start](#-quick-start)
- [Architecture](#-architecture)
- [Development](#-development)
- [Documentation](#-documentation)
- [Accessibility](#-accessibility)
- [Contributing](#-contributing)
- [License](#-license)
- [Community](#-community)

---

## 🎯 What is Cortex?

Cortex is a **production-ready AI infrastructure stack** built in Rust that handles everything between your application and the AI providers.

```
┌──────────────────────────────────────────────────────────────────────────────┐
│                                                                              │
│    Your App                    Cortex                    AI Providers         │
│  ┌────────┐              ┌────────────┐           ┌─────────────────┐   │
│  │        │              │            │             │                 │   │
│  │  Any   │────────────▶│   Rook     │───────────▶│  OpenAI         │   │
│  │  SDK   │   OpenAI    │   Proxy    │             │  Anthropic      │   │
│  │        │   Compatible│            │             │  Gemini         │   │
│  │        │◀────────────│  + Cache   │◀───────────│  Ollama         │   │
│  └────────┘   Response   │  + Audit   │  Fallback   │  Groq           │   │
│                          └────────────┘             └─────────────────┘   │
│                                                                              │
└──────────────────────────────────────────────────────────────────────────────┘
```

### The Three Products

| Product       | Purpose           | What it does                                                          |
|---------------|-------------------|-----------------------------------------------------------------------|
| **🛡️ Rook**   | AI Proxy          | Routes requests, handles fallbacks, caches responses, logs everything |
| **🤖 Huginn** | Coding Agent      | Your local AI coding partner with native tool access                  |
| **🧠 Muninn** | Persistent Memory | Three-tier memory system with Neo4j graph storage and MCP integration |

---

## 📦 Products

### 🛡️ Rook — AI Proxy & Router

> *"Never let an AI outage break your app again."*

Rook is an OpenAI-compatible proxy that sits between your app and AI providers.

```
Request
    │
    ▼
┌─────────────────────────────────────────────┐
│              Rook Proxy                      │
│                                             │
│  1. Authenticate API key                   │
│  2. Log request (audit)                    │
│  3. Check cache (return if hit)            │
│  4. Route to primary provider               │
│     │                                      │
│     ├── Success → Cache → Response         │
│     │                                      │
│     └── Failure → Try next provider         │
│              │                              │
│              └── All fail → Error response  │
└─────────────────────────────────────────────┘
```

#### Key Features

| Feature                    | Description                                              |
|----------------------------|----------------------------------------------------------|
| 🔌 **OpenAI Compatible**   | Drop-in replacement for any OpenAI client                |
| 🔄 **Automatic Fallbacks** | Define combo chains: `gpt-4` → `claude-3` → `gemini-pro` |
| 🏷️ **Model Aliasing**      | Use `gpt-4-turbo` → maps to actual model in config       |
| ⚡ **Smart Caching**       | TTL-based response caching to cut costs                  |
| 📊 **Full Audit Trail**    | Every request/response logged to SQLite                  |
| 🔑 **API Key Management**  | Create, revoke, rotate keys from dashboard               |
| 🚀 **Streaming**           | SSE streaming with tool call support                     |
| 🌐 **Web Dashboard**       | Vue 3 SPA embedded in binary                             |

#### Providers Supported

```
┌────────────────────────────────────────────────────────────────┐
│                                                                │
│   OpenAI          Anthropic          Google Gemini              │
│   ├─ GPT-4o      ├─ Claude 3.5      ├─ Gemini 1.5 Pro        │
│   ├─ GPT-4       ├─ Claude 3       └─ Gemini 1.5 Flash       │
│   └─ GPT-3.5     └─ Claude 2                                   │
│                                                                │
│   Groq            Ollama              Custom (OpenAI-like)     │
│   ├─ Llama 3.1   ├─ Llama 3         ├─ LM Studio             │
│   └─ Mixtral     ├─ Mistral         └─ Local endpoints       │
│                  └─ CodeLlama                                │
│                                                                │
└────────────────────────────────────────────────────────────────┘
```

📖 [Docs](docs/rook/README.md) · [API Reference](docs/rook/api.md) · [Dashboard](apps/rook/resources/js/README.md) · [Configuration](docs/rook/configuration.md)

---

### 🤖 Huginn — Local Coding Agent

> *"Your AI coding partner that respects your privacy."*

Huginn is a Rust-powered coding assistant that runs locally with access to your codebase.

```
┌─────────────────────────────────────────────────────────────────────────┐
│                                                                          │
│   You: "Refactor the auth module to use async/await"                    │
│                                                                          │
│   Huginn Processing:                                                     │
│                                                                          │
│   ┌─────────────┐     ┌──────────────┐     ┌─────────────────────┐   │
│   │  Parse      │────▶│  LLM Call   │────▶│  Execute Tools      │   │
│   │  Intent     │     │  (Provider) │     │                     │   │
│   └─────────────┘     └──────────────┘     ├─────────────────────┤   │
│                                              │ Read auth/*.rs     │   │
│                                              │ Edit files         │   │
│                                              │ Run cargo check    │   │
│                                              └─────────────────────┘   │
│                                                                          │
│   Response: Here's the refactored auth module...                         │
│                                                                          │
└─────────────────────────────────────────────────────────────────────────┘
```

#### Key Features

| Feature                | Description                                                                               |
|------------------------|-------------------------------------------------------------------------------------------|
| 💻 **Native TUI**      | Beautiful terminal interface with Ratatui                                                 |
| 🔒 **Privacy First**   | With local providers, code stays local; remote providers receive prompts and file context |
| 🛠️ **Native Tools**    | File ops, terminal, git — all built-in                                                    |
| 🔌 **MCP Integration** | Connect to any MCP stdio server                                                           |
| 💾 **Session Memory**  | SQLite-backed conversation history                                                        |
| 📋 **Scoped Context**  | Per-repo `AGENTS.md` for instructions                                                     |

📖 [Docs](docs/huginn/README.md) · [TUI Guide](docs/huginn/README.md#-tui-guide) · [MCP Setup](docs/huginn/README.md#-mcp-integration)

---

### 🧠 Muninn — Persistent Memory

> *"Give your AI agents a memory that lasts."*

Muninn is a persistent memory system that provides AI agents with three-tier memory backed by a Neo4j graph database.

```
┌─────────────────────────────────────────────────────────────────────────┐
│                                                                          │
│   Muninn: Three-Tier Memory System                                       │
│                                                                          │
│   ┌──────────────┐   ┌──────────────┐   ┌──────────────┐              │
│   │  Short-Term  │──▶│  Long-Term   │──▶│   Reasoning  │              │
│   │   Memory     │   │   Memory     │   │   Memory     │              │
│   │              │   │              │   │              │              │
│   │ Conversations│   │  Entities    │   │   Traces     │              │
│   │  Context     │   │  Facts       │   │  Tool Calls  │              │
│   │  Messages    │   │  Relations   │   │   Plans      │              │
│   └──────────────┘   └──────┬───────┘   └──────┬───────┘              │
│                              │                  │                       │
│                              ▼                  ▼                       │
│                      ┌─────────────────────────────────┐              │
│                      │        Neo4j Graph DB           │              │
│                      │   Entities · Relationships      │              │
│                      │   Embeddings · Vector Index     │              │
│                      └─────────────────────────────────┘              │
│                                                                          │
│   Extraction: NLP (Spacy) / LLM  ·  Embeddings: OpenAI / MiniLM / Hash │
│   MCP Server: Memory tools for Huginn and other agents                  │
│                                                                          │
└─────────────────────────────────────────────────────────────────────────┘
```

#### Key Features

| Feature                  | Description                                                              |
|--------------------------|--------------------------------------------------------------------------|
| 🧠 **Three Tiers**       | Short-term, long-term, and reasoning memory with automatic consolidation |
| 🔗 **Graph Storage**     | Neo4j graph database for entities, facts, and relationships              |
| 🔍 **Semantic Search**   | Vector embeddings for similarity-based retrieval (OpenAI, MiniLM, Hash)  |
| 🔌 **MCP Server**        | Exposes memory tools via Model Context Protocol for agent integration    |
| 🤖 **Entity Extraction** | NLP-based (Spacy) and LLM-based entity and relationship extraction       |
| 🔄 **Consolidation**     | Automatic deduplication, summarization, and entity resolution            |

📖 [Docs](docs/muninn/README.md) · [Architecture](docs/muninn/architecture.md) · [API Reference](docs/muninn/reference-api-artifacts.md)

---

## ✨ Why Cortex?

### The Problem

Building with AI is fragile:

| Pain Point            | Impact                  |
|-----------------------|-------------------------|
| Provider goes down    | Your app breaks         |
| Need to switch models | Code changes everywhere |
| Audit requirements    | No visibility           |
| Cost spikes           | Budget surprises        |
| Multiple providers    | SDK hell                |

### The Solution

```
┌─────────────────────────────────────────────────────────────────────┐
│                         With Cortex                                │
├─────────────────────────────────────────────────────────────────────┤
│                                                                     │
│   ❌ Provider down?     ──▶  ✅ Automatic failover                  │
│   ❌ Hard-coded models  ──▶  ✅ Model aliases                       │
│   ❌ No audit trail     ──▶  ✅ Full request logging                │
│   ❌ SDK complexity     ──▶  ✅ Single OpenAI-compatible API        │
│   ❌ Cost overruns     ──▶  ✅ Response caching                     │
│                                                                     │
└─────────────────────────────────────────────────────────────────────┘
```

### Performance

| Metric               | Value                         |
|----------------------|-------------------------------|
| **Response Time**    | <5ms overhead (proxy latency) |
| **Cache Hit**        | ~50ms (vs 500ms+ API call)    |
| **Memory Footprint** | ~20MB (Rook)                  |
| **Binary Size**      | ~15MB (static, musl)          |

---

## 🚀 Quick Start

### Prerequisites

```
┌────────────────────────────────────────────────────────────────┐
│  Tool        │  Version  │  Install                           │
├──────────────┼───────────┼────────────────────────────────────┤
│  Rust        │  1.81+   │  curl --proto '=https' -sSf \       │
│              │          │    https://sh.rustup.rs | sh        │
│  Node.js     │  24+     │  nvm install 24                     │
│  pnpm        │  latest  │  npm i -g pnpm                      │
│  Docker      │  latest  │  docker.com/get-started             │
└────────────────────────────────────────────────────────────────┘
```

### Install Rook

```bash
# Clone the repo
git clone https://github.com/dallay/cortex.git
cd cortex

# Install dependencies
pnpm install

# Build Rook (with embedded dashboard)
cargo build --release -p rook

# Run it (reads ~/.cortex/rook/config.toml by default)
cargo run --release -p rook
```

### Configure Rook

Initialize `~/.cortex/rook/config.toml` and encryption secrets with `rook init`, or create `~/.cortex/rook/config.toml` directly:

```toml
[server]
host = "127.0.0.1"
port = 3773

[routing]
strategy = "priority"

[cache]
enabled = true
ttl_secs = 3600

[auth.api_keys]
enabled = true
```

> **Note:** Providers are configured via the REST API at `/api/providers` after startup.
> See [Configuration](docs/rook/configuration.md) for full configuration options.

### Test It

```bash
# Health check
curl http://localhost:3773/health

# OpenAI-compatible chat completions (requires API key authentication)
curl http://localhost:3773/v1/chat/completions \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer your-api-key" \
  -d '{
    "model": "gpt-4",
    "messages": [{"role": "user", "content": "Hello!"}]
  }'

# Or disable auth for testing (development only):
# Add to ~/.cortex/rook/config.toml:
# [auth.api_keys]
# enabled = false
```

### Open Dashboard

```bash
# Dashboard is embedded at /dashboard/
# macOS:
open http://localhost:3773/dashboard/
# Linux:
xdg-open http://localhost:3773/dashboard/
# Or just copy the URL to your browser

# Login with admin credentials (set on first run)
```

---

## 🏗️ Architecture

Explore the system visually with our [interactive architecture diagrams](docs/architecture/):

- **[Cortex Overview](docs/architecture/cortex-overview.html)** — Full flow across all products
- **[Huginn internals](docs/architecture/huginn-architecture.html)** — Agent loop, plugins, tools
- **[Muninn internals](docs/architecture/muninn-architecture.html)** — Memory tiers, extraction, Neo4j
- **[Rook internals](docs/architecture/rook-architecture.html)** — Proxy, router, cache, providers

### Project Structure

```
cortex/
│
├── apps/
│   ├── rook/                    # 🛡️ Rook binary
│   │   ├── src/
│   │   │   ├── main.rs          # Entry point
│   │   │   ├── server.rs        # Axum server
│   │   │   └── routes/          # HTTP handlers
│   │   └── dashboard/           # 📊 Vue SPA (embedded)
│   │       ├── src/views/       # Page components
│   │       ├── src/components/ # UI components
│   │       ├── src/stores/     # Pinia state
│   │       └── e2e/            # Playwright tests
│   │
│   ├── huginn/                 # 🤖 Huginn binary
│   │   └── src/
│   │
│   └── muninn/                 # 🧠 Muninn binary
│       └── src/
│
├── crates/
│   │
│   ├── domain/                  # 💼 Business logic (zero deps)
│   │   ├── shared-kernel/       # Core types & traits
│   │   └── rook-core/          # Domain models & ports
│   │
│   ├── application/            # 🎻 Use cases
│   │   └── rook-usecases/      # Business rules
│   │
│   ├── infrastructure/         # 🔌 External adapters
│   │   ├── providers-core/     # Common provider types & sanitization
│   │   ├── providers-openai/   # OpenAI & Groq-compatible client
│   │   ├── providers-anthropic/# Anthropic client
│   │   ├── providers-gemini/   # Google Gemini client
│   │   ├── providers-ollama/   # Ollama client
│   │   ├── auth-sqlite/        # API key management
│   │   ├── audit-sqlite/       # Request logging
│   │   ├── cache-memory/       # TTL cache
│   │   └── transport-axum/     # HTTP transport
│   │
│   ├── huginn/                 # 🤖 Huginn crates
│   │   ├── core/               # Domain contracts
│   │   ├── application/        # Use cases
│   │   ├── runtime/            # Implementations
│   │   └── presentation/       # TUI
│   │
│   └── muninn/                 # 🧠 Muninn crates
│       ├── core/               # Memory contracts
│       ├── application/        # Memory service
│       ├── neo4j/              # Graph DB adapter
│       ├── mcp/                # MCP server
│       └── providers/          # Embedding backends
│
├── docs/                       # 📖 Documentation
│   ├── architecture/           # Interactive diagrams
│   │   ├── cortex-overview.html
│   │   ├── huginn-architecture.html
│   │   ├── muninn-architecture.html
│   │   └── rook-architecture.html
│   ├── rook/                   # Rook docs
│   │   ├── architecture.md
│   │   ├── api.md
│   │   ├── configuration.md
│   │   ├── providers.md
│   │   └── deployment.md
│   ├── huginn/                 # Huginn docs
│   │   ├── architecture.md
│   │   └── ...
│   └── muninn/                 # Muninn docs
│       ├── architecture.md
│       └── ...
│
└── dev/                        # 🐳 Testing
    ├── docker-compose.yml      # Multi-distro E2E
    ├── docker-compose.dev.yml  # Smoke test container
    └── docker-compose.test.yml # Test environment
```

### Tech Stack

| Layer           | Technology          | Why                        |
|-----------------|---------------------|----------------------------|
| **Language**    | Rust 1.81+          | Memory safety, performance |
| **HTTP Server** | Axum                | Ergonomic, async           |
| **Runtime**     | Tokio               | Proven async runtime       |
| **Database**    | SQLite              | Zero-config, portable      |
| **Frontend**    | Vue 3 + TypeScript  | Reactive, typed            |
| **Build**       | Vite                | Fast HMR                   |
| **TUI**         | Ratatui             | Native, cross-platform     |
| **Testing**     | Vitest + Playwright | Fast + E2E                 |

---

## 🛠️ Development

### Setup

```bash
# Install dependencies
just setup
```

### Common Commands

```bash
# Format, lint, test
just fmt
just clippy
just test

# Run locally
just run              # Rook server
just run-dashboard    # Vite dev server
just huginn-run       # Huginn

# E2E testing
just test-e2e         # Full E2E suite
just dev-up           # Smoke test container

# Full CI locally
just ci-local
```

### Code Quality

```bash
# Rust only
cargo fmt --all
cargo clippy --all -- -D warnings

# Dashboard only
cd apps/rook
pnpm typecheck && pnpm build && pnpm exec vitest run
```

📖 [Development Guide](docs/development.md) · [Testing Guide](dev/README.md) · [Contributing](CONTRIBUTING.md)

---

## 📚 Documentation

| Guide                                          | Description                                   |
|------------------------------------------------|-----------------------------------------------|
| [Rook Application](apps/rook/README.md)        | Rook binary overview and usage                |
| [Rook Architecture](docs/rook/architecture.md) | How Rook works internally                     |
| [API Reference](docs/rook/api.md)              | All HTTP endpoints                            |
| [Configuration](docs/rook/configuration.md)    | Complete config reference                     |
| [Providers](docs/rook/providers.md)            | Provider setup and quirks                     |
| [Deployment](docs/rook/deployment.md)          | Production deployment                         |
| [Huginn Application](apps/huginn/README.md)    | Local coding agent overview and quick start   |
| [Huginn Guide](docs/huginn/README.md)          | Coding agent usage and configuration          |
| [Muninn Application](apps/muninn/README.md)    | Persistent memory overview, CLI, and status   |
| [Muninn Documentation](docs/muninn/README.md)  | Compatibility status and technical references |
| [Dev Testing](dev/README.md)                   | Local testing with Docker                     |

---

## 📊 Project Stats

<div align="center">

| Metric              | Value                                                 |
|---------------------|-------------------------------------------------------|
| 🦀 **Rust Version** | 1.81+ (MSRV)                                          |
| 📦 **Crates**       | 40+ packages                                          |
| 🌐 **Providers**    | 5 (OpenAI, Anthropic, Gemini, Ollama, Groq)           |
| 📄 **License**      | MIT                                                   |
| ⭐ **Stars**        | [GitHub](https://github.com/dallay/cortex/stargazers) |

</div>

---

## ♿ Accessibility

Cortex is committed to making its tools and documentation accessible to everyone. Please see our [Accessibility Statement](ACCESSIBILITY.md) for details on our commitment, current status, and how to report accessibility barriers.

If you encounter an accessibility issue, please [file an accessibility report](https://github.com/dallay/cortex/issues/new?template=accessibility.yml).

---

## 🤝 Contributing

We welcome contributions! Please see [CONTRIBUTING.md](CONTRIBUTING.md) for:

- Ground rules and code of conduct
- Development setup and workflow
- Code style guidelines
- Pull request process with accessibility checklist
- Issue templates for bugs, features, and accessibility reports

We follow the [Contributor Covenant Code of Conduct](CODE_OF_CONDUCT.md).

---

## 📄 License

MIT License. See [LICENSE](LICENSE). By contributing to Cortex, you agree that your contributions will be licensed under the MIT License.

---

## 👥 Community

| Channel                                           | Purpose                                                 |
|---------------------------------------------------|---------------------------------------------------------|
| [Issues](https://github.com/dallay/cortex/issues) | Bug reports, accessibility issues, and feature requests |
| [DeepWiki](https://deepwiki.com/dallay/cortex)    | AI-powered docs                                         |

---

<div align="center">

**Built with Rust** · **Designed for Production** · **Ready for Your AI Stack**

</div>

---

<details>
<summary><b>Ask DeepWiki</b> — AI-powered Q&amp;A over this repository</summary>

<br />

[![Ask DeepWiki](https://img.shields.io/badge/Ask-DeepWiki-0B5FFF?logo=readthedocs&logoColor=white)](https://deepwiki.com/dallay/cortex)

DeepWiki indexes Cortex and answers questions about the codebase in natural language:
[deepwiki.com/dallay/cortex](https://deepwiki.com/dallay/cortex).

</details>
