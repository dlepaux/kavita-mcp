## [2.0.0](https://github.com/dlepaux/kavita-mcp/compare/v1.5.0...v2.0.0) (2026-12-31)

### ⚠ BREAKING CHANGES

* send_to_kindle takes `handles`, a list of 1 to 10, instead of `handle`. A call that still gives `handle` is refused.

### Features

* send_to_kindle takes several books and asks once ([#30](https://github.com/dlepaux/kavita-mcp/issues/30)) ([8323d8d](https://github.com/dlepaux/kavita-mcp/commit/8323d8d70310a23cb883d21a8f8c61e55445ab87))

## [1.5.0](https://github.com/dlepaux/kavita-mcp/compare/v1.4.4...v1.5.0) (2026-12-28)

### Features

* **metrics:** count what each tool call came to (HER-124) ([23ef4d6](https://github.com/dlepaux/kavita-mcp/commit/23ef4d67a248693627141d7db41a9c22c19cf9aa))

## [1.4.4](https://github.com/dlepaux/kavita-mcp/compare/v1.4.3...v1.4.4) (2026-12-28)

## [1.4.3](https://github.com/dlepaux/kavita-mcp/compare/v1.4.2...v1.4.3) (2026-12-27)

### Bug Fixes

* read initials written without their dots ([#28](https://github.com/dlepaux/kavita-mcp/issues/28)) ([c63a2a6](https://github.com/dlepaux/kavita-mcp/commit/c63a2a625b7025216735c7c9647b2490f0f5846e))

## [1.4.2](https://github.com/dlepaux/kavita-mcp/compare/v1.4.1...v1.4.2) (2026-12-27)

### Bug Fixes

* find books by author and by their own title, and list them all ([#26](https://github.com/dlepaux/kavita-mcp/issues/26)) ([69d97b2](https://github.com/dlepaux/kavita-mcp/commit/69d97b210c046775b685b3bde61c3462be6e9d70))

## [1.4.1](https://github.com/dlepaux/kavita-mcp/compare/v1.4.0...v1.4.1) (2026-12-27)

### Bug Fixes

* end an unanswered confirmation with a clear reply, never a hung call ([#25](https://github.com/dlepaux/kavita-mcp/issues/25)) ([aa763a1](https://github.com/dlepaux/kavita-mcp/commit/aa763a11eeb3748cde7122113ae36e8691f45364))

## [1.4.0](https://github.com/dlepaux/kavita-mcp/compare/v1.3.3...v1.4.0) (2026-12-26)

### Features

* send a book to a Kindle once, and a repeat only on request ([#24](https://github.com/dlepaux/kavita-mcp/issues/24)) ([6c978c7](https://github.com/dlepaux/kavita-mcp/commit/6c978c73b6ee379b34c6a284091fdb47f4d5b241))

## [1.3.3](https://github.com/dlepaux/kavita-mcp/compare/v1.3.2...v1.3.3) (2026-11-20)

## [1.3.2](https://github.com/dlepaux/kavita-mcp/compare/v1.3.1...v1.3.2) (2026-11-19)

## [1.3.1](https://github.com/dlepaux/kavita-mcp/compare/v1.3.0...v1.3.1) (2026-11-19)

## [1.3.0](https://github.com/dlepaux/kavita-mcp/compare/v1.2.1...v1.3.0) (2026-11-13)

### Features

* **identities:** let an identity have no Kindle ([#15](https://github.com/dlepaux/kavita-mcp/issues/15)) ([e1f6e5e](https://github.com/dlepaux/kavita-mcp/commit/e1f6e5ec3a90e2feaed850b6f4741b4262e87e8f))

## [1.2.1](https://github.com/dlepaux/kavita-mcp/compare/v1.2.0...v1.2.1) (2026-11-12)

## [1.2.0](https://github.com/dlepaux/kavita-mcp/compare/v1.1.9...v1.2.0) (2026-11-11)

### Features

* **metrics:** count the sends Kavita accepted ([b2205ea](https://github.com/dlepaux/kavita-mcp/commit/b2205ea2ea1aba29a8b47bb73632be417ae0cf58))

### Bug Fixes

* **deps:** rmcp 3.9, past RUSTSEC-2026-0462 ([0062cad](https://github.com/dlepaux/kavita-mcp/commit/0062cad7b47cdf510670fb789653069389567694))

## [1.1.9](https://github.com/dlepaux/kavita-mcp/compare/v1.1.8...v1.1.9) (2026-11-03)

## [1.1.8](https://github.com/dlepaux/kavita-mcp/compare/v1.1.7...v1.1.8) (2026-11-01)

### Bug Fixes

* **search:** leave the model a way on when the library has nothing ([034dcda](https://github.com/dlepaux/kavita-mcp/commit/034dcda4b552c4a5b7533bb0a1ffd2cd9ecc0672))

## [1.1.7](https://github.com/dlepaux/kavita-mcp/compare/v1.1.6...v1.1.7) (2026-11-01)

### Bug Fixes

* **search:** have the model recover from a misremembered title (HER-64) ([b3d3b15](https://github.com/dlepaux/kavita-mcp/commit/b3d3b15a7e6d13824772923f40bba36bb439faa2))

## [1.1.6](https://github.com/dlepaux/kavita-mcp/compare/v1.1.5...v1.1.6) (2026-10-31)

### Performance Improvements

* shorten what kavita-mcp sends the model on every call (HER-59) ([2967527](https://github.com/dlepaux/kavita-mcp/commit/296752798d129c3853ae0fac2b79bfb044283c1f))

## [1.1.5](https://github.com/dlepaux/kavita-mcp/compare/v1.1.4...v1.1.5) (2026-10-30)

## [1.1.4](https://github.com/dlepaux/kavita-mcp/compare/v1.1.3...v1.1.4) (2026-10-30)

## [1.1.3](https://github.com/dlepaux/kavita-mcp/compare/v1.1.2...v1.1.3) (2026-10-29)

## [1.1.2](https://github.com/dlepaux/kavita-mcp/compare/v1.1.1...v1.1.2) (2026-10-27)

## [1.1.1](https://github.com/dlepaux/kavita-mcp/compare/v1.1.0...v1.1.1) (2026-10-22)

## [1.1.0](https://github.com/dlepaux/kavita-mcp/compare/v1.0.4...v1.1.0) (2026-10-21)

### Features

* word what the person reads in the language they wrote in ([#6](https://github.com/dlepaux/kavita-mcp/issues/6)) ([0e91f78](https://github.com/dlepaux/kavita-mcp/commit/0e91f78b7d0572c1a0c1f2446c1ebf3590959a9d))

## [1.0.4](https://github.com/dlepaux/kavita-mcp/compare/v1.0.3...v1.0.4) (2026-10-20)

## [1.0.3](https://github.com/dlepaux/kavita-mcp/compare/v1.0.2...v1.0.3) (2026-10-20)

## [1.0.2](https://github.com/dlepaux/kavita-mcp/compare/v1.0.1...v1.0.2) (2026-10-20)

## [1.0.1](https://github.com/dlepaux/kavita-mcp/compare/v1.0.0...v1.0.1) (2026-10-19)

### Bug Fixes

* tell the model the action tool asks the person itself ([2db6490](https://github.com/dlepaux/kavita-mcp/commit/2db6490c5002bb5a392c2f63ebb311648da0f9b6))

## 1.0.0 (2026-10-18)

### Features

* **config:** identities, per-person Kavita keys, fail fast on a missing or orphan key
* **handles:** per-person search handles, 60 min, 50 each, letters only
* **http:** /mcp with bearer identities, the two tools, /metrics and /healthz
* **kavita:** client that sends the key only as x-api-key and maps statuses to kinds
* **messages:** every kavita-mcp sentence in French and English
* **metrics:** the five kavita-mcp counters, every kind at 0 from start
* **tools:** search_library with per-person handles and the library access check
* **tools:** send_to_kindle confirms by elicitation and refuses before sending

### Bug Fixes

* word Kavita faults by step, and promise no author search
