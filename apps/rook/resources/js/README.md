<div align="center">

# 📊 Rook Dashboard

Vue 3 Management Interface for Rook AI Proxy

[![Vue](https://img.shields.io/github/package-json/dependency-version/dallay/cortex/vue/main?filename=apps%2Frook%2Fpackage.json&logo=vuedotjs&color=4FC08D)](https://vuejs.org)
[![TypeScript](https://img.shields.io/github/package-json/dependency-version/dallay/cortex/dev/typescript/main?filename=apps%2Frook%2Fpackage.json&logo=typescript&color=3178C6)](https://www.typescriptlang.org)
[![Vite](https://img.shields.io/github/package-json/dependency-version/dallay/cortex/dev/vite/main?filename=apps%2Frook%2Fpackage.json&logo=vite&color=646CFF)](https://vitejs.dev)
[![Vitest](https://img.shields.io/github/package-json/dependency-version/dallay/cortex/dev/vitest/main?filename=apps%2Frook%2Fpackage.json&logo=vitest&color=6E9F18)](https://vitest.dev)
[![Playwright](https://img.shields.io/github/package-json/dependency-version/dallay/cortex/dev/@playwright%2Ftest/main?filename=apps%2Frook%2Fpackage.json&logo=playwright&color=2EAD33)](https://playwright.dev)
[![pnpm](https://img.shields.io/static/v1?label=pnpm&message=12.23.0&color=C867F2&logo=pnpm)](https://pnpm.io)
<!-- pnpm version from root package.json -->
[![License](https://img.shields.io/github/license/dallay/cortex)](https://github.com/dallay/cortex/blob/main/LICENSE)

</div>

---

## 🎯 What is the Dashboard?

The Rook Dashboard is a **Vue 3 SPA** that provides a visual interface for managing your Rook AI Proxy instance.

```
┌─────────────────────────────────────────────────────────────────────────┐
│                        Rook Dashboard Architecture                        │
├─────────────────────────────────────────────────────────────────────────┤
│                                                                         │
│   Browser (localhost:4747)                                             │
│        │                                                                │
│        │  Vue 3 SPA                                                     │
│        ▼                                                                │
│   ┌─────────────────────────────────────────────────────────────┐      │
│   │  Views                    │  Components                     │      │
│   │  ─────────────────────    │  ─────────────────────         │      │
│   │  • Login                  │  • ProviderCatalogCard          │      │
│   │  • Home                   │  • ConnectionListItem           │      │
│   │  • Providers              │  • ApiKeyForm                   │      │
│   │  • Provider Details       │  • DataTable                    │      │
│   │  • Provider Quota         │  • EmptyState                   │      │
│   │  • API Keys               │  • PageHeader                   │      │
│   │  • Combos                 │                                 │      │
│   │  • Endpoints              │                                 │      │
│   │  • Settings               │                                 │      │
│   └─────────────────────────────────────────────────────────────┘      │
│        │                                                                │
│        │  Vite Proxy (/api/* → port 3773)                             │
│        ▼                                                                │
│   ┌─────────────────────────────────────────────────────────────┐      │
│   │                     Rook Backend (port 3773)                │      │
│   └─────────────────────────────────────────────────────────────┘      │
│                                                                         │
└─────────────────────────────────────────────────────────────────────────┘
```

### Features

| Feature                    | Description                                                                       |
|----------------------------|-----------------------------------------------------------------------------------|
| 🔐 **Authentication**      | Secure login with Rook's admin credentials                                        |
| 🌍 **Provider Management** | Configure OpenAI, Anthropic, Gemini, Ollama and Groq, including OAuth connections |
| 📊 **Provider Quota**      | Token, cost and rate-limit usage per provider                                     |
| 🔑 **API Key CRUD**        | Create, view, rotate and revoke API keys with model and provider restrictions     |
| 🧠 **Model Catalog**       | Inspect the models available from active provider connections                     |
| 🔎 **Free Model Catalog** | Compare recurring free API tiers, verified promotions and Ollama models with source dates and limits |
| 🧩 **Combos**              | Build fallback chains of provider/model steps ordered by priority                 |
| 📡 **Endpoints**           | Reference of client-facing endpoints with copyable base URLs                      |
| 🌐 **i18n**                | English and Spanish translations                                                  |

### Current coverage

The dashboard covers authentication, health, providers (CRUD, connection test and OAuth), API
keys, the model catalog, the free-model catalog, provider quota, combos, combo aliases, model
aliases, cache, rate limits, usage and costs, telemetry and circuit-breaker resilience.

---

## 🚀 Quick Start

For repository setup, the two-process local workflow, Vite proxy configuration, and manual checks,
see the [Dashboard Development Guide](../../../../docs/development/dashboard.md). The shared
prerequisites and setup commands are in the [repository Development Guide](../../../../docs/development.md).

---

## 📁 Project Structure

```
apps/rook/
├── resources/js/
│   ├── views/           # 📄 Page components
│   │   ├── LoginView.vue
│   │   ├── HomeView.vue
│   │   ├── ProvidersView.vue
│   │   ├── ProviderDetailsView.vue
│   │   ├── ProvidersQuotaView.vue
│   │   ├── ApiKeysView.vue
│   │   ├── CombosView.vue
│   │   ├── EndpointsView.vue
│   │   └── SettingsView.vue
│   │
│   ├── components/     # 🧩 Reusable UI components
│   │   ├── ui/         # shadcn-vue primitives
│   │   └── *.vue       # Domain components (catalog, connections, keys)
│   │
│   ├── composables/    # 🔗 API-backed state (providers, keys, health)
│   ├── config/         # ⚙️ Provider catalog and endpoint reference
│   │
│   ├── stores/         # 📦 Pinia state management
│   │   ├── auth.ts
│   │   ├── theme.ts
│   │   └── counter.ts
│   │
│   ├── router/        # 🛤️ Vue Router configuration
│   │   └── index.ts
│   │
│   ├── locales/        # 🌐 i18n translations
│   │   ├── en.json
│   │   └── es.json
│   │
│   ├── lib/           # 🔌 Backend API client
│   │   └── api.ts
│   │
│   └── App.vue        # Root component
│
├── e2e/               # 🧪 Playwright E2E tests
│   ├── login.spec.ts
│   ├── providers.spec.ts
│   ├── api-keys.spec.ts
│   └── vue.spec.ts
│
├── vite.config.ts     # ⚡ Vite configuration
├── playwright.config.ts # 🎭 Playwright configuration
├── tsconfig.json      # 📘 TypeScript config
└── package.json       # 📦 Dependencies
```

---

## 🧪 Testing

The [Dashboard Development Guide](../../../../docs/development/dashboard.md) lists the Vitest,
typecheck, lint, and build commands. Docker-based Playwright setup and manual testing are in the
[E2E Testing Guide](../../../../dev/README.md#path-2--playwright-e2e-against-docker).

### Bazel targets

The dashboard also exposes Bazel targets from the repository root:

```bash
bazel build //apps/rook:dashboard_dist  # Hermetic Vite production build
bazel test //apps/rook:vitest           # Vitest suite
bazel test //apps/rook:typecheck        # vue-tsc --noEmit
```

These targets are hermetic and run in the Bazel sandbox via `@aspect_rules_js`
(`apps/rook/rook_dashboard.bzl`). Dependencies are resolved from the root `pnpm-lock.yaml` through
`npm.npm_translate_lock` in `MODULE.bazel`, so no local `pnpm install` is required before running
Bazel. The root `pnpm-lock.yaml` stays authoritative and no separate lockfile or workspace file is
created under `apps/rook/`. See the [Bazel guide](../../../../docs/bazel.md) for the full Bazel
workflow.

---

## 🎨 Development

For typecheck, lint, build, and test commands, use the
[Dashboard Development Guide](../../../../docs/development/dashboard.md).

### Adding a New View

```typescript
// resources/js/views/NewFeatureView.vue
<script setup lang="ts">
// Your component logic
</script>

<template>
  <div class="new-feature">
    <!-- Template -->
  </div>
</template>
```

### Adding a Component

```typescript
// resources/js/components/common/MyButton.vue
<script setup lang="ts">
interface Props {
  variant?: 'primary' | 'secondary'
}
defineProps<Props>()
</script>

<template>
  <button :class="['my-button', variant]">
    <slot />
  </button>
</template>
```

---

## 🔧 Environment Variables

| Variable         | Default                 | Description           |
|------------------|-------------------------|-----------------------|
| `API_TARGET`     | `http://127.0.0.1:3773` | Rook backend URL      |
| `BASE_PATH`      | `/dashboard`            | Application base path |
| `VITE_APP_TITLE` | `Rook Dashboard`        | Browser tab title     |

---

## 📚 Documentation

| Resource                                                              | Description                            |
|-----------------------------------------------------------------------|----------------------------------------|
| [Rook Docs](../../../../docs/rook/README.md)                             | Rook proxy documentation               |
| [API Reference](../../../../docs/rook/api.md)                            | Backend API endpoints                  |
| [Configuration](../../../../docs/rook/configuration.md)                  | Rook config options                    |
| [Dashboard Development Guide](../../../../docs/development/dashboard.md) | Local dashboard development and checks |
| [Docker E2E Guide](../../../../dev/README.md)                            | Docker-based integration testing       |

---

## ♿ Accessibility

Cortex is committed to accessibility. Please see the [Accessibility Statement](../../../../ACCESSIBILITY.md). If you encounter an accessibility barrier, [file a report](https://github.com/dallay/cortex/issues/new?template=accessibility.yml).

---

## 🤝 Contributing

See the [Contributing Guide](../../../../CONTRIBUTING.md) in the repository root.

---

## 📄 License

MIT License - same as [Cortex repository](https://github.com/dallay/cortex).

---

<div align="center">

**Vue 3** · **TypeScript** · **Pinia** · **Vue Router** · **i18n**

</div>
