# Changelog

## [0.2.0](https://github.com/dallay/cortex/compare/muninn@v0.1.0...muninn@v0.2.0) (2027-01-02)


### Features

* **muninn:** add LLM and embedding providers for agent-memory 0.9.0 parity (E4) ([#1003](https://github.com/dallay/cortex/issues/1003)) ([85494e6](https://github.com/dallay/cortex/commit/85494e699d371b701f5cb27e8dc09c57209c98d2))
* **muninn:** add the Rust SDK and close parity foundation (E0, E1) ([#971](https://github.com/dallay/cortex/issues/971)) ([22d1f52](https://github.com/dallay/cortex/commit/22d1f52a29566909ecd42e7c6074933c5d59483b))
* **muninn:** extraction, resolution and enrichment parity with agent-memory 0.9.0 ([#983](https://github.com/dallay/cortex/issues/983)) ([77c48c8](https://github.com/dallay/cortex/commit/77c48c820e16c786306782688c5b4f3184a5ce7a))
* **rook:** show Codex account metadata in dashboard ([#869](https://github.com/dallay/cortex/issues/869)) ([d2b2462](https://github.com/dallay/cortex/commit/d2b24629ad9224a77364e986c180f05829f71603))


### Bug Fixes

* **muninn:** gate SDK MiniLM loading to the targets that compile it ([#976](https://github.com/dallay/cortex/issues/976)) ([f3d40f3](https://github.com/dallay/cortex/commit/f3d40f30b47de995d041d63a2fa0e2330fc87fe3))
* **muninn:** parse Origin authority for loopback MCP requests ([#999](https://github.com/dallay/cortex/issues/999)) ([cdf2bee](https://github.com/dallay/cortex/commit/cdf2beec3df68e9ef188d41fedcd894b05bd1595))
* **muninn:** require bridge:admin scope on clear_all_data ([#995](https://github.com/dallay/cortex/issues/995)) ([81e6a2f](https://github.com/dallay/cortex/commit/81e6a2f61a1c4e415d63e475a482e1dce13a7562))


### Performance

* **muninn:** embed query once and run MCP searches concurrently ([#967](https://github.com/dallay/cortex/issues/967)) ([c39398a](https://github.com/dallay/cortex/commit/c39398a6091e6fdc75e8a18c3e43397d3cb68bb0))
* **muninn:** make HTTP MCP dispatch lock-free with atomic freeze ([#996](https://github.com/dallay/cortex/issues/996)) ([eefb430](https://github.com/dallay/cortex/commit/eefb430003e8e627abb43c52bb17f0e11655f368))


### Styles

* reformat dashboard and website files ([56e0492](https://github.com/dallay/cortex/commit/56e0492969706b123e8b04d48e9db8b1b42dc8bb))

## 0.1.0 (2026-12-07)

### Features

* **bazel:** introduce the Bazel bootstrap and an informational crate classifier ([#729](https://github.com/dallay/cortex/issues/729)) ([317e72a](https://github.com/dallay/cortex/commit/317e72aacbb761e47b42638f2b546bb71d1d0d4b))
* **muninn:** add tested Agent Memory contract compatibility on Bolt ([#740](https://github.com/dallay/cortex/issues/740)) ([d8a5446](https://github.com/dallay/cortex/commit/d8a5446d1e2a72e57629cdf12514679f2c093fc0))
* **muninn:** add MiniLM CPU provider with identity ([8279902](https://github.com/dallay/cortex/commit/82799026b918c19b7e780a36b51ac1f9f13005e7))
* **muninn:** add Rust memory core, Neo4j adapter and TCK bridge ([582cd17](https://github.com/dallay/cortex/commit/582cd17ec7a77aa86e07e205b6cef17ff4427641))
* **muninn:** add scoped MCP retrieval integration ([eef17a6](https://github.com/dallay/cortex/commit/eef17a615074c92cccda106a5073ba990afce52f))
* **muninn:** add versioned OCI release and private MCP pilot ([#871](https://github.com/dallay/cortex/issues/871)) ([6a7eb7a](https://github.com/dallay/cortex/commit/6a7eb7ad56dae6dbda4245642fdca0d1f720ac2e))
* **muninn:** close P0/P1 Bolt parity, integrity, buffered writer, and MCP auth gaps ([#776](https://github.com/dallay/cortex/issues/776)) ([b7c5d2d](https://github.com/dallay/cortex/commit/b7c5d2d3eaf6fc1c8181dcfb2f1a8dfc1edfadb4))
* **muninn:** complete implementation plan phases 1-6 ([56ed697](https://github.com/dallay/cortex/commit/56ed69735b9806a90bc424f053ea38873e8959d4))
* **muninn:** complete retrieval and preference safeguards ([020464a](https://github.com/dallay/cortex/commit/020464ac17979bf528f4c4ded8342ffd87a7f8e8))
* **muninn:** implement scoped memory and idempotent writes ([9913bd2](https://github.com/dallay/cortex/commit/9913bd21035c893b9236eebd28cd56e0dfec5da7))
* **muninn:** integrate MiniLM and require embedding identity ([72cdff8](https://github.com/dallay/cortex/commit/72cdff8c1f6206d2eccb55137c29f4e1c15cc7a9))
* **muninn:** integrate scoped memory and evaluation harness ([bd81ecd](https://github.com/dallay/cortex/commit/bd81ecdfb3bc3f5d3a0797e0e5577742203f8be2))
* **muninn:** register enrichment stages and add the fused get_context ([93656aa](https://github.com/dallay/cortex/commit/93656aa1399d4548e3bee013d60cef9ca5a27906))
* **muninn:** register the spaCy extraction stage in the shipped binary ([b4d02ca](https://github.com/dallay/cortex/commit/b4d02cafc9835ecd7fe72786c56f57695f2b07ef))

### Bug Fixes

* **bazel:** add missing rust_test targets to nine BUILD.bazel files ([d8a5446](https://github.com/dallay/cortex/commit/d8a5446d1e2a72e57629cdf12514679f2c093fc0))
* **ci:** allow whitespace in needs array for CI contract tests ([#686](https://github.com/dallay/cortex/issues/686)) ([9014ff9](https://github.com/dallay/cortex/commit/9014ff9f66eca8f91a0a53f5ee4a95b6ffbff8d4))
* **ci:** repair Bazel, release, and OSV workflows ([#750](https://github.com/dallay/cortex/issues/750)) ([53936a3](https://github.com/dallay/cortex/commit/53936a39aa04c9d88d7c7c472a596fecc9694aaf))
* **muninn:** align workspace dependencies after merge with main ([e85fe83](https://github.com/dallay/cortex/commit/e85fe832f929dddb83b9af16fc742314df91e23f))
* **muninn:** resolve all clippy warnings in ontology, core, mcp, observability ([eb393b3](https://github.com/dallay/cortex/commit/eb393b3983fdd97e4ff9520fc1c869e992ac3b97))
* **muninn:** satisfy the workspace clippy gate ([7eb39a6](https://github.com/dallay/cortex/commit/7eb39a6b1b5b0b5bbbf0b1b14a1ffecf8622fbf4))

### Performance

* **ci:** remove duplicated nextest run and pin llvm-cov provisioning ([#696](https://github.com/dallay/cortex/issues/696)) ([df6b8da](https://github.com/dallay/cortex/commit/df6b8da9f6fed8b7ad9c05472776598903bdb120))

### Documentation

* **readme:** add product READMEs and quality badges ([#789](https://github.com/dallay/cortex/issues/789)) ([df0bb43](https://github.com/dallay/cortex/commit/df0bb433e3943f424ab528898ade43df2c53f857))

### Tests

* **muninn:** align the enrichment contract test with the pinned write set ([08e715f](https://github.com/dallay/cortex/commit/08e715f1ed2996708cf0bd17f186a7eb85a1ee3e))

## Changelog

Changes to Muninn are recorded here. Release Please owns the versioned entries.

## Unreleased

- Prepare a versioned OCI distribution and an isolated Neo4j-backed MCP pilot.
