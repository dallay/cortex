# Cortex website

Astro and TypeScript landing page for Cortex, with one route per product:
`/`, `/rook/`, `/huginn/`, and `/muninn/`.

From the repository root:

```bash
pnpm --filter @dallay/cortex-website... install --frozen-lockfile
pnpm --filter @dallay/cortex-website dev
```

## Validation

```bash
pnpm --filter @dallay/cortex-website lint
pnpm --filter @dallay/cortex-website check
pnpm --filter @dallay/cortex-website build
pnpm --filter @dallay/cortex-website test
python3 apps/website/tests/seo_test.py
pnpm --filter @dallay/cortex-website exec playwright install chromium
pnpm --filter @dallay/cortex-website test:a11y
pnpm --filter @dallay/cortex-website test:performance
```

Biome checks CSS, scripts, TypeScript, and Astro templates. Playwright and axe
check the four built pages on desktop and a mobile viewport. A separate
Chromium test throttles the network and CPU, and measures 2.5 seconds maximum
Largest Contentful Paint, 0.1 maximum layout shift, and 96 KiB maximum
transfer on every page. CI attaches reports for both suites. These are lab
budgets, not field Core Web Vitals.

## GitHub Pages

In the repository's **Settings → Pages**, select **GitHub Actions** as the
build source before the first deployment. No custom domain is required.
The workflow reads the configured origin and base path on `main`; pull
requests validate a build with the confirmed production origin and `/cortex/`
base path without publishing. On a relevant push
to `main` (or a manual run on `main`), GitHub Pages receives the same
`apps/website/dist/` artifact that passed the checks above.

For a local subpath preview, set `CORTEX_SITE_BASE` before building and keep
it set when running the tests or preview. `CORTEX_SITE_URL` is optional and
supplies the origin for canonical URLs. With a configured origin the site also
generates a sitemap index and XML, linked from its pages and discovery files.
Without an origin a local build omits canonical metadata and sitemap XML and
uses relative paths in its `llms.txt`.

The deployed project is <https://dallay.github.io/cortex/>. Its `robots.txt`
contains the project's sitemap URL as a discovery aid: search engines honor
`robots.txt` only at the origin root, which a project-site repository does not
control. Submit `https://dallay.github.io/cortex/sitemap-index.xml` in Search
Console for the project URL-prefix property after deployment rather than
assuming a subpath robots file changes the origin's crawling rules.

## Design

Product marks and colors come from the [brand foundations](../../docs/assets/brand/brand-foundations.md).
The layout adapts the Cortex field-guide prototype. [Taste Skill](https://www.tasteskill.dev/)
informed the full-width sections, real product examples, hover feedback, and
responsive visual checks. Rook's example is a local simulation; no requests are
sent to model providers.
