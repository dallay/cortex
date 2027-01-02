# Changelog

All notable Rook releases are documented in this file.

The file is maintained by Release Please. Rook releases use the independent
`rook@vX.Y.Z` tag and never imply a repository-wide Cortex version.

## [0.5.0](https://github.com/dallay/cortex/compare/rook@v0.4.0...rook@v0.5.0) (2027-01-02)


### Features

* **muninn:** extraction, resolution and enrichment parity with agent-memory 0.9.0 ([#983](https://github.com/dallay/cortex/issues/983)) ([77c48c8](https://github.com/dallay/cortex/commit/77c48c820e16c786306782688c5b4f3184a5ce7a))


### Bug Fixes

* **rook:** add live regions to feedback and form error components ([#997](https://github.com/dallay/cortex/issues/997)) ([1c9b3d2](https://github.com/dallay/cortex/commit/1c9b3d294ffa30741d9ecf25d02640b01d926a8c))
* **rook:** calibrate OKLCH tokens and opaque focus rings ([#998](https://github.com/dallay/cortex/issues/998)) ([fdfaae8](https://github.com/dallay/cortex/commit/fdfaae837e3fa5b7a159add3fb550ed9eb520c66))
* **rook:** unify dashboard shells with accessible landmarks ([#1000](https://github.com/dallay/cortex/issues/1000)) ([001141d](https://github.com/dallay/cortex/commit/001141d6e59d96017faac1e97b12f4e876f3114f))


### Performance

* **rook:** batch SQLite combo and routing state queries ([#1002](https://github.com/dallay/cortex/issues/1002)) ([a6ab34e](https://github.com/dallay/cortex/commit/a6ab34e757772aa4db624e85c548633d3ebf1d80))


### Documentation

* **rook:** align quick start configs, CLI reference, and Docker docs ([#988](https://github.com/dallay/cortex/issues/988)) ([4e12265](https://github.com/dallay/cortex/commit/4e12265f2c0cd4eafe8bd618d0869a09a68bc76a))


### Code Refactoring

* **rook:** migrate server tests to laravel-rust and remove dead axum wiring ([#992](https://github.com/dallay/cortex/issues/992)) ([a0e1483](https://github.com/dallay/cortex/commit/a0e148354f732c5455a2b2f61d120a813b4c55f9))
* **rook:** retire transport-axum and migrate integration tests ([#993](https://github.com/dallay/cortex/issues/993)) ([3149c76](https://github.com/dallay/cortex/commit/3149c76de7f17f1f2e74cb7608edafd36e3a7bb5))


### Continuous Integration

* **e2e:** preserve failure diagnostics and skip CI dev server ([#987](https://github.com/dallay/cortex/issues/987)) ([aa3bb25](https://github.com/dallay/cortex/commit/aa3bb25ffaf83d5b1fbc64df7b2b05bc504ae1b0))


### Tests

* **e2e:** enforce Playwright lint guardrails and negative-path specs ([#1004](https://github.com/dallay/cortex/issues/1004)) ([e3e12e6](https://github.com/dallay/cortex/commit/e3e12e612a58eaf50495dd48bd07e8b398f7fddb))


### Chores

* **rook:** prune unused UI components and dependencies ([#991](https://github.com/dallay/cortex/issues/991)) ([f534b81](https://github.com/dallay/cortex/commit/f534b81a1a17f0158ba6d6b368ba7ecaad2f03a8))

## [0.4.0](https://github.com/dallay/cortex/compare/rook@v0.3.0...rook@v0.4.0) (2026-12-31)


### Features

* **rook:** add chat playground route and SDK quickstart snippets ([cbf9e42](https://github.com/dallay/cortex/commit/cbf9e42f5e62f1423ba179f1e43e31b86ddbfdb5))
* **rook:** add usage status filters, time presets, and request detail drawer ([5c46b8f](https://github.com/dallay/cortex/commit/5c46b8f846537a44ff6769833d6e6dab857d437a))
* **rook:** add usage status filters, time presets, and request detail drawer ([#953](https://github.com/dallay/cortex/issues/953)) ([51afc61](https://github.com/dallay/cortex/commit/51afc61eb753a8a421922a9196f1f7511b3206a5))
* **rook:** introduce shared AsyncViewState wrapper and HomeView error recovery ([#964](https://github.com/dallay/cortex/issues/964)) ([07205cf](https://github.com/dallay/cortex/commit/07205cf13efd2a2575ca99a05d5935dd7a5cc607))
* **rook:** show read-only runtime settings and wire sidebar navigation ([#957](https://github.com/dallay/cortex/issues/957)) ([6350c29](https://github.com/dallay/cortex/commit/6350c2975c233fea2071bab345cc821291901455))


### Bug Fixes

* **dashboard:** add router-agnostic navigation helper and full-page sidebar flags ([#968](https://github.com/dallay/cortex/issues/968)) ([378b325](https://github.com/dallay/cortex/commit/378b325c677f2cd21d2cbdc9e723f2bb0ae4b1e0))
* **rook:** add explicit ErrorBanner actions and fix HomeView states ([#951](https://github.com/dallay/cortex/issues/951)) ([18570fb](https://github.com/dallay/cortex/commit/18570fb9b3d116fa236040e1cbfe30a07f6b0a3c))
* **rook:** add localized accessible names and unnest accordion checkbox ([#966](https://github.com/dallay/cortex/issues/966)) ([7b817d9](https://github.com/dallay/cortex/commit/7b817d9d4ecbfb4dde0afa2b691639aac08f2775))
* **rook:** distinguish API key and quickstart copy actions ([#962](https://github.com/dallay/cortex/issues/962)) ([c09175c](https://github.com/dallay/cortex/commit/c09175c689d3aa031a5039976fa5dff9fd47f68d))
* **rook:** fix secondary nav links, api-keys/new modal routing, and localized breadcrumbs ([9e41ca3](https://github.com/dallay/cortex/commit/9e41ca359a7be40fe6f9e10c85e4489972b1e2e3))


### Performance

* **rook:** add batched quota rollup query and composite usage index ([#970](https://github.com/dallay/cortex/issues/970)) ([c0bf4a2](https://github.com/dallay/cortex/commit/c0bf4a2919e945f20b9daa879192a41499ae61b0))
* **rook:** enable SQLite WAL mode and offload calls to spawn_blocking ([#969](https://github.com/dallay/cortex/issues/969)) ([0e17dc6](https://github.com/dallay/cortex/commit/0e17dc6d3bd7267b7f34753ed80a0ae61834522e))


### Documentation

* **rook:** align dashboard docs and add CI path verification ([#979](https://github.com/dallay/cortex/issues/979)) ([bd03fbf](https://github.com/dallay/cortex/commit/bd03fbfa5298b9a7a0c26d997d76c953912b4124))


### Chores

* **bazel:** regenerate apps/rook/BUILD.bazel for laravel_playground ([f25fd9f](https://github.com/dallay/cortex/commit/f25fd9f26ea87a6cb6a14009ae67061e654b65a4))

## [0.3.0](https://github.com/dallay/cortex/compare/rook@v0.2.0...rook@v0.3.0) (2026-12-26)


### Features

* **rook:** add private Sign in with ChatGPT provider ([#932](https://github.com/dallay/cortex/issues/932)) ([6445e7e](https://github.com/dallay/cortex/commit/6445e7e9735a6a72ea1237ed627fe29aa8db6d8b))
* **rook:** guide local ChatGPT sign-in and verified SSH transfer ([#937](https://github.com/dallay/cortex/issues/937)) ([7c1bd45](https://github.com/dallay/cortex/commit/7c1bd457245b1d7e64aa06685a9b6b73cffcdf75))

## [0.2.0](https://github.com/dallay/cortex/compare/rook@v0.1.2...rook@v0.2.0) (2026-12-24)


### Features

* **huginn:** close Pi capability gaps ([#921](https://github.com/dallay/cortex/issues/921)) ([b58599b](https://github.com/dallay/cortex/commit/b58599bf6eb4fc9da3be3e091f5015c881fb6c0c))


### Bug Fixes

* address Huginn and Rook follow-up issues ([#928](https://github.com/dallay/cortex/issues/928)) ([218db1a](https://github.com/dallay/cortex/commit/218db1ab7216dd1027253d35c4c1cd9b34b82a64))

## [0.1.2](https://github.com/dallay/cortex/compare/rook@v0.1.1...rook@v0.1.2) (2026-12-22)


### Bug Fixes

* **rook:** prepare standalone Cargo distribution ([#919](https://github.com/dallay/cortex/issues/919)) ([4981bfe](https://github.com/dallay/cortex/commit/4981bfe73cedf697e5daabb44fdbce1470a633ab))

## [0.1.1](https://github.com/dallay/cortex/compare/rook@v0.1.0...rook@v0.1.1) (2026-12-20)


### Bug Fixes

* **rook:** prepare Cargo source archives for distribution ([#912](https://github.com/dallay/cortex/issues/912)) ([2fdbb36](https://github.com/dallay/cortex/commit/2fdbb36d745246529b42ae255d7688ce33641cc1))

## [0.1.0](https://github.com/dallay/cortex/compare/rook@v0.0.1...rook@v0.1.0) (2026-12-20)


### Features

* add Huginn WASM providers and harden Cortex security ([#801](https://github.com/dallay/cortex/issues/801)) ([d5f4fba](https://github.com/dallay/cortex/commit/d5f4fba5bee28591bf38acf4ec2b4f6a91e5f116))
* add provider quota tracking with upstream observations ([#524](https://github.com/dallay/cortex/issues/524)) ([ca1547b](https://github.com/dallay/cortex/commit/ca1547b2027a323fb598c259eb45fa67469f09c9))
* add secure OpenAI-compatible providers ([#421](https://github.com/dallay/cortex/issues/421)) ([16bdad9](https://github.com/dallay/cortex/commit/16bdad94832e67a4e68e37ec0baac1b58c13a595))
* add startup banners for rook and huginn ([#547](https://github.com/dallay/cortex/issues/547)) ([d69096c](https://github.com/dallay/cortex/commit/d69096c4864de50a9d3dc5809824bb3d345068e0))
* **bazel:** introduce the Bazel bootstrap and an informational crate classifier ([#729](https://github.com/dallay/cortex/issues/729)) ([317e72a](https://github.com/dallay/cortex/commit/317e72aacbb761e47b42638f2b546bb71d1d0d4b))
* **ci:** enforce repository invariants and dashboard aliases ([#858](https://github.com/dallay/cortex/issues/858)) ([8880e0c](https://github.com/dallay/cortex/commit/8880e0c368a3baabffb6aab7809020866748de33))
* **dashboard:** add curated free-model catalog ([#904](https://github.com/dallay/cortex/issues/904)) ([897558d](https://github.com/dallay/cortex/commit/897558da01f73feb791635569fbbb3ee0188f776))
* **dashboard:** complete admin API parity ([#437](https://github.com/dallay/cortex/issues/437)) ([2980e12](https://github.com/dallay/cortex/commit/2980e12ee828e6df9594c1dac899ea0abb39d978))
* **dashboard:** render application name and version dynamically ([#339](https://github.com/dallay/cortex/issues/339)) ([205053e](https://github.com/dallay/cortex/commit/205053e98c73ebb6dd8623ad989689371ba4adb4))
* enable independent Rook and Huginn releases with Release Please ([#333](https://github.com/dallay/cortex/issues/333)) ([48e3536](https://github.com/dallay/cortex/commit/48e3536cf95f9c2ab765800c2c4fe2fe5ebb427e))
* harden Huginn boundaries and add Makefile workflow ([#338](https://github.com/dallay/cortex/issues/338)) ([80e352f](https://github.com/dallay/cortex/commit/80e352fd67459fa4e8a314852a3ef76ba3612bb6))
* **huginn:** add workspace file index ([#344](https://github.com/dallay/cortex/issues/344)) ([59d30dd](https://github.com/dallay/cortex/commit/59d30dd93cb00608c86b9243a29ebeddf6163a0e))
* **huginn:** redesign permission approvals ([#614](https://github.com/dallay/cortex/issues/614)) ([4ea0816](https://github.com/dallay/cortex/commit/4ea0816acabd07f9911c6f082a4391b9ee7a0933))
* integrate Cortex brand identity across dashboard and CLI apps ([#760](https://github.com/dallay/cortex/issues/760)) ([4697f6a](https://github.com/dallay/cortex/commit/4697f6abff02c80c6f35b9f624bdf865aabf9940))
* **muninn:** achieve functional parity with Agent Memory on Bolt ([#740](https://github.com/dallay/cortex/issues/740)) ([d8a5446](https://github.com/dallay/cortex/commit/d8a5446d1e2a72e57629cdf12514679f2c093fc0))
* **muninn:** implement persistent consolidation and harden summary isolation ([#771](https://github.com/dallay/cortex/issues/771)) ([d98ed9d](https://github.com/dallay/cortex/commit/d98ed9d3fa9aff828928e8959053897b8c2472e2))
* **oauth:** add provider token lifecycle ([#341](https://github.com/dallay/cortex/issues/341)) ([f596566](https://github.com/dallay/cortex/commit/f5965667d5158b0bdfb2b2e422e055cda3b5f10d))
* **quota:** capture provider quota headers with persistence and HTTP wiring ([#330](https://github.com/dallay/cortex/issues/330)) ([0d2cc04](https://github.com/dallay/cortex/commit/0d2cc04b1914ce7a264f190ce2c6fabc2284b3a7))
* **rook:** add capability-aware model catalog ([#466](https://github.com/dallay/cortex/issues/466)) ([271bd42](https://github.com/dallay/cortex/commit/271bd4242f4a48523bf972574d6c13ef86ff16fb))
* **rook:** add combined dev command and TCP server test ([#857](https://github.com/dallay/cortex/issues/857)) ([006f510](https://github.com/dallay/cortex/commit/006f5101466ca46f5a3c0ce7d1f41429614275e2))
* **rook:** add provider connection badges, bulk toggle, and details toolbar ([#882](https://github.com/dallay/cortex/issues/882)) ([ddccf58](https://github.com/dallay/cortex/commit/ddccf589d6b05dc1d1e5a8987e476c70573a18d3))
* **rook:** add truthful provider usage dashboard ([#371](https://github.com/dallay/cortex/issues/371)) ([26e719a](https://github.com/dallay/cortex/commit/26e719a91fcf3019e1f242ec96828da4a02e7af8))
* **rook:** drive provider catalog from backend ([#617](https://github.com/dallay/cortex/issues/617)) ([1b154aa](https://github.com/dallay/cortex/commit/1b154aa6a768a7532e42c770e789e050bdaa05f0))
* **rook:** enforce configurable per-API-key spending budgets (DALLAY-686) ([#517](https://github.com/dallay/cortex/issues/517)) ([e6e5397](https://github.com/dallay/cortex/commit/e6e5397c75b656652ea35459004464e06cb0cb79))
* **rook:** normalize model aliases before combo routing ([#324](https://github.com/dallay/cortex/issues/324)) ([a17a6e7](https://github.com/dallay/cortex/commit/a17a6e70639f401df85cf224a7b086aa77a290b9))
* **rook:** reorganize providers catalog with 7 categories ([#669](https://github.com/dallay/cortex/issues/669)) ([edc0dcc](https://github.com/dallay/cortex/commit/edc0dcccdcc3fbd554bcdb3555d705607bcaf59d))
* **rook:** replace RoutingStrategy with six explicit routing policies ([#664](https://github.com/dallay/cortex/issues/664)) ([639eec6](https://github.com/dallay/cortex/commit/639eec6fdb668ec7bececbace913f03463fa2fc9))
* **rook:** show Codex account metadata in dashboard ([#869](https://github.com/dallay/cortex/issues/869)) ([d2b2462](https://github.com/dallay/cortex/commit/d2b24629ad9224a77364e986c180f05829f71603))
* **rook:** support Azure OpenAI API key and OAuth connections ([#885](https://github.com/dallay/cortex/issues/885)) ([5665a85](https://github.com/dallay/cortex/commit/5665a85daf2b8733f4ffebe20b8b0f4244b1b55b))
* **rook:** support direct PKCE OAuth account linking for Codex ([#775](https://github.com/dallay/cortex/issues/775)) ([7a913d5](https://github.com/dallay/cortex/commit/7a913d5d063d2e8cd2ceb1faa09ea479695ca25b))
* **rook:** virtual combo models, Anthropic tool-calling and gateway e2e ([#362](https://github.com/dallay/cortex/issues/362)) ([bc9b105](https://github.com/dallay/cortex/commit/bc9b105244fb01eead584cee8e77bc59fe9b3e33))
* unify Rook and Huginn home directories ([#492](https://github.com/dallay/cortex/issues/492)) ([dd5bbef](https://github.com/dallay/cortex/commit/dd5bbef7ea5cd2024b805bdeeb89332f3e638e14))


### Bug Fixes

* address SonarCloud findings ([#398](https://github.com/dallay/cortex/issues/398)) ([77bd01c](https://github.com/dallay/cortex/commit/77bd01c0939870307193985601910901ca43cf6f))
* address the review findings of [#716](https://github.com/dallay/cortex/issues/716) ([#728](https://github.com/dallay/cortex/issues/728)) ([ca9df8c](https://github.com/dallay/cortex/commit/ca9df8c15b55fce86a11a18416a3d9be1ba68e70))
* address the review round on kernel docs and test assertions ([#567](https://github.com/dallay/cortex/issues/567)) ([ccfab1c](https://github.com/dallay/cortex/commit/ccfab1c48820210098335b9a8e905395fa1b3d0d))
* **bazel:** add missing rust_test targets to nine BUILD.bazel files ([d8a5446](https://github.com/dallay/cortex/commit/d8a5446d1e2a72e57629cdf12514679f2c093fc0))
* **ci:** allow whitespace in needs array for CI contract tests ([#686](https://github.com/dallay/cortex/issues/686)) ([9014ff9](https://github.com/dallay/cortex/commit/9014ff9f66eca8f91a0a53f5ee4a95b6ffbff8d4))
* **ci:** clear SonarCloud quality gate blockers on main ([#800](https://github.com/dallay/cortex/issues/800)) ([96bad53](https://github.com/dallay/cortex/commit/96bad539aa8b925e9fc9894cb71d8443119a3196))
* **ci:** exclude ignored build artifacts from local Trivy scans ([#890](https://github.com/dallay/cortex/issues/890)) ([2868362](https://github.com/dallay/cortex/commit/2868362c68bc1be06bccddd99a9527f1dca200cf))
* **ci:** harden invariant and import checks ([#862](https://github.com/dallay/cortex/issues/862)) ([77f60eb](https://github.com/dallay/cortex/commit/77f60ebaa8b52242cd73ddcdc31a1be1de0150d2))
* **ci:** relax needs regex in CI contract tests and fix dashboard TypeScript errors ([#689](https://github.com/dallay/cortex/issues/689)) ([11c4f59](https://github.com/dallay/cortex/commit/11c4f59cb6fa637a6248117da1bc00e03a8c1117))
* **ci:** repair Bazel, release, and OSV workflows ([#750](https://github.com/dallay/cortex/issues/750)) ([53936a3](https://github.com/dallay/cortex/commit/53936a39aa04c9d88d7c7c472a596fecc9694aaf))
* **ci:** repair main check failures ([#908](https://github.com/dallay/cortex/issues/908)) ([5c95786](https://github.com/dallay/cortex/commit/5c95786070fac328495c1bf17454b3cbff613c10))
* **ci:** replace secret-like test credentials ([#902](https://github.com/dallay/cortex/issues/902)) ([2d93c85](https://github.com/dallay/cortex/commit/2d93c85020abe8fdc6e25241b32e5a8f3f46a3f2))
* **ci:** unblock security and quality gates ([#900](https://github.com/dallay/cortex/issues/900)) ([4036814](https://github.com/dallay/cortex/commit/4036814cb6dc03317bc15a2662045b2a1d7720dc))
* **dashboard:** associate labels with form controls ([#471](https://github.com/dallay/cortex/issues/471)) ([ce0d09e](https://github.com/dallay/cortex/commit/ce0d09ed3f33b6abe095d1b2e3a7c4df255acb43))
* **dashboard:** complete the Biome 2.6.10 upgrade ([#892](https://github.com/dallay/cortex/issues/892)) ([91cbf83](https://github.com/dallay/cortex/commit/91cbf83753d976ef02dbd2ab4485d05730729a96))
* **dashboard:** exclude .vscode from Biome scan scope ([#773](https://github.com/dallay/cortex/issues/773)) ([a99ba8e](https://github.com/dallay/cortex/commit/a99ba8e233b3488250ded9a11714a0a464fca736))
* **dashboard:** remove duplicate id on Select component ([#348](https://github.com/dallay/cortex/issues/348)) ([2996d27](https://github.com/dallay/cortex/commit/2996d274f8caa5c8e639b98929ef6512d9492f36))
* **dashboard:** restore build and typecheck ([6ffb87d](https://github.com/dallay/cortex/commit/6ffb87d39d44c6faaa9ca7067072dd586bb01bfb))
* **deps-js:** update javascript major ([#380](https://github.com/dallay/cortex/issues/380)) ([b2f1cbb](https://github.com/dallay/cortex/commit/b2f1cbb15bff5bd3fefd633cbfdceeeefabec33a))
* **deps-rust:** update rust dependencies ([#378](https://github.com/dallay/cortex/issues/378)) ([1843cdf](https://github.com/dallay/cortex/commit/1843cdf55cebe24997709e330d94d415e6b1d738))
* **deps:** restore trusted lefthook release ([#499](https://github.com/dallay/cortex/issues/499)) ([c2e3d1c](https://github.com/dallay/cortex/commit/c2e3d1c54e5d097186971aa51b0da0b4533e8f86))
* **dev:** reject host mounts that expose the OpenCode configuration ([#891](https://github.com/dallay/cortex/issues/891)) ([be4c318](https://github.com/dallay/cortex/commit/be4c318832465d46a48415777f600dbd98ff3842))
* **huginn:** allow first-run without configured model ([#340](https://github.com/dallay/cortex/issues/340)) ([3be1190](https://github.com/dallay/cortex/commit/3be1190b31e1c52bd5b9ceea4ca096cb1c36918a))
* **muninn:** scope Bolt summary entities by owner ([#764](https://github.com/dallay/cortex/issues/764)) ([b18d520](https://github.com/dallay/cortex/commit/b18d520647cf9070a3e46fa2091974d428e94b51))
* remediate CSRF token reuse, provider SSRF, and shell guard gaps ([#716](https://github.com/dallay/cortex/issues/716)) ([5255f3d](https://github.com/dallay/cortex/commit/5255f3da036f5a0da7c9f52d5f7b7f704526b161))
* resolve Sonar gate and Windows clippy ([#477](https://github.com/dallay/cortex/issues/477)) ([c1f28f1](https://github.com/dallay/cortex/commit/c1f28f15dd697eec4e4f709a34838dce205f2a86))
* **rook:** aplicar default_combo y advertir token_cache no soportado ([#465](https://github.com/dallay/cortex/issues/465)) ([3c611ba](https://github.com/dallay/cortex/commit/3c611bada8f80888358bd24c5704649fc8623fe6))
* **rook:** derive per-key budget cost bounds from catalog pricing ([#605](https://github.com/dallay/cortex/issues/605)) ([269ed5b](https://github.com/dallay/cortex/commit/269ed5b938ff9b43518cba7a6a682471672153d9))
* **rook:** make Laravel OAuth test portable across platforms ([#909](https://github.com/dallay/cortex/issues/909)) ([f99ddde](https://github.com/dallay/cortex/commit/f99ddde259b429f17c520791a12de8c06f5e152a))
* **rook:** resolve secret path aliases ([#468](https://github.com/dallay/cortex/issues/468)) ([548fec0](https://github.com/dallay/cortex/commit/548fec08b11ab624ec7887c432d40e0f09046184))
* **rook:** scope unix-only bail macro use ([#896](https://github.com/dallay/cortex/issues/896)) ([662cc07](https://github.com/dallay/cortex/commit/662cc0775b8cacf6a25f9e03d3d3f4e48af31572))
* **rook:** validate Windows integration tests before merge ([#903](https://github.com/dallay/cortex/issues/903)) ([a7484de](https://github.com/dallay/cortex/commit/a7484de99643fe455b2ccbd132dcd68298d7d876))
* **security:** address 9 findings from security audit ([#668](https://github.com/dallay/cortex/issues/668)) ([bdbca12](https://github.com/dallay/cortex/commit/bdbca122db73cf0ffd746d3a93319e00640fbe1c))
* **security:** auditar excepciones puntuales de rutas ([#478](https://github.com/dallay/cortex/issues/478)) ([565e633](https://github.com/dallay/cortex/commit/565e633706ba778179ed32e8de4511ea0be546cf))
* **security:** harden path validation and bounded deserialization for CodeQL ([#875](https://github.com/dallay/cortex/issues/875)) ([af65573](https://github.com/dallay/cortex/commit/af65573841eb549b5ae1d5efa97f404fafffb844))
* **security:** harden Rook rate limits and provider endpoints ([#349](https://github.com/dallay/cortex/issues/349)) ([fb4ebd6](https://github.com/dallay/cortex/commit/fb4ebd66797087331ded8729d1581e43bfe2189e))
* **security:** remediate code scanning alerts and configure scanner exclusions ([#793](https://github.com/dallay/cortex/issues/793)) ([6247a7a](https://github.com/dallay/cortex/commit/6247a7a557245d5a0b2a6754de10bf9c176c9339))
* **security:** remediate code scanning findings ([#427](https://github.com/dallay/cortex/issues/427)) ([ec991fc](https://github.com/dallay/cortex/commit/ec991fc01cd02ce5616f0bb1cf0c85653dd42348))
* **security:** remediate Rook audit findings ([#370](https://github.com/dallay/cortex/issues/370)) ([2961bae](https://github.com/dallay/cortex/commit/2961bae6b0ea92eb861cda4342811e70cb462242))


### Performance

* **ci:** remove duplicated nextest run and pin llvm-cov provisioning ([#696](https://github.com/dallay/cortex/issues/696)) ([df6b8da](https://github.com/dallay/cortex/commit/df6b8da9f6fed8b7ad9c05472776598903bdb120))


### Documentation

* comprehensive repository documentation audit and fixes ([#880](https://github.com/dallay/cortex/issues/880)) ([bf0406b](https://github.com/dallay/cortex/commit/bf0406bb2ae3e66052db0a30a8283e6394eb171b))
* **development:** reorganize local development guides ([#613](https://github.com/dallay/cortex/issues/613)) ([99ca5fe](https://github.com/dallay/cortex/commit/99ca5fe5b03b5df0f42a36a8784ed67ca8827d19))
* improve all READMEs with professional design and badges ([#386](https://github.com/dallay/cortex/issues/386)) ([5271f51](https://github.com/dallay/cortex/commit/5271f510dc6da31bf99be4c00dfaf8bad92b187a))
* improve open source best practices and accessibility ([#692](https://github.com/dallay/cortex/issues/692)) ([410df38](https://github.com/dallay/cortex/commit/410df385daa6c44b1d48a2ea36c39dc4dc71533d))
* **readme:** convert badges to dynamic shields.io endpoints ([#397](https://github.com/dallay/cortex/issues/397)) ([a66ede5](https://github.com/dallay/cortex/commit/a66ede558d8ab794464f31b2d2919d5988206bb7))
* reorganize documentation structure ([#364](https://github.com/dallay/cortex/issues/364)) ([f3d7803](https://github.com/dallay/cortex/commit/f3d78031542b43bcf8391611a63068c87504bf69))
* **rook-dashboard:** add product context ([b3b4d29](https://github.com/dallay/cortex/commit/b3b4d290d437e837009a82459a9b915a76459ea7))
* **shared:** reconcile pre-GA security policy and actual CI controls ([#704](https://github.com/dallay/cortex/issues/704)) ([07789fd](https://github.com/dallay/cortex/commit/07789fd2bb2be29401d98492db928899d9e79f27))


### Styles

* format code and improve readability across multiple files ([63a3adf](https://github.com/dallay/cortex/commit/63a3adf152399dfb54b400a309a5b7a81466656c))
* format code for consistency and readability across multiple files ([836a0d7](https://github.com/dallay/cortex/commit/836a0d72ed347c42f35fce64730e95dbf9418074))
* reformat dashboard and website files ([ea3ffaa](https://github.com/dallay/cortex/commit/ea3ffaafe50226b7fe40d20df17d717466eb8768))
* reformat dashboard and website files ([56e0492](https://github.com/dallay/cortex/commit/56e0492969706b123e8b04d48e9db8b1b42dc8bb))


### Code Refactoring

* **rook:** consolidate provider crates into four protocol adapters ([#612](https://github.com/dallay/cortex/issues/612)) ([095e724](https://github.com/dallay/cortex/commit/095e72467abf02fbe4387ebcb4bbf4bc70ee77ff))
* **rook:** delete the dead format-translation layer ([#597](https://github.com/dallay/cortex/issues/597)) ([931abea](https://github.com/dallay/cortex/commit/931abea6b991c386e07b06c56b6724a24a07a50c))
* **rook:** introduce the provider descriptor table and retrofit the drift sites (ROOK-P1-1/4/5) ([#610](https://github.com/dallay/cortex/issues/610)) ([8f198c9](https://github.com/dallay/cortex/commit/8f198c95eac708c3ebb8d838b58195bee5a99f90))
* **rook:** make the declared routing surface truthful ([#599](https://github.com/dallay/cortex/issues/599)) ([06ec463](https://github.com/dallay/cortex/commit/06ec463b813435b7e7f7c672f0be5b6d0dab0e01))
* **rook:** remove the unenforced tokens_per_minute limit dimension ([#603](https://github.com/dallay/cortex/issues/603)) ([35b748e](https://github.com/dallay/cortex/commit/35b748eec7f0aa52772409cab28d8b57dd027b8a))


### Build System

* **bazel:** expand workspace target coverage ([#739](https://github.com/dallay/cortex/issues/739)) ([64f3ef1](https://github.com/dallay/cortex/commit/64f3ef171ed175abaae934c1e2fb51bc111e101b))
* **bazel:** make dashboard build hermetic with Vite 7 ([#745](https://github.com/dallay/cortex/issues/745)) ([5dcbd6f](https://github.com/dallay/cortex/commit/5dcbd6f0bda03faad95e872d3909d1781e61a95e))


### Continuous Integration

* **codecov:** add bundle and test analytics ([#643](https://github.com/dallay/cortex/issues/643)) ([3375291](https://github.com/dallay/cortex/commit/3375291c038ebb8645c7a2bf65c1048859cb409e))


### Tests

* add unit tests for db-migration, transport-axum, and rook di ([#441](https://github.com/dallay/cortex/issues/441)) ([b952637](https://github.com/dallay/cortex/commit/b952637df55c167794da2fddbbc2f6ff850947e0))
* improve coverage and fix flaky TLS test ([#382](https://github.com/dallay/cortex/issues/382)) ([c17c737](https://github.com/dallay/cortex/commit/c17c737c9ec2a983e4c01f5d8a4888b8491fcd6e))
* increase coverage on current main ([#373](https://github.com/dallay/cortex/issues/373)) ([f699a13](https://github.com/dallay/cortex/commit/f699a1341ad8cd4cc84a2ef77f23b1160f23234d))
* **rook:** prove NaN is descriptor-only ([#631](https://github.com/dallay/cortex/issues/631)) ([f7cb9a4](https://github.com/dallay/cortex/commit/f7cb9a4b30dd79c6c5528c75f72595a5b8211bea))


### Chores

* close the first Sonar slice (dashboard, lint, Dockerfile) ([#561](https://github.com/dallay/cortex/issues/561)) ([65a5e34](https://github.com/dallay/cortex/commit/65a5e3444352f3c609397915bcdfd2e759dc2897))
* code-quality hardening (dead code, lock poisoning, Anthropic stream fix, dashboard typecheck) ([#425](https://github.com/dallay/cortex/issues/425)) ([2178a45](https://github.com/dallay/cortex/commit/2178a4580b379aa7a8c5db76c786b4b4ef30795a))
* **dashboard:** use single root pnpm workspace source of truth ([#336](https://github.com/dallay/cortex/issues/336)) ([d106db9](https://github.com/dallay/cortex/commit/d106db96bcea4fd1f801e9eac84b3bbc7025b59d))
* **deps-dev:** bump undici from 5.29.0 to 6.29.1 in /apps/rook/dashboard in the npm_and_yarn group across 1 directory ([#384](https://github.com/dallay/cortex/issues/384)) ([139310b](https://github.com/dallay/cortex/commit/139310be824b533ab6a1e1b81f079a6ea594344e))
* **deps-docker:** update docker ([#512](https://github.com/dallay/cortex/issues/512)) ([98db52d](https://github.com/dallay/cortex/commit/98db52dc0ee1ced3009b39314c4d924f8efa244d))
* **deps-docker:** update docker ([#565](https://github.com/dallay/cortex/issues/565)) ([2b8b5af](https://github.com/dallay/cortex/commit/2b8b5af5579899b274c8bf3afcfcc1de104c1335))
* **deps-js:** update dependency @biomejs/biome to v2.6.3 ([#494](https://github.com/dallay/cortex/issues/494)) ([aa49db9](https://github.com/dallay/cortex/commit/aa49db947573f55b0682b4cc4bf4f7790eab43d7))
* **deps-js:** update dependency @biomejs/biome to v2.6.5 ([#619](https://github.com/dallay/cortex/issues/619)) ([b1716cc](https://github.com/dallay/cortex/commit/b1716ccc94bdc28d065dc30d9d811e701c381047))
* **deps-js:** update dependency @playwright/test to v1.65.0 ([#630](https://github.com/dallay/cortex/issues/630)) ([5c0a792](https://github.com/dallay/cortex/commit/5c0a792860990aeb07dd14fae79f142448e541b4))
* **deps-js:** update dependency jsdom to v31 ([#501](https://github.com/dallay/cortex/issues/501)) ([1577664](https://github.com/dallay/cortex/commit/157766442a59bf62569f00f2ceb7ea6ef9a707fa))
* **deps-js:** update dependency jsdom to v31.0.1 ([#670](https://github.com/dallay/cortex/issues/670)) ([dbbd630](https://github.com/dallay/cortex/commit/dbbd6305696c680f5973deb2a0091ff0e8f8ede1))
* **deps-js:** update javascript dependencies ([#322](https://github.com/dallay/cortex/issues/322)) ([abc4433](https://github.com/dallay/cortex/commit/abc443311e42db600e811d5ab51a1225e5f7ae06))
* **deps-js:** update javascript dependencies ([#325](https://github.com/dallay/cortex/issues/325)) ([044ceb5](https://github.com/dallay/cortex/commit/044ceb5d8a5a0a8f56459fae7ef4992159988366))
* **deps-js:** update javascript dependencies ([#377](https://github.com/dallay/cortex/issues/377)) ([94ac5bc](https://github.com/dallay/cortex/commit/94ac5bc847d44ec323d8cb6ecfe724ee84c9dcde))
* **deps-js:** update javascript dependencies ([#389](https://github.com/dallay/cortex/issues/389)) ([e97c9f0](https://github.com/dallay/cortex/commit/e97c9f076aa7bdd1e2cbe66f66bf70ae65845f24))
* **deps-js:** update javascript dependencies ([#434](https://github.com/dallay/cortex/issues/434)) ([437df98](https://github.com/dallay/cortex/commit/437df983d27fbf97fea68ff299cda6e200f5c7c5))
* **deps-js:** update javascript dependencies ([#500](https://github.com/dallay/cortex/issues/500)) ([236185a](https://github.com/dallay/cortex/commit/236185a751f7b4e4753427a1a80ca1f19b4d241d))
* **deps-js:** update javascript dependencies ([#601](https://github.com/dallay/cortex/issues/601)) ([631805f](https://github.com/dallay/cortex/commit/631805f196d9edf09b4ecf178826ec3ea893b6dc))
* **deps-js:** update javascript dependencies ([#621](https://github.com/dallay/cortex/issues/621)) ([8ed87c4](https://github.com/dallay/cortex/commit/8ed87c4db7d6efef2fd0e991c7bcd82db074c2d3))
* **deps-js:** update javascript dependencies ([#633](https://github.com/dallay/cortex/issues/633)) ([f7907ef](https://github.com/dallay/cortex/commit/f7907ef6c250dbc5a4ba22f026e0e18700f2c0f1))
* **deps-js:** update javascript dependencies ([#665](https://github.com/dallay/cortex/issues/665)) ([113c650](https://github.com/dallay/cortex/commit/113c65090714cefa7262621dab6f5301c46e8a68))
* **deps-js:** update javascript dependencies ([#666](https://github.com/dallay/cortex/issues/666)) ([4a27211](https://github.com/dallay/cortex/commit/4a27211d929138288854c0658eb7622d3d0a846b))
* **deps-js:** update javascript dependencies ([#673](https://github.com/dallay/cortex/issues/673)) ([fc1698d](https://github.com/dallay/cortex/commit/fc1698df94b1bfd442c1a97feb497f91c673d513))
* **deps-js:** update javascript dependencies ([#717](https://github.com/dallay/cortex/issues/717)) ([5db13eb](https://github.com/dallay/cortex/commit/5db13ebe999cf60e1294ec6bde789642f71b14bb))
* **deps-js:** update javascript dependencies ([#733](https://github.com/dallay/cortex/issues/733)) ([c23160b](https://github.com/dallay/cortex/commit/c23160b8589a8e0447b719e81f2b481ba506e9f0))
* **deps-js:** update javascript dependencies ([#794](https://github.com/dallay/cortex/issues/794)) ([0642f06](https://github.com/dallay/cortex/commit/0642f06aa4482cb38a5282925781479244424164))
* **deps-js:** update javascript dependencies ([#865](https://github.com/dallay/cortex/issues/865)) ([3c08d49](https://github.com/dallay/cortex/commit/3c08d492eba50c63fd7f049a30c6c86993f09168))
* **deps-js:** update javascript major ([#391](https://github.com/dallay/cortex/issues/391)) ([a3a2a19](https://github.com/dallay/cortex/commit/a3a2a19b51d979bec6fa79081aaa4ccf28e4d657))
* **deps:** consolidate dependency updates (docker + actions + js pins) ([#369](https://github.com/dallay/cortex/issues/369)) ([de5f49f](https://github.com/dallay/cortex/commit/de5f49f7eec0404b0b03aadda0fe397fa7eb2370))
* **deps:** lock file maintenance ([#301](https://github.com/dallay/cortex/issues/301)) ([4c9db6a](https://github.com/dallay/cortex/commit/4c9db6af5d7dff1dc3a103abe00cbd489e7f874e))
* enforce coverage gates and split large use cases ([#436](https://github.com/dallay/cortex/issues/436)) ([37c24e0](https://github.com/dallay/cortex/commit/37c24e0ba59b6e984723d0cf2da462ee9ecfd216))
* fix all clippy and cargo warnings for clean main branch ([#671](https://github.com/dallay/cortex/issues/671)) ([e425bcb](https://github.com/dallay/cortex/commit/e425bcb7a2f8b282770a8c180c0ec44676ac62d1))
* merge origin/main into memory evaluation branch ([c52e08e](https://github.com/dallay/cortex/commit/c52e08e1686fae4e85dfbe032702da4a61f494f8))
* **skills:** harden Cortex agent guidance ([#519](https://github.com/dallay/cortex/issues/519)) ([df4d944](https://github.com/dallay/cortex/commit/df4d9441baf992d735824efed2b1d6af2ab513cd))
* update dependencies (frontend + backend) ([#649](https://github.com/dallay/cortex/issues/649)) ([e050d17](https://github.com/dallay/cortex/commit/e050d170599a1edd3e24b335fdae0e69d7c18409))

## [0.0.1] - Unreleased

- Initial product-scoped release metadata.
