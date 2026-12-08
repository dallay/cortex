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
- A local Lighthouse 12.8.2 simulated mobile run scored 100/100 on each
  page. CI requires at least 90/100 per page.
- The workflow retains Playwright and Lighthouse reports. Pages deployment
  is gated on validation and only runs on `main`.

These checks ran locally. They are not evidence of a GitHub Pages deployment.
