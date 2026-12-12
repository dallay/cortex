# Changelog

## [0.1.0](https://github.com/dallay/cortex/compare/huginn@v0.0.1...huginn@v0.1.0) (2026-12-12)


### Features

* add Huginn WASM providers and harden Cortex security ([#801](https://github.com/dallay/cortex/issues/801)) ([d5f4fba](https://github.com/dallay/cortex/commit/d5f4fba5bee28591bf38acf4ec2b4f6a91e5f116))
* add standalone Huginn provider login ([#417](https://github.com/dallay/cortex/issues/417)) ([df670e7](https://github.com/dallay/cortex/commit/df670e728a6b274c178744025ca2a13f8263fb50))
* add startup banners for rook and huginn ([#547](https://github.com/dallay/cortex/issues/547)) ([d69096c](https://github.com/dallay/cortex/commit/d69096c4864de50a9d3dc5809824bb3d345068e0))
* **agent:** establish authorable plugin contract and UI contribution lifecycle ([#329](https://github.com/dallay/cortex/issues/329)) ([a80858e](https://github.com/dallay/cortex/commit/a80858ec13654c93f9cda105cb3469da5010ba32))
* **bazel:** introduce the Bazel bootstrap and an informational crate classifier ([#729](https://github.com/dallay/cortex/issues/729)) ([317e72a](https://github.com/dallay/cortex/commit/317e72aacbb761e47b42638f2b546bb71d1d0d4b))
* **dashboard:** render application name and version dynamically ([#339](https://github.com/dallay/cortex/issues/339)) ([205053e](https://github.com/dallay/cortex/commit/205053e98c73ebb6dd8623ad989689371ba4adb4))
* harden Huginn boundaries and add Makefile workflow ([#338](https://github.com/dallay/cortex/issues/338)) ([80e352f](https://github.com/dallay/cortex/commit/80e352fd67459fa4e8a314852a3ef76ba3612bb6))
* **huginn:** add inspectable context composition ([#831](https://github.com/dallay/cortex/issues/831)) ([75b7837](https://github.com/dallay/cortex/commit/75b7837482ca04fcd4aa482929b6a002f32eab05))
* **huginn:** add multi-layer instruction and prompt guidance composition (S5) ([#852](https://github.com/dallay/cortex/issues/852)) ([bb9676c](https://github.com/dallay/cortex/commit/bb9676cccd5fc92e99c4c58f7602dcb226189d38))
* **huginn:** add OpenAI-compatible adapters and verified local Ollama ([#358](https://github.com/dallay/cortex/issues/358)) ([916e36d](https://github.com/dallay/cortex/commit/916e36dc11e1bea40939cf94f86000540b4387ac))
* **huginn:** add optional Providers UI ([#361](https://github.com/dallay/cortex/issues/361)) ([050bf75](https://github.com/dallay/cortex/commit/050bf75124cd0d56c04dcc56b958b981af6d61db))
* **huginn:** add overlay system with persistent status bar ([#383](https://github.com/dallay/cortex/issues/383)) ([e80c6fd](https://github.com/dallay/cortex/commit/e80c6fda1374c9fb29069420acecdb40b3a3e169))
* **huginn:** add replaceable context engineering strategy seams ([#849](https://github.com/dallay/cortex/issues/849)) ([3340bc0](https://github.com/dallay/cortex/commit/3340bc0466410c0dfcc96aadc870690a9b6e7e28))
* **huginn:** add scoped prompt templates ([#439](https://github.com/dallay/cortex/issues/439)) ([4e7d283](https://github.com/dallay/cortex/commit/4e7d283e33676b2a352f63e67fe86b868ae81701))
* **huginn:** add transactional provider substitution ([#516](https://github.com/dallay/cortex/issues/516)) ([d24555d](https://github.com/dallay/cortex/commit/d24555d15114faf94adf93e8215fd8a6c40dd4bc))
* **huginn:** add workspace autonomy permission policy ([#637](https://github.com/dallay/cortex/issues/637)) ([cc37c93](https://github.com/dallay/cortex/commit/cc37c930eb3bc45766081fe799e01578a87eac56))
* **huginn:** configure reasoning effort for verified OpenAI API models ([#767](https://github.com/dallay/cortex/issues/767)) ([#785](https://github.com/dallay/cortex/issues/785)) ([aa4aba3](https://github.com/dallay/cortex/commit/aa4aba35fb6f68af61fc17425e33d6e3a885c52d))
* **huginn:** declare loop capabilities in the contract and give Error a turn identity ([#549](https://github.com/dallay/cortex/issues/549)) ([5f9287c](https://github.com/dallay/cortex/commit/5f9287c7ae185e7fc63f12abfbc354e3b30178f4))
* **huginn:** discover and inspect scoped agent skills ([#433](https://github.com/dallay/cortex/issues/433)) ([52fb617](https://github.com/dallay/cortex/commit/52fb6171ba29221596e91ca6fc808e20f8396776))
* **huginn:** durable compaction, pruning and checkpoint lineage (S3) ([#846](https://github.com/dallay/cortex/issues/846)) ([0212e73](https://github.com/dallay/cortex/commit/0212e733471ea2c45b2ffc8bd1a7d0264c31c380))
* **huginn:** enforce context authority and preserve compaction markers (EPIC 05 S0) ([#811](https://github.com/dallay/cortex/issues/811)) ([880da1d](https://github.com/dallay/cortex/commit/880da1d9b334d772c049e2438fb2e42641d58400))
* **huginn:** expande el composer y compacta pegados grandes ([#525](https://github.com/dallay/cortex/issues/525)) ([4bde036](https://github.com/dallay/cortex/commit/4bde036f36d96a9b2e7b9c51c7582e574df7e4bb))
* **huginn:** extract application layer and enforce plugin boundaries ([#323](https://github.com/dallay/cortex/issues/323)) ([4944e09](https://github.com/dallay/cortex/commit/4944e092507bc94c063bc28d2b8236db47a189b0))
* **huginn:** introduce Ratatui-first TUI as kernel-managed presentation plugin ([#320](https://github.com/dallay/cortex/issues/320)) ([4ff976d](https://github.com/dallay/cortex/commit/4ff976d8f56be16ee16ab4315d97a03228da79c6))
* **huginn:** invoke skills explicitly with /skill:name ([#458](https://github.com/dallay/cortex/issues/458)) ([98a664d](https://github.com/dallay/cortex/commit/98a664de53bb60de89c4dad7c8f23484b1934703))
* **huginn:** load an external WASM Rust outline component ([#508](https://github.com/dallay/cortex/issues/508)) ([10b2a4e](https://github.com/dallay/cortex/commit/10b2a4e2efb866f22072ecd5426ff2fc30403074))
* **huginn:** load skill instructions on demand ([#438](https://github.com/dallay/cortex/issues/438)) ([a7c75e5](https://github.com/dallay/cortex/commit/a7c75e5d96a6d55f72373f3f15fe39ef64961089))
* **huginn:** model-aware context budgeting (S2) ([#838](https://github.com/dallay/cortex/issues/838)) ([536848e](https://github.com/dallay/cortex/commit/536848e5a080ad9efa6f87e1e7f9c5c677dc13c2)), closes [#834](https://github.com/dallay/cortex/issues/834)
* **huginn:** P0.5 Providers integration tests and safe-recovery ([#366](https://github.com/dallay/cortex/issues/366)) ([13f0d0c](https://github.com/dallay/cortex/commit/13f0d0c25c2542c0c2c1ed3a1ef0177ef422dfef))
* **huginn:** redesign permission approvals ([#614](https://github.com/dallay/cortex/issues/614)) ([4ea0816](https://github.com/dallay/cortex/commit/4ea0816acabd07f9911c6f082a4391b9ee7a0933))
* **huginn:** replaceable agent loop certified by a conformance suite ([#543](https://github.com/dallay/cortex/issues/543)) ([3489834](https://github.com/dallay/cortex/commit/348983466569948cae373caa7a916f8387e5f402))
* **huginn:** search available models from saved connections in /model ([#772](https://github.com/dallay/cortex/issues/772)) ([bfbf9a5](https://github.com/dallay/cortex/commit/bfbf9a5a0ef6d463516c28206c015c94a131650d))
* **huginn:** streamline searchable transient provider onboarding ([#401](https://github.com/dallay/cortex/issues/401)) ([5877b5f](https://github.com/dallay/cortex/commit/5877b5f09187568e7d347a448b17ce11e470b8ec))
* unify Rook and Huginn home directories ([#492](https://github.com/dallay/cortex/issues/492)) ([dd5bbef](https://github.com/dallay/cortex/commit/dd5bbef7ea5cd2024b805bdeeb89332f3e638e14))


### Bug Fixes

* address SonarCloud findings ([#398](https://github.com/dallay/cortex/issues/398)) ([77bd01c](https://github.com/dallay/cortex/commit/77bd01c0939870307193985601910901ca43cf6f))
* **ci:** allow whitespace in needs array for CI contract tests ([#686](https://github.com/dallay/cortex/issues/686)) ([9014ff9](https://github.com/dallay/cortex/commit/9014ff9f66eca8f91a0a53f5ee4a95b6ffbff8d4))
* **ci:** restore Gitleaks, OSV and Sonar gates and the README badge ([#830](https://github.com/dallay/cortex/issues/830)) ([c60a9ae](https://github.com/dallay/cortex/commit/c60a9ae12641735af7f25b396eabb7a6a7d20ead))
* **ci:** stabilize local validation checks ([#625](https://github.com/dallay/cortex/issues/625)) ([fce590c](https://github.com/dallay/cortex/commit/fce590c9fb89826b1d00a9c98b8c2838dce32615))
* **ci:** stop issue labeler from re-adding removed area labels ([#832](https://github.com/dallay/cortex/issues/832)) ([5751f47](https://github.com/dallay/cortex/commit/5751f4739229f53be07fbfb3c354b51336323822))
* **deps-rust:** update rust dependencies ([#378](https://github.com/dallay/cortex/issues/378)) ([1843cdf](https://github.com/dallay/cortex/commit/1843cdf55cebe24997709e330d94d415e6b1d738))
* **huginn:** allow first-run without configured model ([#340](https://github.com/dallay/cortex/issues/340)) ([3be1190](https://github.com/dallay/cortex/commit/3be1190b31e1c52bd5b9ceea4ca096cb1c36918a))
* **huginn:** drop compacted image payloads and sync Epic 04 docs ([#791](https://github.com/dallay/cortex/issues/791)) ([02b95d8](https://github.com/dallay/cortex/commit/02b95d8c5974276d229a15c31c7c2bd8cd1f953a))
* **huginn:** format SIWC ext_agent_host_id as urn:uuid ([#792](https://github.com/dallay/cortex/issues/792)) ([da1d4f0](https://github.com/dallay/cortex/commit/da1d4f096a4b10d94f44a2649688687a50400e82))
* **huginn:** harden substitution lifecycle after PR [#516](https://github.com/dallay/cortex/issues/516) ([#518](https://github.com/dallay/cortex/issues/518)) ([4604d98](https://github.com/dallay/cortex/commit/4604d9879b0cc5a62c0742e47162dd5fedb57ad0))
* **huginn:** report a lost stdout write and flush at run return ([#855](https://github.com/dallay/cortex/issues/855)) ([c4b09f0](https://github.com/dallay/cortex/commit/c4b09f0238522ef48906d129b1c67dad7f72d7b3)), closes [#557](https://github.com/dallay/cortex/issues/557)
* **huginn:** stop presenting a retried streamed answer twice ([#853](https://github.com/dallay/cortex/issues/853)) ([154ac17](https://github.com/dallay/cortex/commit/154ac177585ace3ccde4596fde60c761f087b3cd)), closes [#557](https://github.com/dallay/cortex/issues/557)
* **huginn:** validate adapter settings before persistence ([#804](https://github.com/dallay/cortex/issues/804)) ([dbcd7e4](https://github.com/dallay/cortex/commit/dbcd7e4d10be299ba0183e8888a84c8a8c77b8fa))
* **security:** auditar excepciones puntuales de rutas ([#478](https://github.com/dallay/cortex/issues/478)) ([565e633](https://github.com/dallay/cortex/commit/565e633706ba778179ed32e8de4511ea0be546cf))
* **security:** remediate code scanning alerts and configure scanner exclusions ([#793](https://github.com/dallay/cortex/issues/793)) ([6247a7a](https://github.com/dallay/cortex/commit/6247a7a557245d5a0b2a6754de10bf9c176c9339))
* **security:** remediate code scanning findings ([#427](https://github.com/dallay/cortex/issues/427)) ([ec991fc](https://github.com/dallay/cortex/commit/ec991fc01cd02ce5616f0bb1cf0c85653dd42348))


### Documentation

* **readme:** add product READMEs and quality badges ([#789](https://github.com/dallay/cortex/issues/789)) ([df0bb43](https://github.com/dallay/cortex/commit/df0bb433e3943f424ab528898ade43df2c53f857))


### Code Refactoring

* **huginn:** rename personal coding agent from agent to huginn ([#315](https://github.com/dallay/cortex/issues/315)) ([646d0d5](https://github.com/dallay/cortex/commit/646d0d5249ad88bf02dac97111d95cb97866940b))


### Build System

* **bazel:** expand workspace target coverage ([#739](https://github.com/dallay/cortex/issues/739)) ([64f3ef1](https://github.com/dallay/cortex/commit/64f3ef171ed175abaae934c1e2fb51bc111e101b))


### Continuous Integration

* stop failing on unrelated changes (stale Bazel lockfile, non-hermetic fixtures, MD012 on main) ([#837](https://github.com/dallay/cortex/issues/837)) ([c18f604](https://github.com/dallay/cortex/commit/c18f60484ee9eba898e5ff25d0154d9dfbdb5639))


### Tests

* **huginn:** add AC8 context quality evidence corpus and runner ([#835](https://github.com/dallay/cortex/issues/835)) ([#854](https://github.com/dallay/cortex/issues/854)) ([59e8f0a](https://github.com/dallay/cortex/commit/59e8f0abb86382db437e9b171b87660a60a123ee))
* **huginn:** enforce 93% coverage gate ([#894](https://github.com/dallay/cortex/issues/894)) ([77f6bfd](https://github.com/dallay/cortex/commit/77f6bfd9a42b6f5c3baec195b20917c65d48a0ac))
* **huginn:** enforce coverage gate in CI ([#895](https://github.com/dallay/cortex/issues/895)) ([ddcf613](https://github.com/dallay/cortex/commit/ddcf6137a9b388cd1a180806ad6b3671c796f1d4))
* **huginn:** give the wasm provider test a realistic request timeout ([#893](https://github.com/dallay/cortex/issues/893)) ([d18fe5a](https://github.com/dallay/cortex/commit/d18fe5aaf06ce3b3853121f3660db2e4755d81f0))
* **huginn:** S1 skills and template acceptance coverage ([#462](https://github.com/dallay/cortex/issues/462)) ([f40a3ea](https://github.com/dallay/cortex/commit/f40a3eacf6cc8a583222a5e2daeb6e040b3e55dc))
* **huginn:** stabilize multiline TUI integration test ([#515](https://github.com/dallay/cortex/issues/515)) ([f5dbe60](https://github.com/dallay/cortex/commit/f5dbe6089de2c1106bcb03b32341b85550ec60ea))
* **huginn:** wait for idle after cancelling PTY turn ([#638](https://github.com/dallay/cortex/issues/638)) ([c2ee0ce](https://github.com/dallay/cortex/commit/c2ee0ce9e1d00ab3924b23789f9491d80e18564f))
* **huginn:** wait for the idle composer before the guard block follow-up ([#840](https://github.com/dallay/cortex/issues/840)) ([aafa46c](https://github.com/dallay/cortex/commit/aafa46cbd389a855c8210814b4ed23343bd56b0d))


### Chores

* close the first Sonar slice (dashboard, lint, Dockerfile) ([#561](https://github.com/dallay/cortex/issues/561)) ([65a5e34](https://github.com/dallay/cortex/commit/65a5e3444352f3c609397915bcdfd2e759dc2897))
* code-quality hardening (dead code, lock poisoning, Anthropic stream fix, dashboard typecheck) ([#425](https://github.com/dallay/cortex/issues/425)) ([2178a45](https://github.com/dallay/cortex/commit/2178a4580b379aa7a8c5db76c786b4b4ef30795a))
* **deps-rust:** update rust dependencies ([#528](https://github.com/dallay/cortex/issues/528)) ([4c19ccf](https://github.com/dallay/cortex/commit/4c19ccf1943978cf84f844afcdad55efa57b1a56))
* merge origin/main into memory evaluation branch ([c52e08e](https://github.com/dallay/cortex/commit/c52e08e1686fae4e85dfbe032702da4a61f494f8))
* standardize repository documentation and messages in English ([#648](https://github.com/dallay/cortex/issues/648)) ([f5163fb](https://github.com/dallay/cortex/commit/f5163fb48ff25f5003d535de59c7d97bd2624139))
