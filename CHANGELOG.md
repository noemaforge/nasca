# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `nasca mcp --allow-remote-probes`: server-start opt-in that lets
  `nasca_probe` honour `allow_remote` + `confirm_remote`.
- `nasca mcp --vimanam-bin PATH`: server-configured `vimanam` binary for
  `nasca_check`.
- `nasca init` adds `.nasca/` to the enclosing git repository's
  `info/exclude` file (worktree-aware, idempotent) and reports it as
  `git_exclude` in the init payload, with the file's absolute path, or
  `git_not_found` when no executable `git` is on an absolute `PATH` entry.
  A symlinked `info/` or `info/exclude` is refused (`failed`), never written
  through.
- cargo-dist release workflow: tagged releases after 0.1.0 attach archives for
  macOS (aarch64, x86_64), Linux (aarch64, x86_64), and Windows (x86_64), with
  SHA-256 checksums and shell/PowerShell installers. The workflow is set up
  to publish the Homebrew formula to `noemaforge/homebrew-tap` once a
  `HOMEBREW_TAP_TOKEN` repository secret is configured. The release plan
  refuses to run unless
  the tagged commit has a green `CI` run on `main`.

### Changed

- MCP `nasca_probe` refuses `allow_remote`/`confirm_remote` with
  `remote_not_permitted` unless the server was started with
  `--allow-remote-probes`.
- MCP `nasca_check.vimanam` accepts only exactly `vimanam` or exactly the
  server-configured binary (`--vimanam-bin` / `NASCA_VIMANAM_BIN`); any other
  name or path returns `invalid_arguments`. Over MCP, bare names resolve only
  through absolute `PATH` entries. The CLI `--vimanam` is unchanged.
- `nasca init` / MCP `nasca_init` run `git` only from absolute `PATH`
  directories (never through an empty or `.` entry), with repository
  `core.fsmonitor` and hooks disabled and inherited `GIT_DIR`-style variables
  cleared (`GIT_CEILING_DIRECTORIES` is respected). Bare program names
  (`git`, the MCP default `vimanam`) skip PATH candidates this user cannot
  execute and, on Windows, resolve through `PATHEXT` (`git` -> `git.exe`),
  limited to the `.COM`, `.EXE`, `.BAT` and `.CMD` extensions that can be
  spawned, instead of matching extensionless files.
- Probe updates and requeues for shared `$ref` schema properties report
  `element_kind: "responseField"` instead of `requestField`.
- `--help` and MCP tool descriptions say "shared schema tasks" and "route
  tasks" instead of blueprint phase numbers.

## [0.1.0]

### Added

- Citation-backed OpenAPI 3.1.0 emission: a clean `openapi.yaml` plus an
  `evidence.json` sidecar mapping canonical JSON Pointers to `static`, `cited`,
  `observed:N`, or `inferred` grades, with optional inline `x-evidence`.
- Deterministic citation gate: repository confinement, line range and 16-line
  span cap, verbatim snippet, comment stripping, element-aware anchors, and
  `proposed = kept + dropped` accounting. Dropped tasks stay claimed under the
  same `claim_id` for corrected resubmission.
- `nasca` CLI (`init`, `discover`, `next`, `register-route`, `submit`,
  `assemble`, `check`, `probe`, `report`, `mcp`) and a stdio MCP server exposing
  the same service layer as `nasca_*` tools plus the `nasca_spec_repo` prompt.
- Framework adapters for Rust `axum` and Python Home Assistant views, with
  include globs, route exclusions, and a citation-gated `register-route`
  fallback.
- Live probing from explicit TOML probe plans: localhost-only by default, a
  two-flag remote lock, environment-only auth expansion, verdict
  reconciliation to `observed:N`, and sanitized requeue tasks for mismatches.
- Optional Vimanam `surface` hygiene checks through an external, configurable
  binary (`--vimanam`, `NASCA_VIMANAM_BIN`, or `PATH`), with a clean degraded
  path when no compatible binary is available.
- Deterministic `nasca report` scorecards (route coverage, drop rate, evidence
  mix, hygiene, probes) in text and JSON.
- Lean 4 models of the pure decision core with a committed differential oracle
  replayed by `cargo test --lib formal_oracle`.
- Documentation site at <https://vimanam.dev/nasca/> covering the quickstart,
  CLI and MCP reference, evidence and citations, adapters, probing, benchmarks,
  and the Lean proofs.

[Unreleased]: https://github.com/noemaforge/nasca/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/noemaforge/nasca/releases/tag/v0.1.0
