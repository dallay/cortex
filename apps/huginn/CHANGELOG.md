# Changelog

## [0.1.0](https://github.com/dallay/cortex/compare/huginn@v0.0.1...huginn@v0.1.0) (2027-01-02)


### Features

* add Huginn WASM providers and harden Cortex security ([#801](https://github.com/dallay/cortex/issues/801)) ([d5f4fba](https://github.com/dallay/cortex/commit/d5f4fba5bee28591bf38acf4ec2b4f6a91e5f116))
* add startup banners for rook and huginn ([#547](https://github.com/dallay/cortex/issues/547)) ([d69096c](https://github.com/dallay/cortex/commit/d69096c4864de50a9d3dc5809824bb3d345068e0))
* **bazel:** introduce the Bazel bootstrap and an informational crate classifier ([#729](https://github.com/dallay/cortex/issues/729)) ([317e72a](https://github.com/dallay/cortex/commit/317e72aacbb761e47b42638f2b546bb71d1d0d4b))
* **huginn:** add inspectable context composition ([#831](https://github.com/dallay/cortex/issues/831)) ([75b7837](https://github.com/dallay/cortex/commit/75b7837482ca04fcd4aa482929b6a002f32eab05))
* **huginn:** add multi-layer instruction and prompt guidance composition (S5) ([#852](https://github.com/dallay/cortex/issues/852)) ([bb9676c](https://github.com/dallay/cortex/commit/bb9676cccd5fc92e99c4c58f7602dcb226189d38))
* **huginn:** add replaceable context engineering strategy seams ([#849](https://github.com/dallay/cortex/issues/849)) ([3340bc0](https://github.com/dallay/cortex/commit/3340bc0466410c0dfcc96aadc870690a9b6e7e28))
* **huginn:** add transactional provider substitution ([#516](https://github.com/dallay/cortex/issues/516)) ([d24555d](https://github.com/dallay/cortex/commit/d24555d15114faf94adf93e8215fd8a6c40dd4bc))
* **huginn:** add workspace autonomy permission policy ([#637](https://github.com/dallay/cortex/issues/637)) ([cc37c93](https://github.com/dallay/cortex/commit/cc37c930eb3bc45766081fe799e01578a87eac56))
* **huginn:** close Pi capability gaps ([#921](https://github.com/dallay/cortex/issues/921)) ([b58599b](https://github.com/dallay/cortex/commit/b58599bf6eb4fc9da3be3e091f5015c881fb6c0c))
* **huginn:** configure reasoning effort for verified OpenAI API models ([#767](https://github.com/dallay/cortex/issues/767)) ([#785](https://github.com/dallay/cortex/issues/785)) ([aa4aba3](https://github.com/dallay/cortex/commit/aa4aba35fb6f68af61fc17425e33d6e3a885c52d))
* **huginn:** declare loop capabilities in the contract and give Error a turn identity ([#549](https://github.com/dallay/cortex/issues/549)) ([5f9287c](https://github.com/dallay/cortex/commit/5f9287c7ae185e7fc63f12abfbc354e3b30178f4))
* **huginn:** durable compaction, pruning and checkpoint lineage (S3) ([#846](https://github.com/dallay/cortex/issues/846)) ([0212e73](https://github.com/dallay/cortex/commit/0212e733471ea2c45b2ffc8bd1a7d0264c31c380))
* **huginn:** enforce context authority and preserve compaction markers (EPIC 05 S0) ([#811](https://github.com/dallay/cortex/issues/811)) ([880da1d](https://github.com/dallay/cortex/commit/880da1d9b334d772c049e2438fb2e42641d58400))
* **huginn:** expande el composer y compacta pegados grandes ([#525](https://github.com/dallay/cortex/issues/525)) ([4bde036](https://github.com/dallay/cortex/commit/4bde036f36d96a9b2e7b9c51c7582e574df7e4bb))
* **huginn:** load an external WASM Rust outline component ([#508](https://github.com/dallay/cortex/issues/508)) ([10b2a4e](https://github.com/dallay/cortex/commit/10b2a4e2efb866f22072ecd5426ff2fc30403074))
* **huginn:** model-aware context budgeting (S2) ([#838](https://github.com/dallay/cortex/issues/838)) ([536848e](https://github.com/dallay/cortex/commit/536848e5a080ad9efa6f87e1e7f9c5c677dc13c2)), closes [#834](https://github.com/dallay/cortex/issues/834)
* **huginn:** redesign permission approvals ([#614](https://github.com/dallay/cortex/issues/614)) ([4ea0816](https://github.com/dallay/cortex/commit/4ea0816acabd07f9911c6f082a4391b9ee7a0933))
* **huginn:** replaceable agent loop certified by a conformance suite ([#543](https://github.com/dallay/cortex/issues/543)) ([3489834](https://github.com/dallay/cortex/commit/348983466569948cae373caa7a916f8387e5f402))
* **huginn:** search available models from saved connections in /model ([#772](https://github.com/dallay/cortex/issues/772)) ([bfbf9a5](https://github.com/dallay/cortex/commit/bfbf9a5a0ef6d463516c28206c015c94a131650d))
* **huginn:** unify CLI onboarding and render dynamic sectioned help ([259da03](https://github.com/dallay/cortex/commit/259da033e9d6845b67ea99bdeb6bb9b74d462248))
* unify Rook and Huginn home directories ([#492](https://github.com/dallay/cortex/issues/492)) ([dd5bbef](https://github.com/dallay/cortex/commit/dd5bbef7ea5cd2024b805bdeeb89332f3e638e14))


### Bug Fixes

* address Huginn and Rook follow-up issues ([#928](https://github.com/dallay/cortex/issues/928)) ([218db1a](https://github.com/dallay/cortex/commit/218db1ab7216dd1027253d35c4c1cd9b34b82a64))
* **ci:** allow whitespace in needs array for CI contract tests ([#686](https://github.com/dallay/cortex/issues/686)) ([9014ff9](https://github.com/dallay/cortex/commit/9014ff9f66eca8f91a0a53f5ee4a95b6ffbff8d4))
* **ci:** restore Gitleaks, OSV and Sonar gates and the README badge ([#830](https://github.com/dallay/cortex/issues/830)) ([c60a9ae](https://github.com/dallay/cortex/commit/c60a9ae12641735af7f25b396eabb7a6a7d20ead))
* **ci:** stabilize local validation checks ([#625](https://github.com/dallay/cortex/issues/625)) ([fce590c](https://github.com/dallay/cortex/commit/fce590c9fb89826b1d00a9c98b8c2838dce32615))
* **ci:** stop issue labeler from re-adding removed area labels ([#832](https://github.com/dallay/cortex/issues/832)) ([5751f47](https://github.com/dallay/cortex/commit/5751f4739229f53be07fbfb3c354b51336323822))
* **huginn:** drop compacted image payloads and sync Epic 04 docs ([#791](https://github.com/dallay/cortex/issues/791)) ([02b95d8](https://github.com/dallay/cortex/commit/02b95d8c5974276d229a15c31c7c2bd8cd1f953a))
* **huginn:** format SIWC ext_agent_host_id as urn:uuid ([#792](https://github.com/dallay/cortex/issues/792)) ([da1d4f0](https://github.com/dallay/cortex/commit/da1d4f096a4b10d94f44a2649688687a50400e82))
* **huginn:** harden substitution lifecycle after PR [#516](https://github.com/dallay/cortex/issues/516) ([#518](https://github.com/dallay/cortex/issues/518)) ([4604d98](https://github.com/dallay/cortex/commit/4604d9879b0cc5a62c0742e47162dd5fedb57ad0))
* **huginn:** report a lost stdout write and flush at run return ([#855](https://github.com/dallay/cortex/issues/855)) ([c4b09f0](https://github.com/dallay/cortex/commit/c4b09f0238522ef48906d129b1c67dad7f72d7b3)), closes [#557](https://github.com/dallay/cortex/issues/557)
* **huginn:** stop presenting a retried streamed answer twice ([#853](https://github.com/dallay/cortex/issues/853)) ([154ac17](https://github.com/dallay/cortex/commit/154ac177585ace3ccde4596fde60c761f087b3cd)), closes [#557](https://github.com/dallay/cortex/issues/557)
* **huginn:** validate adapter settings before persistence ([#804](https://github.com/dallay/cortex/issues/804)) ([dbcd7e4](https://github.com/dallay/cortex/commit/dbcd7e4d10be299ba0183e8888a84c8a8c77b8fa))
* **security:** auditar excepciones puntuales de rutas ([#478](https://github.com/dallay/cortex/issues/478)) ([565e633](https://github.com/dallay/cortex/commit/565e633706ba778179ed32e8de4511ea0be546cf))
* **security:** remediate code scanning alerts and configure scanner exclusions ([#793](https://github.com/dallay/cortex/issues/793)) ([6247a7a](https://github.com/dallay/cortex/commit/6247a7a557245d5a0b2a6754de10bf9c176c9339))


### Documentation

* **readme:** add product READMEs and quality badges ([#789](https://github.com/dallay/cortex/issues/789)) ([df0bb43](https://github.com/dallay/cortex/commit/df0bb433e3943f424ab528898ade43df2c53f857))


### Build System

* **bazel:** expand workspace target coverage ([#739](https://github.com/dallay/cortex/issues/739)) ([64f3ef1](https://github.com/dallay/cortex/commit/64f3ef171ed175abaae934c1e2fb51bc111e101b))


### Continuous Integration

* stop failing on unrelated changes (stale Bazel lockfile, non-hermetic fixtures, MD012 on main) ([#837](https://github.com/dallay/cortex/issues/837)) ([c18f604](https://github.com/dallay/cortex/commit/c18f60484ee9eba898e5ff25d0154d9dfbdb5639))


### Tests

* **huginn:** add AC8 context quality evidence corpus and runner ([#835](https://github.com/dallay/cortex/issues/835)) ([#854](https://github.com/dallay/cortex/issues/854)) ([59e8f0a](https://github.com/dallay/cortex/commit/59e8f0abb86382db437e9b171b87660a60a123ee))
* **huginn:** enforce 93% coverage gate ([#894](https://github.com/dallay/cortex/issues/894)) ([77f6bfd](https://github.com/dallay/cortex/commit/77f6bfd9a42b6f5c3baec195b20917c65d48a0ac))
* **huginn:** enforce coverage gate in CI ([#895](https://github.com/dallay/cortex/issues/895)) ([ddcf613](https://github.com/dallay/cortex/commit/ddcf6137a9b388cd1a180806ad6b3671c796f1d4))
* **huginn:** give the wasm provider test a realistic request timeout ([#893](https://github.com/dallay/cortex/issues/893)) ([d18fe5a](https://github.com/dallay/cortex/commit/d18fe5aaf06ce3b3853121f3660db2e4755d81f0))
* **huginn:** stabilize multiline TUI integration test ([#515](https://github.com/dallay/cortex/issues/515)) ([f5dbe60](https://github.com/dallay/cortex/commit/f5dbe6089de2c1106bcb03b32341b85550ec60ea))
* **huginn:** use compile-time CARGO_BIN_EXE_huginn in non-interactive Command ([c49789f](https://github.com/dallay/cortex/commit/c49789f83ed23bc312a860847b5983be65181109))
* **huginn:** wait for idle after cancelling PTY turn ([#638](https://github.com/dallay/cortex/issues/638)) ([c2ee0ce](https://github.com/dallay/cortex/commit/c2ee0ce9e1d00ab3924b23789f9491d80e18564f))
* **huginn:** wait for the idle composer before the guard block follow-up ([#840](https://github.com/dallay/cortex/issues/840)) ([aafa46c](https://github.com/dallay/cortex/commit/aafa46cbd389a855c8210814b4ed23343bd56b0d))


### Chores

* close the first Sonar slice (dashboard, lint, Dockerfile) ([#561](https://github.com/dallay/cortex/issues/561)) ([65a5e34](https://github.com/dallay/cortex/commit/65a5e3444352f3c609397915bcdfd2e759dc2897))
* **deps-rust:** update rust dependencies ([#528](https://github.com/dallay/cortex/issues/528)) ([4c19ccf](https://github.com/dallay/cortex/commit/4c19ccf1943978cf84f844afcdad55efa57b1a56))
* merge origin/main into memory evaluation branch ([c52e08e](https://github.com/dallay/cortex/commit/c52e08e1686fae4e85dfbe032702da4a61f494f8))
* standardize repository documentation and messages in English ([#648](https://github.com/dallay/cortex/issues/648)) ([f5163fb](https://github.com/dallay/cortex/commit/f5163fb48ff25f5003d535de59c7d97bd2624139))
