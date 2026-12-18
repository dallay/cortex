# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

The primary user is a platform operator who configures and operates a Rook instance. The operator manages provider connections, routing, and access, and investigates operational status. The dashboard's highest-priority job is to let this user configure Rook safely.

## Product Purpose

Rook Dashboard is the web management interface for Rook, Cortex's AI gateway. It lets operators manage provider connections and API keys, configure routing and aliases, and inspect available usage, quota, health, cache, telemetry, and resilience information.

The confirmed success outcome is safe configuration by platform operators. No quantitative success measure has been approved.

## Positioning

Open decision: the dashboard has no validated distinct positioning or approved differentiation. Repository product requirements identify the audience and Rook positioning as unvalidated; treat proposed positioning as a hypothesis, not a product claim.

## Operating Context

- The dashboard is a Vue single-page web application embedded in the Rook binary and served at `/dashboard/`.
- The dashboard communicates with the Rook backend through management and health endpoints. Local development uses Vite and proxies `/api/*` and `/health` to the backend.
- Management workflows require an authenticated administrator session. State-changing management requests require CSRF validation.
- Usage and telemetry information can be unavailable or disabled, depending on the configured Rook capabilities.

## Capabilities and Constraints

- Operators can manage provider connections, including supported provider authentication and connection settings; create, view, rotate, and revoke API keys; inspect available provider models; and configure combos and model aliases.
- The dashboard also provides endpoint references and views for provider quota, usage and costs, rate limits, cache, telemetry, and resilience.
- Available providers, API behavior, and operational data depend on documented Rook support and deployment configuration. Do not imply universal provider or protocol compatibility.
- Management authorization and CSRF protections are required. Provider credentials must not be exposed in responses or logs.
- Usage data can return `503 USAGE_RECORDER_UNAVAILABLE` when its recorder is unavailable. Telemetry can return `501` when disabled; do not present unavailable or disabled data as a valid measurement.

## Brand Commitments

- Rook is an independent product brand, separate from Huginn and the Cortex umbrella.
- The maintainer-provided Rook brand library is external to this repository. Its guide identifies the identity as `WORKING_GUIDELINES / AFFINITY_REVIEWED`; final production identity sign-off remains open. Do not describe the identity as production-approved or treat proposed guidance as an approved commitment.

## Evidence on Hand

- The existing dashboard implementation and `apps/rook/resources/js/README.md` document the current interface and capabilities.
- `docs/rook/product-requirements.md` distinguishes current documented behavior from proposals and identifies the target audience, positioning, and target metrics as unvalidated.
- `ACCESSIBILITY.md` records an aspirational WCAG 2.2 Level AA target and notes that formal conformance has not been evaluated.
- No validated market evidence, dashboard success metrics, customer testimonials, or case studies are established in the reviewed product documentation. Do not invent them.

## Product Principles

- Make safe operator configuration the primary dashboard outcome; preserve authorization and request-integrity protections.
- Represent operational information accurately, including when a capability is unavailable or disabled.
- Describe provider and API support within documented limits; do not imply broader compatibility than Rook provides.

## Accessibility & Inclusion

The project targets WCAG 2.2 Level AA as an aspiration, not a verified conformance claim. Maintain keyboard operation, screen-reader support, clear visual contrast, and plain-language interface text. A comprehensive screen-reader audit has not been completed; charts, dynamic updates, and some form feedback have documented accessibility gaps.