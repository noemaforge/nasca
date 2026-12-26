# Nasca

[![CI](https://github.com/noemaforge/nasca/actions/workflows/ci.yml/badge.svg)](https://github.com/noemaforge/nasca/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-vimanam.dev%2Fnasca-047857)](https://vimanam.dev/nasca/)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![MSRV](https://img.shields.io/badge/MSRV-1.96-blue.svg)](Cargo.toml)
[![crates.io](https://img.shields.io/crates/v/nasca.svg)](https://crates.io/crates/nasca)
[![Release](https://img.shields.io/github/v/release/noemaforge/nasca)](https://github.com/noemaforge/nasca/releases)

**OpenAPI you can trace back to the code.**

_Nasca draws the lines on the ground; Vimanam flies over them._

Give your coding agent a repository. Nasca turns its understanding into an
OpenAPI 3.1 contract, verifies source citations, and records what has been
confirmed at runtime. No model calls inside Nasca. No API key required by the
binary.

You inherited a service with real HTTP routes and no API spec — or one nobody
trusts any more. The only contract is the code. Nasca lets your coding agent do
the reading and drafting, then checks every claim against the repository with a
deterministic Rust core before anything is emitted.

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
nasca --version                 # nasca 0.7.0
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

1. **Bring your own agent.** `nasca` has no model client. Your agent claims a
   task, reads its `source_spans`, and submits typed `DraftFragment` JSON over
   stdio MCP (`nasca mcp --repo .`) or the CLI.
2. **Trace every structural claim.** Every operation, parameter, schema, field,
   status code, header, and security requirement is recorded in
   `evidence.json` under a canonical JSON Pointer with the `file:line` it came
   from.
3. **Reject unsupported drafts.** The citation gate checks repository
   confinement, line range and the 16-line span cap, verbatim snippets, comment
   stripping, and element anchors, and accounts for every element as
   `proposed = kept + dropped`.
4. **Verify against reality.** `nasca probe` runs an explicit TOML plan under a
   localhost lock (a remote host needs both `--allow-remote` and
   `--confirm-remote`), upgrades confirmed elements to `observed:N` while
   keeping their citations, and requeues mismatches instead of silently
   upgrading them.
5. **Let agents use the contract.** `nasca serve` offers the operations as MCP tools:
   `GET` only and this machine only, unless you allow more.
6. **Keep contracts current.** `nasca assemble` re-verifies before writing,
   `nasca verify` reports stale or relocated citations, observed resets, and
   tasks to requeue, and Vimanam `diff` catches breaking changes downstream.

## Trust boundary: Lean 4 proofs

The deterministic core is mirrored by Lean 4.37.0 proofs (no Mathlib) under
[`formal/`](formal/README.md) for evidence, citations, discovery, merge, and
probing: theorem table, model boundaries, axiom audit, and check commands. The
committed differential oracle vectors replay under
`cargo test --lib formal_oracle`, so the Rust core that ships stays tied to the
models that were proved. See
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
- **[Benchmarks](https://vimanam.dev/nasca/benchmarks/)** · **[Nasca ❤️ Lean](https://vimanam.dev/nasca/nasca-hearts-lean/)** · **[Release notes](https://vimanam.dev/nasca/release-notes/v0-5-1/)**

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
  Assistant views, Express, FastAPI, and Go `net/http`/`chi`; other frameworks
  need the citation-gated `register-route` fallback and agent drafting.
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

## Status and license

Early development; the docs site tracks the shipped surface. Apache-2.0; see
[`LICENSE`](LICENSE).
