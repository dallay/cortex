---
applyTo: "apps/rook/dashboard/**"
---

# Rook dashboard — Interface instructions

These instructions extend `.agents/AGENTS.md` and `.agents/contexts/rook.md`.
Both contracts remain mandatory. Paths below are relative to
`apps/rook/dashboard` unless explicitly stated otherwise.

## UI conventions

- Use the existing Vue, TypeScript and Tailwind conventions. Reuse
  `src/components/ui` and tokens in `src/style.css`; do not duplicate components
  or hardcode colors.
  Enforced by: `check-dashboard-conventions.cjs` · `design-tokens` (only for color literals outside `src/style.css` and `src/components/ui`; component reuse is reviewed).
- Import workspace modules through the `@/` alias defined in `tsconfig.json` and
  `vite.config.ts`, or use a same-directory (`./`) specifier. Do not write
  parent-relative (`../`) specifiers, including lazy route components.
  Enforced by: `biome` · `style.noRestrictedImports` (vendored components under `src/components/ui` are not linted).
- All visible text uses vue-i18n. Update both `src/locales/en.json` and
  `src/locales/es.json` in the same change.
  Enforced by: `check-dashboard-conventions.cjs` · `locale-parity` (key parity only; using vue-i18n for visible text is reviewed).
- Every view handles loading, empty, error and denied states; reuse
  `LoadingState`, `EmptyState` and `ErrorBanner`.
- Preserve keyboard navigation, accessible labels, visible focus and useful
  recovery feedback. Verify interactions, not just successful rendering.
- Respect Rook's management cookie and CSRF contracts. UI visibility never
  replaces backend authorization.

## Tests and commands (from repository root)

- Follow Red → Green → Refactor for behavior changes. Colocate Vitest tests as
  `*.spec.ts`; test observable interactions and failure states.
  Enforced by: `check-dashboard-conventions.cjs` · `spec-colocation` (naming and location only; what a test asserts is reviewed).
- Run `pnpm --filter @dallay/rook-dashboard exec vitest run [file]`,
  `pnpm --filter @dallay/rook-dashboard run typecheck`, and
  `pnpm --filter @dallay/rook-dashboard exec biome ci .` as applicable.
- Verify affected critical flows with Playwright in `apps/rook/dashboard/e2e/`
  or `dev/e2e/`. Read `dev/README.md` for E2E prerequisites.
- Consult `apps/rook/dashboard/README.md` for setup. Use the root pnpm lockfile;
  never create a dashboard lockfile or workspace file.
