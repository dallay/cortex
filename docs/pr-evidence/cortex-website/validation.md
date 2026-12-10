# Cortex website validation

## Before

The saved field-guide prototype was a standalone HTML file. The repository
had no Cortex website workflow or automated website checks.

## After

- Playwright captures show the previous prototype and the Astro build at
  1440 px and 390 px, including all three product pages on the new build.
- Biome, Markdown lint, Astro check, and actionlint pass.
- The static build generates four routes; four smoke tests pass under the
  GitHub Pages base path `/cortex/`.
- Ten Playwright tests pass. They check all four pages at desktop and mobile
  widths with axe WCAG 2.0/2.1 A/AA tags, plus keyboard navigation and the
  simulated Rook fallback.
- The workflow retains Playwright accessibility and performance reports.
  Pages deployment is gated on validation and only runs on `main`.

## Mobile performance lab

The first audit used Lighthouse 12.8.2 (100/100 locally on all four pages).
OSV flagged dependencies in that audit tool, so the final workflow replaces
it with explicit cold-load Chromium budgets. The local `/cortex/` build
produced these measurements with mobile emulation, 4× CPU throttling and
150 ms network latency. This is not a Lighthouse score or field data.

| Route      | Largest Contentful Paint | Layout shift |     Transfer |
|------------|-------------------------:|-------------:|-------------:|
| `/`        |                   456 ms |            0 | 11,201 bytes |
| `/rook/`   |                   428 ms |            0 |  7,693 bytes |
| `/huginn/` |                   424 ms |            0 |  7,898 bytes |
| `/muninn/` |                   412 ms |            0 |  6,357 bytes |

The gate allows at most 2,500 ms, 0.1 layout shift, and 96 KiB per route,
with all measured requests same-origin.

These checks ran locally. They are not evidence of a GitHub Pages deployment.
