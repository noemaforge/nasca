# Nasca

[![CI](https://github.com/noemaforge/nasca/actions/workflows/ci.yml/badge.svg)](https://github.com/noemaforge/nasca/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-vimanam.dev%2Fnasca-047857)](https://vimanam.dev/nasca/)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![MSRV](https://img.shields.io/badge/MSRV-1.96-blue.svg)](Cargo.toml)
[![crates.io](https://img.shields.io/crates/v/nasca.svg)](https://crates.io/crates/nasca)
[![Release](https://img.shields.io/github/v/release/noemaforge/nasca)](https://github.com/noemaforge/nasca/releases)

**Code-verified API contracts, source citations, and cross-language port gates.**

_Nasca draws the lines on the ground; Vimanam flies over them._

Give your coding agent a repository. Nasca verifies every source citation with
a deterministic Rust core backed by Lean 4 proofs — whether you are extracting
an OpenAPI 3.1 contract, checking agent or doc claims against git commits,
gating a cross-language port, probing a live service, or serving a signed,
callable contract over MCP. No model calls inside Nasca. No API key required by
the binary.

You inherited a service with real HTTP routes and no trustworthy spec — or you
are rewriting one in Rust, Go, or Blood and cannot afford silent wire drift.
Nasca lets your coding agent do the reading and drafting, then checks every
claim against the repository before anything is emitted or accepted.

Read the **[Nasca documentation](https://vimanam.dev/nasca/)** for the
quickstart, the CLI and MCP reference, and the measured benchmarks.

## Install

Nasca is a single Rust binary (Rust 1.96+). The easiest install is Homebrew:

```bash
brew install noemaforge/tap/nasca
```

It is also published on crates.io:

```bash
cargo install nasca --locked
```

To build the latest `main` instead, use
`cargo install --git https://github.com/noemaforge/nasca --locked`, or
`cargo install --path . --locked` from a local clone. Shell completions come
from `nasca completions <shell>`. The
[Installation guide](https://vimanam.dev/nasca/installation/) covers every
option, prebuilt binaries per release, and where to put completion scripts.

## Quickstart

```bash
nasca --version                 # nasca 0.11.0
nasca demo                      # bundled axum fixture, offline, no model calls
```

`nasca demo` runs `init`, `discover`, claim, `submit`, a loopback probe,
`assemble`, `report`, re-verification and `explain` over a small bundled axum
users API with prerecorded typed drafts. Two deliberately invalid drafts are
rejected with their exact `DropReason`s before a corrected draft is accepted
under the same claim. It needs no network access and no API key, finishes in
well under five seconds, and removes its workspace unless you pass `--keep`.

From the root of the repository you want to spec:

```bash
nasca init                      # creates .nasca/state.db and pins repo root + git SHA
nasca discover                  # enqueues reachable schema, route, and exclusion tasks
nasca next --kind schema --batch 1   # prints a claim_id and self-contained source_spans
# draft a typed DraftFragment (schema or route, never raw OpenAPI YAML)
nasca submit - --claim-id "$CLAIM_ID" < fragment.json
nasca assemble                  # writes openapi.yaml + evidence.json
nasca report                    # coverage, drop rate, evidence mix, hygiene, completeness
```

If `submit` reports drops, the task stays claimed under the same `claim_id`:
fix the dropped citations and resubmit with the same `--claim-id`.

The [Quickstart](https://vimanam.dev/nasca/quickstart/) walks a small axum
fixture end to end; the
[five-minute walkthrough](https://vimanam.dev/nasca/walkthrough/) does the same
on a real public Express repository, from clone through probing and Vimanam
hygiene. The site also has an
[interactive source-to-contract demo](https://vimanam.dev/nasca/#source-to-contract)
of the recorded demo run.

## Why Nasca

1. **Citation-backed OpenAPI 3.1 extraction.** Bring your own agent over stdio
   MCP (`nasca mcp --repo .`) or the CLI. Built-in discovery covers Rust `axum`,
   Express, FastAPI, Go `net/http`/`chi`, Blood, and Python Home Assistant
   views; `register-route` handles 14+ more frameworks (including Spring,
   Rails, Phoenix, Laravel, ASP.NET, Ktor, Zig, Erlang, Flask, Gleam, Next.js
   App Router, and Django). Every structural element carries a canonical JSON
   Pointer and `file:line` citation in `evidence.json`. (The Python adapter
   also covers generic `aiohttp` apps under `src/adapters/aiohttp/`.)
2. **Standalone git citation verification (no OpenAPI or workspace needed).**
   `nasca verify-citations` and `nasca citations --claims --changed A..B` check
   arbitrary JSON snippet or symbol claims against git commits with cross-file
   rename relocation and changed-line impact reporting.
3. **Cross-language port briefs & conformance gates (HTTP, SSE, CLI, SQLite, files).**
   `nasca port brief` emits scoped, cycle-marked briefs; `nasca changes --profile port|cli-port|sqlite-port|file-port`
   gates structural fingerprints and evidence across languages (exits `3`/`4`/`5`
   on drift, missing evidence, or fingerprint skew); `port check-plan`,
   `port compare-probes`, `port compare-sse`, `port compare-cli`,
   `port compare-sqlite`, and `port verify-files`/`compare-files` verify live
   behavior and emitted artifacts across original and port.
4. **Live probing & agent-callable APIs.** `nasca probe` runs explicit TOML
   plans (plus `--negative` contract-breaking checks and `--capture-examples`)
   under a localhost lock, upgrading confirmed elements to `observed:N`.
   `nasca serve` exposes verified operations as typed MCP tools (`GET`-only and
   localhost-only unless explicitly unlocked), alongside `find-schema`, `usages`,
   `citations`, and budgeted `export --format agent`.
5. **Signed, pinned handoff.** `nasca export`, `nasca keygen`, `--sign-key`,
   `nasca verify --bundle`, and `nasca lock` package contracts with ed25519
   bundle signatures and drift-checked lockfiles.

## Trust boundary: Lean 4 proofs

The deterministic core is mirrored by **29 Lean 4.37.0 models** (no Mathlib,
**920 audited theorems**) under [`formal/`](formal/README.md) covering
evidence, citations, discovery, merge, probing, probe replay, briefs,
structural fingerprints, port gating, repository scope, claim scans, lexical
rules, route anchors, bundles, bundle trust, locking, context budgets,
parameter keys, inline schemas, constraints, gap summaries, security review,
`nasca serve`, CLI contracts/fingerprints/port gating, SSE streams,
SQLite schemas/migrations/pragmas, and golden/structured file formats. All
committed differential oracle vectors (29 files, 169 function entries /
81,265 cases) replay under `cargo test --lib formal_oracle`, tying the Rust
binary directly to the proved models. See
[Nasca ❤️ Lean](https://vimanam.dev/nasca/nasca-hearts-lean/) for the theorem
table and the [trust model](https://vimanam.dev/nasca/trust-model/) for what
each layer guarantees.

## MCP for Nexus agents

Fireworks Nexus agents drive Nasca over stdio MCP. See
[**Nasca on Nexus / Fireworks AI**](docs/nexus-fireworks-ai.mdx) for why the
pairing works (short, latency-bound claims against a fast inference loop), the
config, and the tool list. The generic server shape is:

```json
{
  "mcpServers": {
    "nasca": {
      "command": "nasca",
      "args": ["mcp", "--repo", "."]
    }
  }
}
```

Per-agent setup guides with exact config files, verification, and
troubleshooting: [Agent setup guides](docs/setup-guides.mdx). The thin skill
wrapper lives at [`skills/nasca/SKILL.md`](skills/nasca/SKILL.md).

## Documentation

Everything is published at **[vimanam.dev/nasca](https://vimanam.dev/nasca/)**.
Start with:

- **[Installation](https://vimanam.dev/nasca/installation/)** · **[Quickstart](https://vimanam.dev/nasca/quickstart/)** · **[Five-minute walkthrough](https://vimanam.dev/nasca/walkthrough/)**
- **[CLI and MCP reference](https://vimanam.dev/nasca/cli-and-mcp/)** · **[Evidence and citations](https://vimanam.dev/nasca/evidence-and-citations/)** · **[Trust model](https://vimanam.dev/nasca/trust-model/)**
- **[Framework adapters](https://vimanam.dev/nasca/adapters/)** · **[Support matrix](https://vimanam.dev/nasca/framework-support/)** · **[Live probing](https://vimanam.dev/nasca/probing/)**
- **[Benchmarks](https://vimanam.dev/nasca/benchmarks/)** · **[Nasca ❤️ Lean](https://vimanam.dev/nasca/nasca-hearts-lean/)** · **[Release notes](https://vimanam.dev/nasca/release-notes/v0-11-0/)**

## GitHub Action

The [GitHub Action](https://vimanam.dev/nasca/cli-and-mcp/) runs `verify`,
`changes`, `report --sarif`, `policy`, or any other command in CI; complete
workflows live in [`examples/action/`](examples/action/). Set `port-gate: true`
for the strict cross-language port conformance gate; it preserves the CLI's
`3`/`4`/`5` exit codes for drift, missing evidence, and fingerprint skew and
exposes an `exit-code-class` output (`pass`, `drift`, `missing-evidence`,
`fingerprint-skew`, `usage`, or `error`).

## How it works

`init` → `discover` → `next` → draft/submit → `assemble` → `verify`. Adapters
enqueue schema, route, and exclusion tasks; agents draft typed fragments; the
citation gate keeps or drops each element; the emitter is the sole writer of
`openapi.yaml` and `evidence.json`; probing and Vimanam checks feed requeues
back to the agent. The full step-by-step pipeline, payload shapes, and lease
rules are in the [CLI and MCP reference](https://vimanam.dev/nasca/cli-and-mcp/).

## Honest limits

- **Early development.** Built-in discovery covers Rust `axum`, Python Home
  Assistant views, Express, FastAPI, Go `net/http`/`chi`, and Blood; other
  frameworks use the citation-gated `register-route` fallback (including Gleam,
  Next.js App Router, and Django).
- **Multi-profile coverage.** HTTP OpenAPI, SSE streams, CLI + config,
  SQLite/SQL schemas & migrations, and golden/structured file formats are
  supported on `main`. MCP/JSON-RPC 2.0 contracts (#220) and optional
  `vimanam` crate integration (#225) remain tracked on the issue tracker;
  non-HTTP repositories can also use `verify-citations` and
  `citations --claims --changed`.
- **The binary never drafts text itself.** You need an MCP-capable agent (or
  hand-written fragments) to fill tasks; Nasca verifies and emits.
- **Discovery is heuristic.** Some registrations are excluded (for example
  `.route_service`), scoped globs can miss helper-based or constant-URL views,
  and whole-repo scans can pick up test-fixture routes.
- **Probing is explicit.** Only steps in `nasca.probe.toml` run, localhost is
  locked unless both `--allow-remote` and `--confirm-remote` are passed, and
  only successfully confirmed elements upgrade to `observed`.
- **Hygiene needs a compatible Vimanam.** Without a binary providing
  `surface`, `nasca check` reports a degraded warning rather than findings.
- **A verified citation is not a verified claim.** The span, snippet, and
  anchor are checked; the drafted meaning is not. The
  [trust model](https://vimanam.dev/nasca/trust-model/) lists exactly what each
  layer guarantees and what it does not.

## Relation to Vimanam

Vimanam is an external, configurable binary, not a Rust crate dependency.
Nasca remains useful standalone; when present, Vimanam provides structural
hygiene through `nasca check` and downstream deliverables (`vimanam
openapi.yaml --output-mode skill`, `vimanam diff`, `vimanam history`).
`nasca changes --from OLD --to NEW` produces the same comparison with Nasca's
evidence attached to each change. The
[Nasca + Vimanam workflow](https://vimanam.dev/nasca/nasca-and-vimanam/) page
walks the combined loop end to end.

## Contributing

PR/push CI runs lightweight checks only; run `./scripts/install-hooks.sh` once
after cloning to enable the tracked `.githooks/pre-commit` and
`.githooks/pre-push` hooks (Rust fmt/clippy/tests and Lean build/audit/oracle
checks). Full verification also runs automatically on `v*` tag releases.

## Status and license

Early development; the docs site tracks the shipped surface. Apache-2.0; see
[`LICENSE`](LICENSE).
